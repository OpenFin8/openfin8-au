// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The consumer dashboard + the 90-day notification duties + discovery
//! (DESIGN.md §1's "binding consumer-experience obligations").
//!
//! The CDR CX standards are NORMATIVE: the data holder MUST host a consumer
//! consent dashboard where the consumer views and revokes every arrangement,
//! with mandated wording, and MUST notify the consumer ahead of the 90-day
//! reauthorisation deadline. These obligations are delivered as:
//!
//! - **SDUI dashboard pages** (the hosted-consent-screen pattern, dashboard
//!   variant) served to the bank's app - `GET /v1/dashboard/ui`
//! - **A view/revoke data surface** the SDUI page drives -
//!   `GET /v1/dashboard/consents`, `POST /v1/dashboard/revoke`
//! - **The 90-day notices ledger** - `GET /v1/dashboard/notices`
//! - **Discovery** (unauthenticated, the CDR common surface) -
//!   `GET /cds-au/v1/discovery/outages`
//!
//! Revocation from the dashboard lands on the same terminal record the
//! consent lifecycle maintains - one invariant, one door in the standard's
//! surface (the CDR standards define no consent API resource, so the ADR
//! path is the Register/ceremony flow, not an HTTP route).

use axum::{extract::State, http::StatusCode, Json};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::arrangement::{self, AppState};
use crate::envelope;

/// The mandated CX wording (the CDR CX standards' consumer-facing strings).
/// These are NORMATIVE - the dashboard renders exactly these.
pub const CX_DASHBOARD_TITLE: &str = "Your data sharing arrangements";
pub const CX_DASHBOARD_INTRO: &str =
    "These are the businesses you have authorised to access your banking data. \
You can withdraw your consent at any time.";
pub const CX_REVOKE_LABEL: &str = "Stop sharing";
pub const CX_REAUTH_LABEL: &str = "Review and re-authorise";
pub const CX_NINETY_DAY_NOTICE: &str =
    "Your data sharing arrangement expires in 90 days. Review and re-authorise to \
keep sharing your data, or do nothing and sharing will stop automatically.";
pub const CX_EXPIRED_NOTICE: &str =
    "Your data sharing arrangement has expired. Sharing has stopped.";

/// One dashboard row: an arrangement the consumer may view/revoke.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DashboardArrangement {
    /// The CDR Arrangement ID.
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    /// The recipient brand name (the Register's display name when resolved).
    #[serde(rename = "recipientName")]
    pub recipient_name: String,
    /// The arrangement status (the CDR lifecycle spelling).
    pub status: String,
    /// The CDR permissions granted (the dashboard renders the scope list).
    pub permissions: Vec<String>,
    /// The 90-day reauthorisation deadline.
    #[serde(
        rename = "reauthorisationDueDateTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub reauthorisation_due_date_time: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether the consumer can revoke right now (active only).
    #[serde(rename = "canRevoke")]
    pub can_revoke: bool,
    /// Whether the consumer should re-authorise now (due soon / expired).
    #[serde(rename = "needsReauthorisation")]
    pub needs_reauthorisation: bool,
}

/// One notice row (the 90-day / expired CX obligation ledger).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DashboardNotice {
    /// The arrangement the notice concerns.
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    /// `ninety_day` | `expired`.
    pub kind: String,
    /// The notice text (the mandated CX wording).
    pub message: String,
    /// When the notice became due.
    #[serde(rename = "dueDateTime")]
    pub due_at: chrono::DateTime<chrono::Utc>,
    /// Whether the notice was delivered to the consumer.
    #[serde(rename = "delivered")]
    pub delivered: bool,
}

/// `POST /v1/dashboard/revoke` request body (the consumer's dashboard
/// action).
#[derive(Debug, Deserialize, ToSchema)]
pub struct DashboardRevokeRequest {
    /// The CDR Arrangement ID to revoke.
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
}

