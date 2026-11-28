// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The sharing-arrangement consent model (DESIGN.md §3).
//!
//! A CDR consent is an **arrangement** with an id (`CDR Arrangement ID`):
//! enumerated collection/disclosure permissions, an explicit duration,
//! revocation rights, and the **90-day reauthorisation rule**. Expiry NEVER
//! extends silently - the consumer reauthorises or sharing stops.
//!
//! The kernel consent machine renders over the CDR arrangement states:
//! `awaiting_authorization` (staged by the ADR) -> `active` (the sharing
//! arrangement) -> `expired` (the 90-day window elapsed) / `revoked`
//! (`POST /cdrArrangement` or the dashboard action - two doors, one
//! terminal record).
//!
//! The data-call chokepoint (`require_active_arrangement`) is the same
//! no-consent-no-data gate every adapter shares, with the arrangement as
//! the join key. Revocation is honored on the very next call.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::ceremony;
use crate::envelope::{self, CdrErrorResponse};
use openfin8_core::profile::Profile;
use sentin8::auth::client::AuthContext;
use sentin8::shield::{EvalTarget, PolicyEngine};

// ── The arrangement state machine (pure, unit-tested) ──────────────────

/// The arrangement states (the CDR sharing-arrangement lifecycle).
pub const AU_AWAITING: &str = "awaiting_authorization";
pub const AU_ACTIVE: &str = "active";
pub const AU_EXPIRED: &str = "expired";
pub const AU_REVOKED: &str = "revoked";

/// The CDR WIRE state spellings (the arrangement document renders these
/// values in the `status` field - the data-sharing lifecycle names).
pub fn au_wire_status(kernel_status: &str) -> String {
    match kernel_status {
        AU_AWAITING => "awaiting_authorization".into(),
        AU_ACTIVE => "active".into(),
        AU_EXPIRED => "expired".into(),
        AU_REVOKED => "revoked".into(),
        other => other.to_string(),
    }
}

/// The pure state-transition table for the arrangement machine.
/// `revoke` is terminal from every non-revoked state; `authorised` only
/// from `awaiting_authorization` (the consumer journey drives it);
/// `reauthorised` refreshes `active` (a NEW 90-day window - never a silent
/// extension, always a consumer action); `expire` moves `active` ->
/// `expired` (the reauthorisation deadline elapsed).
pub fn arrangement_transition(from: &str, event: &str) -> Option<String> {
    match (from, event) {
        (_, "revoke") if from != AU_REVOKED => Some(AU_REVOKED.to_string()),
        (AU_AWAITING, "authorised") => Some(AU_ACTIVE.to_string()),
        (AU_AWAITING, "denied") => Some(AU_REVOKED.to_string()),
        (AU_ACTIVE, "reauthorised") => Some(AU_ACTIVE.to_string()),
        (AU_ACTIVE, "expire") => Some(AU_EXPIRED.to_string()),
        // Terminal states never leave (expired CAN be reauthorised into a
        // NEW arrangement, but never by flipping this row - the consumer
        // must run a fresh authorisation).
        _ => None,
    }
}

/// The CDR read verdict for an arrangement state at a data call: only
/// `active` serves. Everything else answers `403` with the arrangement
/// error (the consent is known but not usable - never a bare 404).
pub fn read_verdict(status: &str) -> Result<(), (u16, &'static str)> {
    match status {
        AU_ACTIVE => Ok(()),
        AU_AWAITING => Err((
            403,
            "the arrangement is awaiting authorization - the consumer has not authorised sharing yet",
        )),
        AU_EXPIRED => Err((
            403,
            "the arrangement expired - the 90-day reauthorisation window elapsed and sharing stopped",
        )),
        AU_REVOKED => Err((
            403,
            "the arrangement was revoked - sharing stops on the very next call",
        )),
        _ => Err((403, "unknown arrangement state")),
    }
}

// ── The CDR data-language permissions (the CSDF vocabulary) ───────────

/// The banking-sector CDR permissions this deployment serves (the CDR Data
/// Language scope names). Unknown permissions reject - never grant.
pub const BANKING_PERMISSIONS: &[&str] = &[
    "bank:accounts.basic:read",
    "bank:accounts.detail:read",
    "bank:transactions:read",
    "bank:payees:read",
    "bank:regular_payments:read",
    "bank:direct-debits:read",
    "bank:balances:read",
    "common:customer.basic:read",
    "common:customer.detail:read",
];

/// The common (sector-agnostic) CDR permissions.
pub const COMMON_PERMISSIONS: &[&str] =
    &["common:customer.basic:read", "common:customer.detail:read"];

