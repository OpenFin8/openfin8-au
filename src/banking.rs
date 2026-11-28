// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The CDR banking data plane (DESIGN.md §2, the banking row).
//!
//! The endpoints an accredited data recipient consumes under
//! `GET /cds-au/v{maj}/banking/...`: accounts, balances, transactions,
//! direct debits, payees, scheduled payments, products - plus the
//! sector-agnostic `common` surfaces (customer + customer detail) under
//! `GET /cds-au/v{maj}/common/...`.
//!
//! Every read sits behind the arrangement chokepoint
//! (`arrangement::require_active_arrangement`) with the CDR permission to
//! resource map enforced. Reads proxy to Bank8:Ledger through the public API
//! plus the `bank8::` contracts ONLY (the OBVERT boundary). Out-of-scope
//! resources answer the honest `404 Resource/NotImplemented`, never stubbed
//! data.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::arrangement::{self, AppState};
use crate::envelope::{self, CdrErrorResponse};

/// The CDR error tuple (axum implements IntoResponse for `Json<T>`).
pub type CdrError = (StatusCode, Json<JsonValue>);

/// The banking resources this deployment SERVES (the CDR defined-but-
/// unimplemented rule: the rest answer the honest 404).
pub const BANKING_SERVED: &[&str] = &[
    "accounts",
    "accounts/{accountId}",
    "accounts/{accountId}/balance",
    "accounts/{accountId}/transactions",
    "accounts/{accountId}/direct-debits",
    "accounts/{accountId}/payees",
    "accounts/{accountId}/scheduled-payments",
    "products",
];

/// The permission each banking read requires (the CDR permission → resource
/// map; the chokepoint enforces it).
pub fn required_permission(resource: &str) -> Option<&'static str> {
    match resource {
        "accounts" => Some("bank:accounts.basic:read"),
        "accounts/{accountId}" => Some("bank:accounts.basic:read"),
        "balance" => Some("bank:balances:read"),
        "transactions" => Some("bank:transactions:read"),
        "direct-debits" => Some("bank:direct-debits:read"),
        "payees" => Some("bank:payees:read"),
        "scheduled-payments" => Some("bank:regular_payments:read"),
        "products" => Some("bank:accounts.basic:read"),
        "customer" => Some("common:customer.basic:read"),
        "customer/detail" => Some("common:customer.detail:read"),
        _ => None,
    }
}

/// Map the arrangement error into the CDR error envelope.
fn cdr_error(status: StatusCode, msg: String) -> CdrError {
    let body = if status == StatusCode::NOT_FOUND {
        CdrErrorResponse::not_found(&msg)
    } else {
        CdrErrorResponse::invalid_arrangement(msg)
    };
    (status, Json(serde_json::to_value(body).unwrap_or_default()))
}

/// The Ledger proxy lane (the certificate-presenting transport, workload
/// `openfin8-au-ledger`; the OBVERT boundary - public API only). An absent
/// transport → 503 loudly, never an unauthenticated call.
async fn proxy_ledger(state: &AppState, path: &str) -> Result<JsonValue, CdrError> {
    let http = state
        .ledger_http()
        .ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"errors": [{
                "code": "urn:au-cds:error:cds-all:Service/Unavailable",
                "title": "Service Unavailable",
                "detail": "ledger proxy transport absent (workload certificate not provisioned)"
            }]})),
        ))?
        .clone();
    let resp = http
        .get(format!("{}{}", state.ledger_url, path))
        .send()
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"errors": [{
                    "code": "urn:au-cds:error:cds-all:Service/Unavailable",
                    "title": "Bad Gateway",
                    "detail": format!("ledger proxy: {e}")
                }]})),
            )
        })?;
    resp.json().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({"errors": [{
                "code": "urn:au-cds:error:cds-all:Service/Unavailable",
                "title": "Bad Gateway",
                "detail": format!("ledger decode: {e}")
            }]})),
        )
    })
}

/// The shared banking read: the arrangement gate (the CDR chokepoint) + the
/// Ledger proxy + the CDR envelope. `page`/`page-size` are forwarded so the
/// ledger's paging drives the envelope's pagination links.
async fn banking_read(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    arrangement_id: Uuid,
    permission: &str,
    ledger_path: &str,
    self_path: &str,
    page: &envelope::PageQuery,
) -> Result<JsonValue, CdrError> {
    arrangement::require_active_arrangement(state, headers, arrangement_id, Some(permission))
        .await
        .map_err(|(s, m)| cdr_error(s, m))?;
    let (size, offset) = page.limit_offset();
    let path = format!("{ledger_path}?limit={size}&offset={offset}");
    let doc = proxy_ledger(state, &path).await?;
    let records = doc
        .get("data")
        .and_then(|d| d.as_array().map(|a| a.len() as i64))
        .or_else(|| doc.as_array().map(|a| a.len() as i64));
    let data = envelope::exclude_conditionals(&doc);
    // The `data` member: the ledger's list, or the whole document.
    let data_member = data.get("data").cloned().unwrap_or(data);
    let total_pages = records.map(|n| ((n + size - 1) / size).max(1));
    let (current, _) = page.resolved();
    let page_ctx = total_pages.map(|t| (current, t));
    let self_url = format!("{}{}", state.provider_prefix, self_path);
    Ok(envelope::wrap_response(
        data_member,
        &self_url,
        records,
        page_ctx,
    ))
}