/// `GET /v1/dashboard/ui` - the SDUI dashboard definition (the consumer
/// consent dashboard the CX standards mandate). Served to the bank's app and
/// rendered by the SDUI host.
pub fn dashboard_sdui(
    arrangements: &[DashboardArrangement],
    notices: &[DashboardNotice],
) -> serde_json::Value {
    let cards: Vec<serde_json::Value> = arrangements
        .iter()
        .map(|a| {
            let scopes: Vec<serde_json::Value> = a
                .permissions
                .iter()
                .map(|p| serde_json::json!({"type": "text", "text": p, "style": "body"}))
                .collect();
            serde_json::json!({
                "type": "card",
                "arrangementId": a.arrangement_id,
                "title": a.recipient_name,
                "status": a.status,
                "children": scopes,
                "actions": [
                    {
                        "type": "button",
                        "label": CX_REVOKE_LABEL,
                        "style": "outlined",
                        "enabled": a.can_revoke,
                        "endpoint": "/v1/dashboard/revoke",
                        "method": "POST",
                        "body": {"arrangementId": a.arrangement_id},
                    },
                    {
                        "type": "button",
                        "label": CX_REAUTH_LABEL,
                        "style": "primary",
                        "visible_if": a.needs_reauthorisation,
                        "endpoint": "/v1/dashboard/reauthorise",
                        "method": "POST",
                        "body": {"arrangementId": a.arrangement_id},
                    },
                ],
            })
        })
        .collect();
    let notice_widgets: Vec<serde_json::Value> = notices
        .iter()
        .map(|n| {
            serde_json::json!({
                "type": "banner",
                "kind": n.kind,
                "text": n.message,
            })
        })
        .collect();
    serde_json::json!({
        "page": {
            "title": CX_DASHBOARD_TITLE,
            "subtitle": CX_DASHBOARD_INTRO,
        },
        "widgets": [
            {"type": "column", "children": notice_widgets},
            {"type": "column", "children": cards},
        ],
        "footer": "You can withdraw your consent at any time. Sharing stops immediately.",
    })
}

/// Load the consumer's arrangements for the dashboard.
async fn load_dashboard(
    state: &AppState,
    env_id: Uuid,
    customer_id: Uuid,
) -> Result<(Vec<DashboardArrangement>, Vec<DashboardNotice>), (StatusCode, String)> {
    let mut conn = state.pool.begin().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    arrangement::set_tenant_context(&mut conn, env_id).await;
    let rows = sqlx::query(
        r#"SELECT arrangement_id, recipient_brand_id, status, permissions,
                  reauth_due_at
             FROM openfin8_au.arrangements
            WHERE customer_id = $1
            ORDER BY created_at DESC"#,
    )
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    let now = chrono::Utc::now();
    let mut arrangements = Vec::with_capacity(rows.len());
    for row in &rows {
        let status: String = row.get("status");
        let reauth_due: Option<chrono::DateTime<chrono::Utc>> = row.get("reauth_due_at");
        let needs_reauth = status == arrangement::AU_EXPIRED
            || reauth_due
                .map(|d| d <= now + chrono::Duration::days(7))
                .unwrap_or(false);
        let recipient_brand_id: Option<String> = row.get("recipient_brand_id");
        arrangements.push(DashboardArrangement {
            arrangement_id: row.get("arrangement_id"),
            recipient_name: recipient_brand_id.unwrap_or_else(|| "A business".into()),
            status: arrangement::au_wire_status(&status),
            permissions: row.get("permissions"),
            reauthorisation_due_date_time: reauth_due,
            can_revoke: status == arrangement::AU_ACTIVE,
            needs_reauthorisation: needs_reauth,
        });
    }
    let notice_rows = sqlx::query(
        r#"SELECT arrangement_id, kind, due_at, delivered_at
             FROM openfin8_au.reauthorisation_notices
            WHERE arrangement_id IN (
                SELECT arrangement_id FROM openfin8_au.arrangements WHERE customer_id = $1
            )
            ORDER BY due_at DESC"#,
    )
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    let notices = notice_rows
        .iter()
        .map(|row| {
            let kind: String = row.get("kind");
            let message = if kind == "expired" {
                CX_EXPIRED_NOTICE.to_string()
            } else {
                CX_NINETY_DAY_NOTICE.to_string()
            };
            DashboardNotice {
                arrangement_id: row.get("arrangement_id"),
                kind,
                message,
                due_at: row.get("due_at"),
                delivered: row
                    .get::<Option<chrono::DateTime<chrono::Utc>>, _>("delivered_at")
                    .is_some(),
            }
        })
        .collect();
    Ok((arrangements, notices))
}