/// Validate the CDR permission vocabulary (the CSDF input; unknown
/// permissions reject, never grant).
pub fn validate_permissions(permissions: &[String]) -> Result<(), String> {
    if permissions.is_empty() {
        return Err("the arrangement requests at least one CDR permission".into());
    }
    for p in permissions {
        let known =
            BANKING_PERMISSIONS.contains(&p.as_str()) || COMMON_PERMISSIONS.contains(&p.as_str());
        if !known {
            return Err(format!("unknown CDR permission '{p}'"));
        }
    }
    Ok(())
}

/// The CDR sectors the arrangement may cover (banking first; the sector
/// dimension is profile data).
pub const SECTORS: &[&str] = &["banking", "energy", "telco", "non_bank_lending"];

/// Validate the sector (a served sector or a clean rejection).
pub fn validate_sector(sector: &str) -> Result<(), String> {
    if SECTORS.contains(&sector) {
        Ok(())
    } else {
        Err(format!(
            "unknown sector '{sector}' - this data holder serves {SECTORS:?}"
        ))
    }
}

// ── Wire DTOs ──────────────────────────────────────────────────────────

/// `POST /cds-au/v1/arrangements` request body (the ADR stages an
/// arrangement intent): the permissions + duration + claimed LoA.
#[derive(Debug, Deserialize, ToSchema)]
pub struct StageArrangementRequest {
    /// The CDR permissions requested (the data clusters).
    #[serde(default)]
    pub permissions: Vec<String>,
    /// The sharing duration in days (the CDR maximum is 12 months; 90 is the
    /// reauthorisation cadence).
    #[serde(default)]
    pub sharing_duration_days: Option<i64>,
    /// The claimed Level of Assurance (`loa2`/`loa3`/`loa4`).
    #[serde(default)]
    pub loa: Option<String>,
    /// The sector (`banking` by default).
    #[serde(default)]
    pub sector: Option<String>,
    /// The Register software product id staging the intent.
    #[serde(default)]
    pub software_product_id: Option<String>,
    /// The Register brand id the software product belongs to.
    #[serde(default)]
    pub recipient_brand_id: Option<String>,
    /// Free-form intent metadata (carried verbatim, never interpreted).
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// The CDR arrangement document (the wire shape).
#[derive(Debug, Serialize, ToSchema)]
pub struct ArrangementResponse {
    /// The CDR Arrangement ID (the ADR's join key at the data calls).
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    /// The creation timestamp.
    #[serde(rename = "creationDateTime")]
    pub creation_date_time: chrono::DateTime<chrono::Utc>,
    /// The arrangement status (the CDR lifecycle spelling).
    #[serde(rename = "status")]
    pub status: String,
    /// The status-update timestamp.
    #[serde(rename = "statusUpdateDateTime")]
    pub status_update_date_time: chrono::DateTime<chrono::Utc>,
    /// The CDR permissions granted.
    #[serde(rename = "permissions")]
    pub permissions: Vec<String>,
    /// The sector.
    #[serde(rename = "sector")]
    pub sector: String,
    /// The sharing duration in days.
    #[serde(rename = "sharingDurationDays")]
    pub sharing_duration_days: i64,
    /// The claimed Level of Assurance.
    #[serde(rename = "loa")]
    pub loa: String,
    /// The pairwise pseudonymous identifier (present once authorised).
    #[serde(rename = "ppid", skip_serializing_if = "Option::is_none")]
    pub ppid: Option<String>,
    /// The 90-day reauthorisation deadline (present once authorised).
    #[serde(
        rename = "reauthorisationDueDateTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub reauthorisation_due_date_time: Option<chrono::DateTime<chrono::Utc>>,
    /// The arrangement's own expiry (present once authorised).
    #[serde(rename = "expiryDateTime", skip_serializing_if = "Option::is_none")]
    pub expiry_date_time: Option<chrono::DateTime<chrono::Utc>>,
}

/// `POST /cds-au/v1/cdrArrangement` request body (the ADR-initiated
/// revocation). The body carries the CDR Arrangement ID + an optional
/// reason.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RevokeArrangementRequest {
    /// The CDR Arrangement ID to revoke.
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    /// The revocation reason (the CDR reason vocabulary, free-form here).
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /cds-au/v1/cdrArrangement` response (the revocation confirmation).
#[derive(Debug, Serialize, ToSchema)]
pub struct RevokeArrangementResponse {
    /// The arrangement id.
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    /// The terminal state.
    #[serde(rename = "status")]
    pub status: String,
    /// The revocation timestamp.
    #[serde(rename = "revokedAt")]
    pub revoked_at: chrono::DateTime<chrono::Utc>,
}

// ── The AppState ───────────────────────────────────────────────────────

/// The AU adapter's application state: the kernel profile + the pool + the
/// Shield engine + the auth client + the data-plane proxy transports + the
/// CDR version + the CDR Register trust state.
#[derive(Clone)]
pub struct AppState {
    pub pool: sqlx::PgPool,
    pub profile: Profile,
    /// The shell-booted policy engine (step 5 - the ONLY gate).
    pub policy: std::sync::Arc<PolicyEngine>,
    /// The shared auth client.
    pub auth_client: sentin8::auth::client::Client,
    /// The Ledger proxy transport (workload `openfin8-au-ledger`; None
    /// until the boot mint - the proxy lanes 503 loudly).
    pub ledger_http: Option<reqwest::Client>,
    /// The Ledger base URL.
    pub ledger_url: String,
    /// The CDR Register transport (workload `openfin8-au-register`; the
    /// trust anchor's client).
    pub register_http: Option<reqwest::Client>,
    /// The CDR Register base URL (`OPENFIN8_AU_REGISTER_URL`).
    pub register_url: String,
    /// The data holder's own brand id (the PPID pairing's other half).
    pub data_holder_brand_id: String,
    /// The served CDR standards version (`OPENFIN8_AU_VERSION`, default
    /// `1.36.0`).
    pub cdr_version: String,
    /// The provider route prefix: `/cds-au/v{maj}`.
    pub provider_prefix: String,
    env_id_cell: std::sync::Arc<std::sync::OnceLock<Uuid>>,
}

impl AppState {
    /// Build the state from the shell core + the boot-built lanes.
    pub fn from_core(
        core: sentin8::shell::ServiceCore,
        profile: Profile,
        ledger_http: Option<reqwest::Client>,
        ledger_url: String,
        register_http: Option<reqwest::Client>,
        register_url: String,
    ) -> Self {
        let cdr_version = profile.fdx_version.clone();
        let provider_prefix = envelope::cdr_prefix(&cdr_version);
        let data_holder_brand_id = std::env::var("OPENFIN8_AU_DATA_HOLDER_BRAND_ID")
            .unwrap_or_else(|_| "openfin8-au".into());
        Self {
            pool: core.pool.clone(),
            policy: core.admin.policy.clone(),
            auth_client: core.config.sentin8_auth_client.clone(),
            ledger_http,
            ledger_url,
            register_http,
            register_url,
            data_holder_brand_id,
            cdr_version,
            provider_prefix,
            profile,
            env_id_cell: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// The Ledger proxy transport.
    pub fn ledger_http(&self) -> Option<&reqwest::Client> {
        self.ledger_http.as_ref()
    }

    /// The request-scoped env id.
    pub fn env_id(&self) -> Uuid {
        *self.env_id_cell.get_or_init(Uuid::nil)
    }

    /// The Shield gate (step 5): verify the bearer + evaluate the action.
    pub async fn authorize(
        &self,
        headers: &axum::http::HeaderMap,
        resource_action: &str,
    ) -> Result<AuthContext, (StatusCode, String)> {
        let a = sentin8::auth::client::verify_bearer_token(&self.auth_client, headers).await?;
        let target = EvalTarget::new(format!("{}:{}", self.profile.service_type, resource_action));
        sentin8::shield::runtime::require_policy(&self.policy, &a, headers, target).await?;
        let _ = self.env_id_cell.set(a.env_id());
        stamp_env_id(a.env_id());
        Ok(a)
    }

    /// Build a state with explicit dependencies, without the boot-time I/O
    /// `from_core` performs. Intended for the router smoke test and any
    /// harness that must construct the state offline.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn with_dependencies(
        pool: sqlx::PgPool,
        profile: Profile,
        policy: std::sync::Arc<PolicyEngine>,
        auth_client: sentin8::auth::client::Client,
        ledger_url: String,
        register_url: String,
        data_holder_brand_id: String,
        cdr_version: String,
    ) -> Self {
        let provider_prefix = envelope::cdr_prefix(&cdr_version);
        Self {
            pool,
            profile,
            policy,
            auth_client,
            ledger_http: None,
            ledger_url,
            register_http: None,
            register_url,
            data_holder_brand_id,
            cdr_version,
            provider_prefix,
            env_id_cell: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }
}

thread_local! {
    /// The request-scoped env id (the gate stamps it before the handler
    /// runs).
    static ENV_ID: std::cell::Cell<Uuid> = const { std::cell::Cell::new(Uuid::nil()) };
}

/// Stamp the request-scoped env id (the gate calls this).
pub fn stamp_env_id(env_id: Uuid) {
    ENV_ID.with(|c| c.set(env_id));
}

/// The request-scoped env id.
pub fn uuid_env() -> Uuid {
    ENV_ID.with(|c| c.get())
}

/// The Shield gate for the resource modules.
pub async fn authorize(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    resource_action: &str,
) -> Result<AuthContext, (StatusCode, String)> {
    state.authorize(headers, resource_action).await
}

// ── The emit path (the outbox contract, same-tx as the domain change) ──

/// Set the transaction-local RLS tenant context (the platform contract;
/// the stream-family arg is `openfin8-au`).
pub async fn set_tenant_context(conn: &mut sqlx::PgConnection, env_id: Uuid) {
    let _ = sqlx::query(
        "SELECT sentin8_set_tenant_context($1, NULL, NULL, NULL, false, false, false, NULL, 'openfin8-au')",
    )
    .bind(env_id)
    .execute(conn)
    .await;
}

/// Emit a bus event through the local outbox ON THE DOMAIN TRANSACTION.
/// Stream family `openfin8-au`; event grammar `openfin8:au:*`.
pub async fn emit_event(
    conn: &mut sqlx::PgConnection,
    env_id: Uuid,
    resource_operation: &str,
    payload: serde_json::Value,
) -> Result<(), sqlx::Error> {
    sentin8::bus::outbox::insert_outbox_row(
        &mut *conn,
        env_id,
        "openfin8-au",
        &format!("openfin8:au:{resource_operation}"),
        &payload,
    )
    .await
    .map(|_| ())
    .map_err(|e| match e {
        sentin8::bus::outbox::OutboxError::Db(db) => db,
        other => sqlx::Error::Protocol(format!("outbox insert: {other}")),
    })
}

/// The DB error mapping (never leaks SQL internals).
fn db_err() -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
}

// ── The arrangement staging + lifecycle routes ─────────────────────────

/// Stage a CDR arrangement intent (the ADR creates the arrangement; the
/// consumer authorises it out-of-band). Called on the ADR's client token.
pub async fn stage_arrangement(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    req: &StageArrangementRequest,
) -> Result<(StatusCode, ArrangementResponse), (StatusCode, String)> {
    validate_permissions(&req.permissions).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let sector = req.sector.as_deref().unwrap_or("banking");
    validate_sector(sector).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let loa = ceremony::LevelOfAssurance::parse(req.loa.as_deref().unwrap_or("loa3")).ok_or((
        StatusCode::BAD_REQUEST,
        "unknown Level of Assurance - expected loa2/loa3/loa4".to_string(),
    ))?;
    let duration = req.sharing_duration_days.unwrap_or(90);
    if duration <= 0 || duration > 365 {
        return Err((
            StatusCode::BAD_REQUEST,
            "sharing_duration_days must be 1..=365".into(),
        ));
    }
    let software_product_id = req
        .software_product_id
        .clone()
        .unwrap_or_else(|| "unregistered".to_string());
    let recipient_brand_id = req.recipient_brand_id.clone().unwrap_or_default();

    // The staging gate: the ADR's arrangement write.
    let a = authorize(state, headers, "arrangements:write").await?;
    // The trust anchor: resolve the caller's software product at the CDR
    // Register. Fail-closed (a Register outage is 503).
    if !recipient_brand_id.is_empty() {
        let verdict = ceremony::fetch_register_brand(
            state.register_http.as_ref(),
            &state.register_url,
            &recipient_brand_id,
        )
        .await;
        ceremony::enforce_register(verdict).map_err(|(code, msg)| {
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                msg.to_string(),
            )
        })?;
    }

    let mut tx = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut tx, a.env_id()).await;
    let intent_payload = serde_json::json!({
        "permissions": req.permissions,
        "sharing_duration_days": duration,
        "loa": loa.as_str(),
        "sector": sector,
        "software_product_id": software_product_id,
        "meta": req.meta,
    });
    let row = sqlx::query(
        r#"INSERT INTO openfin8_au.arrangements
               (arrangement_id, env_id, customer_id, recipient_brand_id,
                software_product_id, data_holder_brand_id, sector, status,
                permissions, sharing_duration_days, loa, intent_payload)
           VALUES (gen_random_uuid(), $1, NULL, NULLIF($2,''), $3, $4, $5,
                   'awaiting_authorization', $6, $7, $8, $9)
           RETURNING arrangement_id, created_at, updated_at"#,
    )
    .bind(a.env_id())
    .bind(&recipient_brand_id)
    .bind(&software_product_id)
    .bind(&state.data_holder_brand_id)
    .bind(sector)
    .bind(&req.permissions)
    .bind(duration)
    .bind(loa.as_str())
    .bind(&intent_payload)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    let arrangement_id: Uuid = row.get("arrangement_id");
    let created_at: chrono::DateTime<chrono::Utc> = row.get("created_at");
    emit_event(
        &mut tx,
        a.env_id(),
        "arrangement:created",
        serde_json::json!({
            "arrangement_id": arrangement_id,
            "sector": sector,
            "status": AU_AWAITING,
        }),
    )
    .await
    .map_err(|_| db_err())?;
    tx.commit().await.map_err(|_| db_err())?;

    Ok((
        StatusCode::CREATED,
        ArrangementResponse {
            arrangement_id,
            creation_date_time: created_at,
            status: au_wire_status(AU_AWAITING),
            status_update_date_time: created_at,
            permissions: req.permissions.clone(),
            sector: sector.to_string(),
            sharing_duration_days: duration,
            loa: loa.as_str().to_string(),
            ppid: None,
            reauthorisation_due_date_time: None,
            expiry_date_time: None,
        },
    ))
}

/// Read one arrangement (the GET arrangement resource).
pub async fn read_arrangement(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    arrangement_id: Uuid,
) -> Result<ArrangementResponse, (StatusCode, String)> {
    let a = authorize(state, headers, "arrangements:read").await?;
    // Same-transaction discipline: the tenant context is transaction-local -
    // a bare autocommit connection loses it and FORCE RLS hides every row.
    let mut conn = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut conn, a.env_id()).await;
    let row = sqlx::query(
        r#"SELECT arrangement_id, status, permissions, sector,
                  sharing_duration_days, loa, ppid, reauth_due_at, expires_at,
                  created_at, updated_at
             FROM openfin8_au.arrangements WHERE arrangement_id = $1"#,
    )
    .bind(arrangement_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| db_err())?
    .ok_or((
        StatusCode::NOT_FOUND,
        format!("unknown arrangement id {arrangement_id}"),
    ))?;
    let created_at: chrono::DateTime<chrono::Utc> = row.get("created_at");
    let updated_at: chrono::DateTime<chrono::Utc> = row.get("updated_at");
    Ok(ArrangementResponse {
        arrangement_id,
        creation_date_time: created_at,
        status: au_wire_status(&row.get::<String, _>("status")),
        status_update_date_time: updated_at,
        permissions: row.get("permissions"),
        sector: row.get("sector"),
        sharing_duration_days: row.get("sharing_duration_days"),
        loa: row.get("loa"),
        ppid: row.get("ppid"),
        reauthorisation_due_date_time: row.get("reauth_due_at"),
        expiry_date_time: row.get("expires_at"),
    })
}

/// The authorisation observation (the consumer journey's completion): the
/// intent moves `awaiting_authorization -> active`. The PPID is derived and
/// persisted, the LoA re-checked, and the 90-day reauthorisation deadline
/// stamped (`authorised_at + 90 days` - never a silent extension).
#[allow(clippy::too_many_arguments)]
pub async fn authorise_arrangement(
    state: &AppState,
    arrangement_id: Uuid,
    claimed_loa: ceremony::LevelOfAssurance,
    observed_loa: ceremony::LevelOfAssurance,
    customer_id: Uuid,
) -> Result<String, (StatusCode, String)> {
    // LoA: the ceremony's observed LoA must MEET the claimed LoA (no silent
    // downgrade).
    ceremony::enforce_loa(claimed_loa, observed_loa).map_err(|(code, msg)| {
        (
            StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
            msg.to_string(),
        )
    })?;
    let mut tx = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut tx, uuid_env()).await;
    let row = sqlx::query(
        r#"SELECT status, recipient_brand_id, data_holder_brand_id,
                  sharing_duration_days
             FROM openfin8_au.arrangements WHERE arrangement_id = $1 FOR UPDATE"#,
    )
    .bind(arrangement_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| db_err())?
    .ok_or((
        StatusCode::NOT_FOUND,
        format!("unknown arrangement id {arrangement_id}"),
    ))?;
    let status: String = row.get("status");
    let next = arrangement_transition(&status, "authorised").ok_or((
        StatusCode::CONFLICT,
        format!("illegal arrangement transition: {status} + authorised"),
    ))?;
    let recipient_brand_id: Option<String> = row.get("recipient_brand_id");
    let data_holder_brand_id: String = row.get("data_holder_brand_id");
    let duration: i64 = row.get("sharing_duration_days");
    // PPID: derived per (recipient brand, data holder, consumer) and
    // persisted so the pairing is stable.
    let ppid = ceremony::derive_ppid(
        recipient_brand_id.as_deref().unwrap_or(""),
        &data_holder_brand_id,
        customer_id,
    );
    let now = chrono::Utc::now();
    let reauth_due = now + chrono::Duration::days(90);
    let expires = now + chrono::Duration::days(duration);
    // Persist the PPID pairing (idempotent - a re-authorisation reuses the
    // same pseudonym).
    sqlx::query(
        r#"INSERT INTO openfin8_au.ppid_map
               (env_id, recipient_brand_id, data_holder_brand_id, customer_id, ppid)
           VALUES ($1, $2, $3, $4, $5)
           ON CONFLICT (env_id, recipient_brand_id, data_holder_brand_id, customer_id)
           DO UPDATE SET ppid = EXCLUDED.ppid"#,
    )
    .bind(uuid_env())
    .bind(recipient_brand_id.as_deref().unwrap_or(""))
    .bind(&data_holder_brand_id)
    .bind(customer_id)
    .bind(&ppid)
    .execute(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    sqlx::query(
        r#"UPDATE openfin8_au.arrangements
              SET status = $2, customer_id = $3, ppid = $4, loa = $5,
                  authorised_at = $6, reauth_due_at = $7, expires_at = $8,
                  updated_at = now()
            WHERE arrangement_id = $1"#,
    )
    .bind(arrangement_id)
    .bind(&next)
    .bind(customer_id)
    .bind(&ppid)
    .bind(observed_loa.as_str())
    .bind(now)
    .bind(reauth_due)
    .bind(expires)
    .execute(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    // The 90-day notice ledger: one reminder row scheduled at the deadline.
    sqlx::query(
        r#"INSERT INTO openfin8_au.reauthorisation_notices
               (env_id, arrangement_id, kind, due_at)
           VALUES ($1, $2, 'ninety_day', $3)
           ON CONFLICT (arrangement_id, kind) DO NOTHING"#,
    )
    .bind(uuid_env())
    .bind(arrangement_id)
    .bind(reauth_due)
    .execute(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    emit_event(
        &mut tx,
        uuid_env(),
        "arrangement:authorised",
        serde_json::json!({
            "arrangement_id": arrangement_id,
            "status": next,
            "loa": observed_loa.as_str(),
            "reauthorisation_due": reauth_due,
        }),
    )
    .await
    .map_err(|_| db_err())?;
    tx.commit().await.map_err(|_| db_err())?;
    Ok(next)
}

/// Revoke an arrangement - BOTH doors land here (the ADR's
/// `POST /cdrArrangement` and the consumer dashboard action). Terminal; the
/// very next data call is refused.
pub async fn revoke_arrangement(
    state: &AppState,
    env_id: Uuid,
    arrangement_id: Uuid,
    revoked_by: &str,
    reason: Option<&str>,
) -> Result<(), (StatusCode, String)> {
    let mut tx = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut tx, env_id).await;
    let status: String = sqlx::query_scalar(
        "SELECT status FROM openfin8_au.arrangements WHERE arrangement_id = $1 FOR UPDATE",
    )
    .bind(arrangement_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| db_err())?
    .ok_or((
        StatusCode::NOT_FOUND,
        format!("unknown arrangement id {arrangement_id}"),
    ))?;
    let next = arrangement_transition(&status, "revoke").ok_or((
        StatusCode::CONFLICT,
        format!("the arrangement is already terminal ({status})"),
    ))?;
    sqlx::query(
        r#"UPDATE openfin8_au.arrangements
              SET status = $2, revoked_at = now(), revoked_by = $3,
                  revocation_reason = $4, updated_at = now()
            WHERE arrangement_id = $1"#,
    )
    .bind(arrangement_id)
    .bind(&next)
    .bind(revoked_by)
    .bind(reason)
    .execute(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    emit_event(
        &mut tx,
        env_id,
        "arrangement:revoked",
        serde_json::json!({
            "arrangement_id": arrangement_id,
            "status": next,
            "revoked_by": revoked_by,
        }),
    )
    .await
    .map_err(|_| db_err())?;
    tx.commit().await.map_err(|_| db_err())?;
    Ok(())
}

/// The data-call chokepoint: load the arrangement + the verdict. Only
/// `active` serves; the 90-day deadline is also enforced here (an elapsed
/// deadline behaves as expired even before the sweep runs).
pub async fn require_active_arrangement(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    arrangement_id: Uuid,
    required_permission: Option<&str>,
) -> Result<Vec<String>, (StatusCode, String)> {
    let a = authorize(state, headers, "arrangements:read").await?;
    let mut conn = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut conn, a.env_id()).await;
    let row = sqlx::query(
        r#"SELECT status, permissions, expires_at, reauth_due_at
             FROM openfin8_au.arrangements WHERE arrangement_id = $1"#,
    )
    .bind(arrangement_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| db_err())?
    .ok_or((
        StatusCode::NOT_FOUND,
        format!("unknown arrangement id {arrangement_id}"),
    ))?;
    let status: String = row.get("status");
    read_verdict(&status).map_err(|(code, msg)| {
        (
            StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN),
            msg.to_string(),
        )
    })?;
    let now = chrono::Utc::now();
    let reauth_due: Option<chrono::DateTime<chrono::Utc>> = row.get("reauth_due_at");
    if reauth_due.map(|d| d < now).unwrap_or(false) {
        return Err((
            StatusCode::FORBIDDEN,
            "the 90-day reauthorisation window elapsed - sharing stopped until the consumer reauthorises".into(),
        ));
    }
    let expires_at: Option<chrono::DateTime<chrono::Utc>> = row.get("expires_at");
    if expires_at.map(|e| e < now).unwrap_or(false) {
        return Err((
            StatusCode::FORBIDDEN,
            "the arrangement's expiry has elapsed".into(),
        ));
    }
    let permissions: Vec<String> = row.get("permissions");
    if let Some(required) = required_permission {
        if !permissions.iter().any(|p| p == required) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("the arrangement does not carry the permission '{required}'"),
            ));
        }
    }
    Ok(permissions)
}

/// The reauthorisation expiry sweep (the 90-day rule): arrangements whose
/// `reauth_due_at` elapsed move `active -> expired`, sharing stops, and the
/// consumer gets an `expired` notice. The cron proxy-calls this on the
/// declared schedule.
pub async fn sweep_expired_arrangements(state: &AppState) -> Result<usize, (StatusCode, String)> {
    let mut tx = state.pool.begin().await.map_err(|_| db_err())?;
    set_tenant_context(&mut tx, state.env_id()).await;
    let expired: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE openfin8_au.arrangements
              SET status = 'expired', updated_at = now()
            WHERE status = 'active' AND reauth_due_at < now()
            RETURNING arrangement_id"#,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| db_err())?;
    for id in &expired {
        // The expired notice (the CX obligation: the consumer is told
        // sharing stopped).
        sqlx::query(
            r#"INSERT INTO openfin8_au.reauthorisation_notices
                   (env_id, arrangement_id, kind, due_at)
               VALUES ($1, $2, 'expired', now())
               ON CONFLICT (arrangement_id, kind) DO NOTHING"#,
        )
        .bind(state.env_id())
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| db_err())?;
        emit_event(
            &mut tx,
            state.env_id(),
            "arrangement:expired",
            serde_json::json!({ "arrangement_id": id, "reason": "90-day reauthorisation elapsed" }),
        )
        .await
        .map_err(|_| db_err())?;
    }
    tx.commit().await.map_err(|_| db_err())?;
    tracing::info!(
        count = expired.len(),
        "reauthorisation expiry sweep complete"
    );
    Ok(expired.len())
}

// ── The route handlers ────────────────────────────────────────────────

/// The CDR error tuple (axum implements IntoResponse for `Json<T>`).
pub type CdrError = (StatusCode, Json<serde_json::Value>);

/// Map a handler error into the CDR error envelope.
pub fn cdr_error(status: StatusCode, msg: String) -> CdrError {
    let body = if status == StatusCode::NOT_FOUND {
        CdrErrorResponse::not_found(&msg)
    } else {
        CdrErrorResponse::invalid_arrangement(msg)
    };
    (status, Json(serde_json::to_value(body).unwrap_or_default()))
}

/// `POST /cds-au/v1/arrangements` - stage the arrangement intent.
#[utoipa::path(
    post,
    path = "/cds-au/v1/arrangements",
    request_body = StageArrangementRequest,
    responses(
        (status = 201, description = "The staged arrangement (awaiting_authorization)"),
        (status = 400, description = "Field / permission errors"),
        (status = 401, description = "The CDR Register does not vouch for the caller"),
        (status = 503, description = "The CDR Register is unreachable (fail-closed)"),
    ),
    security(),
    tag = "arrangements",
)]
pub async fn create_arrangement(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<(StatusCode, Json<serde_json::Value>), CdrError> {
    let data = envelope::unwrap_request(&body);
    let req: StageArrangementRequest = serde_json::from_value(data)
        .map_err(|e| cdr_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    let (code, resp) = stage_arrangement(&state, &headers, &req)
        .await
        .map_err(|(s, m)| cdr_error(s, m))?;
    let doc = serde_json::to_value(resp).unwrap_or_default();
    let self_url = format!(
        "{}/arrangements/{}",
        state.provider_prefix,
        doc["arrangementId"].as_str().unwrap_or_default()
    );
    Ok((
        code,
        Json(envelope::wrap_response(
            envelope::exclude_conditionals(&doc),
            &self_url,
            None,
            None,
        )),
    ))
}

/// `GET /cds-au/v1/arrangements/{arrangementId}` - read the arrangement.
#[utoipa::path(
    get,
    path = "/cds-au/v1/arrangements/{arrangementId}",
    responses(
        (status = 200, description = "The arrangement document"),
        (status = 404, description = "Unknown arrangement id"),
    ),
    security(),
    tag = "arrangements",
)]
pub async fn get_arrangement(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(arrangement_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, CdrError> {
    let resp = read_arrangement(&state, &headers, arrangement_id)
        .await
        .map_err(|(s, m)| cdr_error(s, m))?;
    let doc = serde_json::to_value(resp).unwrap_or_default();
    let self_url = format!("{}/arrangements/{arrangement_id}", state.provider_prefix);
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&doc),
        &self_url,
        None,
        None,
    )))
}

/// `POST /cdrArrangement` - the ADR-initiated revocation (the CDR
/// standards' arrangement-revocation endpoint, root-level outside the
/// versioned base). Lands on the SAME terminal record as the consumer
/// dashboard action.
#[utoipa::path(
    post,
    path = "/cdrArrangement",
    request_body = RevokeArrangementRequest,
    responses(
        (status = 200, description = "The arrangement revoked"),
        (status = 404, description = "Unknown arrangement id"),
        (status = 409, description = "The arrangement is already terminal"),
    ),
    security(),
    tag = "arrangements",
)]
pub async fn revoke_cdr_arrangement(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(req): Json<RevokeArrangementRequest>,
) -> Result<Json<serde_json::Value>, CdrError> {
    let a = authorize(&state, &headers, "arrangements:write")
        .await
        .map_err(|(s, m)| cdr_error(s, m))?;
    revoke_arrangement(
        &state,
        a.env_id(),
        req.arrangement_id,
        "adr",
        req.reason.as_deref(),
    )
    .await
    .map_err(|(s, m)| cdr_error(s, m))?;
    let resp = RevokeArrangementResponse {
        arrangement_id: req.arrangement_id,
        status: au_wire_status(AU_REVOKED),
        revoked_at: chrono::Utc::now(),
    };
    let doc = serde_json::to_value(resp).unwrap_or_default();
    let self_url = format!("{}/cdrArrangement", state.provider_prefix);
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&doc),
        &self_url,
        None,
        None,
    )))
}

/// `POST /v1/internal/sweep/reauthorisation` - the 90-day expiry sweep (the
/// cron proxy-calls this on the declared schedule).
#[utoipa::path(
    post,
    path = "/v1/internal/sweep/reauthorisation",
    responses(
        (status = 204, description = "The expired arrangements moved to `expired` (no content)"),
    ),
    security(),
    tag = "internal",
)]
pub async fn sweep_reauthorisation(
    State(state): State<AppState>,
) -> Result<StatusCode, (StatusCode, String)> {
    sweep_expired_arrangements(&state).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrangement_machine() {
        // Staging -> active (the consumer journey).
        assert_eq!(
            arrangement_transition(AU_AWAITING, "authorised").unwrap(),
            AU_ACTIVE
        );
        // Staging -> revoked (the deny path).
        assert_eq!(
            arrangement_transition(AU_AWAITING, "denied").unwrap(),
            AU_REVOKED
        );
        // Active -> active (a reauthorisation refreshes the window).
        assert_eq!(
            arrangement_transition(AU_ACTIVE, "reauthorised").unwrap(),
            AU_ACTIVE
        );
        // Active -> expired (the 90-day deadline).
        assert_eq!(
            arrangement_transition(AU_ACTIVE, "expire").unwrap(),
            AU_EXPIRED
        );
        // Revocation is terminal from any non-revoked state.
        assert_eq!(
            arrangement_transition(AU_AWAITING, "revoke").unwrap(),
            AU_REVOKED
        );
        assert_eq!(
            arrangement_transition(AU_ACTIVE, "revoke").unwrap(),
            AU_REVOKED
        );
        assert_eq!(
            arrangement_transition(AU_EXPIRED, "revoke").unwrap(),
            AU_REVOKED
        );
        // Terminal states never leave.
        assert_eq!(arrangement_transition(AU_REVOKED, "authorised"), None);
        assert_eq!(arrangement_transition(AU_EXPIRED, "authorised"), None);
        // No direct staging -> consumed-style shortcuts.
        assert_eq!(arrangement_transition(AU_AWAITING, "expire"), None);
    }

    #[test]
    fn the_cdr_read_verdict() {
        // Only active serves.
        assert!(read_verdict(AU_ACTIVE).is_ok());
        // Everything else answers 403 (the consent is known but unusable).
        for s in [AU_AWAITING, AU_EXPIRED, AU_REVOKED] {
            let (code, _) = read_verdict(s).unwrap_err();
            assert_eq!(code, 403, "{s} must answer 403");
        }
        // The revoked text names the next-call rule.
        let (_, msg) = read_verdict(AU_REVOKED).unwrap_err();
        assert!(msg.contains("next call"));
    }

    #[test]
    fn the_permission_vocabulary() {
        assert!(validate_permissions(&["bank:accounts.basic:read".into()]).is_ok());
        assert!(validate_permissions(&[
            "bank:transactions:read".into(),
            "common:customer.basic:read".into()
        ])
        .is_ok());
        // Empty rejects; unknown rejects (never grants).
        assert!(validate_permissions(&[]).is_err());
        assert!(validate_permissions(&["bank:everything:read".into()]).is_err());
    }

    #[test]
    fn the_sector_vocabulary() {
        assert!(validate_sector("banking").is_ok());
        assert!(validate_sector("energy").is_ok());
        assert!(validate_sector("telco").is_ok());
        assert!(validate_sector("non_bank_lending").is_ok());
        assert!(validate_sector("superannuation").is_err());
    }

    #[test]
    fn the_cdr_prefix_is_major_only() {
        assert_eq!(envelope::cdr_prefix("1.36.0"), "/cds-au/v1");
        assert_eq!(envelope::cdr_prefix("2.0"), "/cds-au/v2");
    }
}