// ── The banking route handlers ────────────────────────────────────────

/// `GET /cds-au/v1/banking/accounts` - the consented account list.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped account list"),
        (status = 403, description = "The arrangement chokepoint verdict"),
        (status = 404, description = "Unknown arrangement id"),
        (status = 503, description = "Ledger proxy transport absent"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_accounts(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:accounts.basic:read",
        "/v1/accounts",
        "/banking/accounts",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}` - one account's detail.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
    ),
    responses(
        (status = 200, description = "The enveloped account document"),
        (status = 403, description = "The arrangement chokepoint verdict"),
        (status = 404, description = "Unknown arrangement id / account"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_account_detail(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:accounts.basic:read",
        &format!("/v1/accounts/{account_id}"),
        &format!("/banking/accounts/{account_id}"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/balance` - the account
/// balance.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/balance",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
    ),
    responses(
        (status = 200, description = "The enveloped balance document"),
        (status = 403, description = "The arrangement chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_balance(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:balances:read",
        &format!("/v1/accounts/{account_id}/balance"),
        &format!("/banking/accounts/{account_id}/balance"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/{resource}` - the per-account
/// sub-resource reads (transactions, direct-debits, payees,
/// scheduled-payments).
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/{resource}",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("resource" = String, Path, description = "transactions | direct-debits | payees | scheduled-payments"),
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
    ),
    responses(
        (status = 200, description = "The enveloped sub-resource list"),
        (status = 403, description = "The arrangement chokepoint verdict"),
        (status = 404, description = "The resource is defined but not implemented"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_account_subresource(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((account_id, resource)): Path<(String, String)>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    // The CDR defined-but-unimplemented rule: an unserved sub-resource
    // answers the honest 404 (never stubbed data).
    let Some(permission) = required_permission(&resource) else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(
                serde_json::to_value(CdrErrorResponse::not_implemented(&resource))
                    .unwrap_or_default(),
            ),
        ));
    };
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        permission,
        &format!("/v1/accounts/{account_id}/{resource}"),
        &format!("/banking/accounts/{account_id}/{resource}"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/products` - the product reference data (the
/// product catalog; arrangement-scoped like every other read in this
/// deployment).
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/products",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
        ("page" = Option<i64>, Query, description = "The page number"),
        ("page-size" = Option<i64>, Query, description = "The page size"),
    ),
    responses(
        (status = 200, description = "The enveloped product list"),
        (status = 403, description = "The arrangement chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_products(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:accounts.basic:read",
        "/v1/products",
        "/banking/products",
        &q.page,
    )
    .await
    .map(Json)
}

// ── The common (sector-agnostic) route handlers ───────────────────────

/// `GET /cds-au/v1/common/customer` - the customer's basic identity (the
/// PPID-bearing surface; the raw identifier never crosses).
#[utoipa::path(
    get,
    path = "/cds-au/v1/common/customer",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
    ),
    responses(
        (status = 200, description = "The enveloped customer document"),
        (status = 403, description = "The arrangement chokepoint verdict"),
    ),
    security(),
    tag = "common",
)]
pub async fn get_customer(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "common:customer.basic:read",
        "/v1/customers/current",
        "/common/customer",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/common/customer/detail` - the customer's detailed
/// identity (the higher-permission surface).
#[utoipa::path(
    get,
    path = "/cds-au/v1/common/customer/detail",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR arrangement id"),
    ),
    responses(
        (status = 200, description = "The enveloped customer-detail document"),
        (status = 403, description = "The arrangement chokepoint verdict"),
    ),
    security(),
    tag = "common",
)]
pub async fn get_customer_detail(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "common:customer.detail:read",
        "/v1/customers/current/detail",
        "/common/customer/detail",
        &q.page,
    )
    .await
    .map(Json)
}

/// The banking/common read query: the arrangement id (the chokepoint's join
/// key) + the CDR pagination params.
#[derive(Debug, serde::Deserialize)]
pub struct ArrangementQuery {
    #[serde(rename = "arrangementId")]
    pub arrangement_id: Uuid,
    #[serde(flatten)]
    pub page: envelope::PageQuery,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_permission_map_covers_the_served_set() {
        for r in [
            "accounts",
            "balance",
            "transactions",
            "direct-debits",
            "payees",
            "scheduled-payments",
            "products",
            "customer",
            "customer/detail",
        ] {
            assert!(
                required_permission(r).is_some(),
                "{r} must map a permission"
            );
        }
        assert!(required_permission("widgets").is_none());
    }

    #[test]
    fn the_served_set_is_the_cdr_banking_family() {
        assert!(BANKING_SERVED.contains(&"accounts/{accountId}/balance"));
        assert!(BANKING_SERVED.contains(&"accounts/{accountId}/transactions"));
        assert!(!BANKING_SERVED.contains(&"accounts/{accountId}/widgets"));
    }
}