/// `GET /v1/dashboard/ui` - the SDUI dashboard definition.
#[utoipa::path(
    get,
    path = "/v1/dashboard/ui",
    responses(
        (status = 200, description = "The SDUI dashboard definition (the CX-mandated consent dashboard)"),
        (status = 401, description = "Not authenticated"),
    ),
    security(),
    tag = "dashboard",
)]
pub async fn dashboard_ui(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let a = arrangement::authorize(&state, &headers, "dashboard:read").await?;
    // The consumer identity: the dashboard is the consumer's own surface -
    // the bearer subject IS the customer.
    let customer_id = uuid::Uuid::parse_str(&a.claims.sub).map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "the token subject is not a customer id".to_string(),
        )
    })?;
    let (arrangements, notices) = load_dashboard(&state, a.env_id(), customer_id).await?;
    Ok(Json(dashboard_sdui(&arrangements, &notices)))
}

/// `GET /v1/dashboard/consents` - the consumer's arrangements (the
/// dashboard's view surface).
#[utoipa::path(
    get,
    path = "/v1/dashboard/consents",
    responses(
        (status = 200, description = "The consumer's arrangements"),
        (status = 401, description = "Not authenticated"),
    ),
    security(),
    tag = "dashboard",
)]
pub async fn dashboard_consents(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let a = arrangement::authorize(&state, &headers, "dashboard:read").await?;
    let customer_id = uuid::Uuid::parse_str(&a.claims.sub).map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "the token subject is not a customer id".to_string(),
        )
    })?;
    let (arrangements, notices) = load_dashboard(&state, a.env_id(), customer_id).await?;
    let data = serde_json::json!({ "arrangements": arrangements, "notices": notices });
    let self_url = format!("{}/v1/dashboard/arrangements", state.provider_prefix);
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&data),
        &self_url,
        None,
        None,
    )))
}

/// `POST /v1/dashboard/revoke` - the consumer's dashboard revocation (the
/// CX obligation's action). Lands on the same terminal consent record.
#[utoipa::path(
    post,
    path = "/v1/dashboard/revoke",
    request_body = DashboardRevokeRequest,
    responses(
        (status = 200, description = "The arrangement revoked"),
        (status = 403, description = "The arrangement does not belong to this consumer"),
        (status = 404, description = "Unknown arrangement id"),
    ),
    security(),
    tag = "dashboard",
)]
pub async fn dashboard_revoke(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(req): Json<DashboardRevokeRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let a = arrangement::authorize(&state, &headers, "dashboard:write").await?;
    let customer_id = uuid::Uuid::parse_str(&a.claims.sub).map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "the token subject is not a customer id".to_string(),
        )
    })?;
    // Ownership: the consumer may only revoke their OWN arrangements (the
    // dashboard is consumer-scoped; the ADR endpoint is arrangement-scoped).
    let mut conn = state.pool.begin().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    arrangement::set_tenant_context(&mut conn, a.env_id()).await;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT customer_id FROM openfin8_au.arrangements WHERE arrangement_id = $1",
    )
    .bind(req.arrangement_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?
    .flatten();
    if owner != Some(customer_id) {
        return Err((
            StatusCode::FORBIDDEN,
            "the arrangement does not belong to this consumer".into(),
        ));
    }
    arrangement::revoke_arrangement(
        &state,
        a.env_id(),
        req.arrangement_id,
        "consumer",
        Some("revoked via the consumer dashboard"),
    )
    .await?;
    Ok(Json(serde_json::json!({
        "data": {
            "arrangementId": req.arrangement_id,
            "status": arrangement::au_wire_status(arrangement::AU_REVOKED),
        }
    })))
}

// ── Discovery (the CDR common surface, unauthenticated) ───────────────

/// One outage document (the CDR discovery `GET /discovery/outages` item).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OutageDocument {
    /// The affected endpoint family.
    pub endpoint: String,
    /// Whether the outage is partial.
    #[serde(rename = "isPartial")]
    pub is_partial: bool,
    /// The expected start.
    #[serde(rename = "expectedStart")]
    pub expected_start: chrono::DateTime<chrono::Utc>,
    /// The expected end (absent when open-ended).
    #[serde(rename = "expectedEnd", skip_serializing_if = "Option::is_none")]
    pub expected_end: Option<chrono::DateTime<chrono::Utc>>,
    /// The human explanation.
    #[serde(rename = "explanation", skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

/// `GET /cds-au/v1/discovery/outages` - the outage schedule (unauthenticated
/// per the CDR standards; discovery is public).
#[utoipa::path(
    get,
    path = "/cds-au/v1/discovery/outages",
    responses(
        (status = 200, description = "The outage schedule (public discovery surface)"),
    ),
    tag = "discovery",
)]
pub async fn discovery_outages(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let mut conn = state.pool.begin().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    arrangement::set_tenant_context(&mut conn, state.env_id()).await;
    let rows = sqlx::query(
        r#"SELECT endpoint, is_partial, expected_start, expected_end, explanation
             FROM openfin8_au.discovery_outages
            ORDER BY expected_start DESC"#,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "database error".to_string(),
        )
    })?;
    let outages: Vec<OutageDocument> = rows
        .iter()
        .map(|row| OutageDocument {
            endpoint: row.get("endpoint"),
            is_partial: row.get("is_partial"),
            expected_start: row.get("expected_start"),
            expected_end: row.get("expected_end"),
            explanation: row.get("explanation"),
        })
        .collect();
    let data = serde_json::json!({ "outages": outages });
    let self_url = format!(
        "{}/discovery/outages",
        envelope::cdr_prefix(&state.cdr_version)
    );
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&data),
        &self_url,
        None,
        None,
    )))
}

/// `GET /v1/dashboard/notices` - the consumer's outstanding notices (the
/// 90-day / expired ledger).
#[utoipa::path(
    get,
    path = "/v1/dashboard/notices",
    responses(
        (status = 200, description = "The consumer's notices"),
        (status = 401, description = "Not authenticated"),
    ),
    security(),
    tag = "dashboard",
)]
pub async fn dashboard_notices(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let a = arrangement::authorize(&state, &headers, "dashboard:read").await?;
    let customer_id = uuid::Uuid::parse_str(&a.claims.sub).map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "the token subject is not a customer id".to_string(),
        )
    })?;
    let (_, notices) = load_dashboard(&state, a.env_id(), customer_id).await?;
    let data = serde_json::json!({ "notices": notices });
    let self_url = format!("{}/v1/dashboard/notices", state.provider_prefix);
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&data),
        &self_url,
        None,
        None,
    )))
}

/// The discovery availability query (the documented discovery pagination
/// contract; kept for the drift-guard's served-route floor).
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct DiscoveryQuery {
    #[serde(default)]
    pub page: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cx_wording_is_present() {
        // The mandated wording is normative - the constants must be
        // non-empty and the dashboard must render them.
        assert!(!CX_DASHBOARD_TITLE.is_empty());
        assert!(CX_DASHBOARD_INTRO.contains("withdraw your consent"));
        assert!(!CX_REVOKE_LABEL.is_empty());
        assert!(CX_NINETY_DAY_NOTICE.contains("90 days"));
        assert!(CX_EXPIRED_NOTICE.contains("Sharing has stopped"));
    }

    #[test]
    fn the_dashboard_sdui_renders_cards_and_notices() {
        let arr = DashboardArrangement {
            arrangement_id: Uuid::new_v4(),
            recipient_name: "Acme Fintech".into(),
            status: "active".into(),
            permissions: vec!["bank:accounts.basic:read".into()],
            reauthorisation_due_date_time: None,
            can_revoke: true,
            needs_reauthorisation: false,
        };
        let notice = DashboardNotice {
            arrangement_id: arr.arrangement_id,
            kind: "ninety_day".into(),
            message: CX_NINETY_DAY_NOTICE.into(),
            due_at: chrono::Utc::now(),
            delivered: false,
        };
        let sdui = dashboard_sdui(&[arr], &[notice]);
        assert_eq!(sdui["page"]["title"], CX_DASHBOARD_TITLE);
        // The card carries the revoke action.
        let cards = &sdui["widgets"][1]["children"];
        assert_eq!(cards[0]["title"], "Acme Fintech");
        assert_eq!(cards[0]["actions"][0]["label"], CX_REVOKE_LABEL);
        // The notice banner is rendered.
        assert_eq!(sdui["widgets"][0]["children"][0]["kind"], "ninety_day");
    }
}
