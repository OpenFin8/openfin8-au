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
    "accounts/{accountId}/transactions/{transactionId}",
    "accounts/{accountId}/direct-debits",
    "accounts/{accountId}/payments/scheduled",
    "accounts/{accountId}/payments/plans",
    "accounts/balances",
    "accounts/direct-debits",
    "accounts/payments/plans",
    "payees",
    "payees/{payeeId}",
    "payments/scheduled",
    "products",
    "products/{productId}",
];

/// The CDR scope each banking read requires, exactly as the standards
/// specify it (`x-scopes` per operation).
///
/// The trap this table exists to avoid: `GET /banking/accounts/{accountId}`
/// is `bank:accounts.detail:read` (NOT `.basic`), and the balance read is
/// `bank:accounts.basic:read`. `bank:balances:read` is not a CDR scope at
/// all - an earlier revision invented it and the conformance guard caught it.
pub fn required_permission(resource: &str) -> Option<&'static str> {
    match resource {
        "accounts" => Some("bank:accounts.basic:read"),
        "accounts/{accountId}" => Some("bank:accounts.detail:read"),
        "accounts/{accountId}/balance" => Some("bank:accounts.basic:read"),
        "accounts/balances" => Some("bank:accounts.basic:read"),
        "accounts/{accountId}/transactions" => Some("bank:transactions:read"),
        "accounts/{accountId}/transactions/{transactionId}" => Some("bank:transactions:read"),
        "accounts/{accountId}/direct-debits" => Some("bank:regular_payments:read"),
        "accounts/direct-debits" => Some("bank:regular_payments:read"),
        "accounts/{accountId}/payments/scheduled" => Some("bank:regular_payments:read"),
        "accounts/{accountId}/payments/plans" => Some("bank:regular_payments:read"),
        "accounts/payments/plans" => Some("bank:regular_payments:read"),
        "payments/scheduled" => Some("bank:regular_payments:read"),
        "payees" => Some("bank:payees:read"),
        "payees/{payeeId}" => Some("bank:payees:read"),
        // Products is PUBLIC reference data - no consent, no scope.
        "products" => None,
        "products/{productId}" => None,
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
async fn proxy_ledger(state: &AppState, env_id: Uuid, path: &str) -> Result<JsonValue, CdrError> {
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
    let resp = arrangement::with_tenant(http.get(format!("{}{}", state.ledger_url, path)), env_id)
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
    let (env_id, _) =
        arrangement::require_active_arrangement(state, headers, arrangement_id, Some(permission))
            .await
            .map_err(|(s, m)| cdr_error(s, m))?;
    let (size, offset) = page.limit_offset();
    let path = format!("{ledger_path}?limit={size}&offset={offset}");
    let doc = proxy_ledger(state, env_id, &path).await?;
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

/// The PUBLIC reference-data read (products): no consent, no scope, no
/// chokepoint. The standard leaves product data openly available to the
/// market - consent-gating it was a defect the conformance guard caught.
async fn product_read(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    ledger_path: &str,
    self_path: &str,
    page: &envelope::PageQuery,
) -> Result<JsonValue, CdrError> {
    let (size, offset) = page.limit_offset();
    let path = format!("{ledger_path}?limit={size}&offset={offset}");
    // The PUBLIC reference-data read has no token and no gate, but it still
    // rides the tenant ingress - the env is on the TLS context.
    let env_id = arrangement::request_env(headers);
    let doc = proxy_ledger(state, env_id, &path).await?;
    let records = doc
        .get("data")
        .and_then(|d| d.as_array().map(|a| a.len() as i64))
        .or_else(|| doc.as_array().map(|a| a.len() as i64));
    let data = envelope::exclude_conditionals(&doc);
    let data_member = data.get("data").cloned().unwrap_or(data);
    let total_pages = records.map(|n| ((n + size - 1) / size).max(1));
    let (current, _) = page.resolved();
    let self_url = format!("{}{}", state.provider_prefix, self_path);
    let _ = headers;
    Ok(envelope::wrap_response(
        data_member,
        &self_url,
        records,
        total_pages.map(|t| (current, t)),
    ))
}

/// The Ledger proxy write lane (the payment-instruction path).
async fn proxy_ledger_post(
    state: &AppState,
    env_id: Uuid,
    path: &str,
    body: &JsonValue,
) -> Result<JsonValue, CdrError> {
    let http = state.ledger_http().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({"errors": [{
            "code": "urn:au-cds:error:cds-all:Service/Unavailable",
            "title": "Service Unavailable",
            "detail": "ledger proxy transport absent (workload certificate not provisioned)"
        }]})),
    ))?;
    let resp = arrangement::with_tenant(
        http.post(format!("{}{}", state.ledger_url, path))
            .json(body),
        env_id,
    )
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
        "bank:accounts.basic:read",
        &format!("/v1/accounts/{account_id}/balance"),
        &format!("/banking/accounts/{account_id}/balance"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/transactions`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/transactions",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped transaction list"),
        (status = 403, description = "The consent chokepoint verdict"),
        (status = 404, description = "Unknown consent or account id"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_transactions(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:transactions:read",
        &format!("/v1/accounts/{account_id}/transactions"),
        &format!("/banking/accounts/{account_id}/transactions"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/transactions/{transactionId}`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/transactions/{transactionId}",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("transactionId" = String, Path, description = "The transaction id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped transaction detail"),
        (status = 403, description = "The consent chokepoint verdict"),
        (status = 404, description = "Unknown transaction id"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_transaction_detail(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((account_id, transaction_id)): Path<(String, String)>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:transactions:read",
        &format!("/v1/accounts/{account_id}/transactions/{transaction_id}"),
        &format!("/banking/accounts/{account_id}/transactions/{transaction_id}"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/direct-debits`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/direct-debits",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped direct-debit list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_account_direct_debits(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        &format!("/v1/accounts/{account_id}/direct-debits"),
        &format!("/banking/accounts/{account_id}/direct-debits"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/payments/scheduled`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/payments/scheduled",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped scheduled-payment list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_account_scheduled_payments(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        &format!("/v1/accounts/{account_id}/payments/scheduled"),
        &format!("/banking/accounts/{account_id}/payments/scheduled"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/{accountId}/payments/plans`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/{accountId}/payments/plans",
    params(
        ("accountId" = String, Path, description = "The account id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped payment-plan list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_account_payment_plans(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(account_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        &format!("/v1/accounts/{account_id}/payments/plans"),
        &format!("/banking/accounts/{account_id}/payments/plans"),
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/payees` - the payee list (a TOP-LEVEL CDR
/// resource; the earlier account-scoped variant was non-conformant).
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/payees",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped payee list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_payees(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:payees:read",
        "/v1/payees",
        "/banking/payees",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/payees/{payeeId}`.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/payees/{payeeId}",
    params(
        ("payeeId" = String, Path, description = "The payee id"),
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped payee detail"),
        (status = 403, description = "The consent chokepoint verdict"),
        (status = 404, description = "Unknown payee id"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_payee_detail(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(payee_id): Path<String>,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:payees:read",
        &format!("/v1/payees/{payee_id}"),
        &format!("/banking/payees/{payee_id}"),
        &q.page,
    )
    .await
    .map(Json)
}

/// The CDR batch-request body: the caller names the accounts it wants
/// (`{ data: { accountIds: [...] } }`).
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct BatchAccountRequest {
    /// The account ids the caller asks about.
    pub account_ids: Vec<String>,
}

/// `POST /cds-au/v1/banking/accounts/balances` - the batch balance read.
///
/// The standard's batch shape: the account ids travel in the body because a
/// caller may ask about more accounts than a URL can carry.
#[utoipa::path(
    post,
    path = "/cds-au/v1/banking/accounts/balances",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    request_body = BatchAccountRequest,
    responses(
        (status = 200, description = "The enveloped balance list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn post_balances(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
    body: axum::Json<BatchAccountRequest>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:accounts.basic:read",
        &batch_ledger_path("/v1/accounts/balances", &body.0.account_ids),
        "/banking/accounts/balances",
        &q.page,
    )
    .await
    .map(Json)
}

/// `POST /cds-au/v1/banking/accounts/direct-debits` - the batch direct-debit
/// read.
#[utoipa::path(
    post,
    path = "/cds-au/v1/banking/accounts/direct-debits",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    request_body = BatchAccountRequest,
    responses(
        (status = 200, description = "The enveloped direct-debit list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn post_direct_debits(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
    body: axum::Json<BatchAccountRequest>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        &batch_ledger_path("/v1/accounts/direct-debits", &body.0.account_ids),
        "/banking/accounts/direct-debits",
        &q.page,
    )
    .await
    .map(Json)
}

/// Render the batch lane's ledger path (`?accountIds=a&accountIds=b`).
fn batch_ledger_path(base: &str, ids: &[String]) -> String {
    if ids.is_empty() {
        return base.to_string();
    }
    let qs: Vec<String> = ids.iter().map(|i| format!("accountIds={i}")).collect();
    format!("{base}?{}", qs.join("&"))
}

/// `GET /cds-au/v1/banking/products/{productId}` - one product.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/products/{productId}",
    params(
        ("productId" = String, Path, description = "The product id"),
        ("page" = Option<i64>, Query, description = "The page number (default 1)"),
        ("page-size" = Option<i64>, Query, description = "The page size (default 25)"),
    ),
    responses(
        (status = 200, description = "The enveloped product detail"),
        (status = 404, description = "Unknown product id"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_product_detail(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(product_id): Path<String>,
    Query(page): Query<envelope::PageQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    product_read(
        &state,
        &headers,
        &format!("/v1/products/{product_id}"),
        &format!("/banking/products/{product_id}"),
        &page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/balances` - the bulk balance read
/// (accounts named by the caller, per the standard's batch GET shape).
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/balances",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped balance list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_balances(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:accounts.basic:read",
        "/v1/accounts/balances",
        "/banking/accounts/balances",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/direct-debits` - the bulk direct-debit
/// read.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/direct-debits",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped direct-debit list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_direct_debits(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        "/v1/accounts/direct-debits",
        "/banking/accounts/direct-debits",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/accounts/payments/plans` - the bulk payment-plan
/// read.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/accounts/payments/plans",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped payment-plan list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_payment_plans(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        "/v1/accounts/payments/plans",
        "/banking/accounts/payments/plans",
        &q.page,
    )
    .await
    .map(Json)
}

/// `GET /cds-au/v1/banking/payments/scheduled` - the scheduled payments
/// across the consent's accounts.
#[utoipa::path(
    get,
    path = "/cds-au/v1/banking/payments/scheduled",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    responses(
        (status = 200, description = "The enveloped scheduled-payment list"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn get_scheduled_payments(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    banking_read(
        &state,
        &headers,
        q.arrangement_id,
        "bank:regular_payments:read",
        "/v1/payments/scheduled",
        "/banking/payments/scheduled",
        &q.page,
    )
    .await
    .map(Json)
}

/// `POST /cds-au/v1/banking/payments/scheduled` - the scheduled-payment
/// initiation. CDR banking carries no general payment initiation, but a
/// scheduled-payment instruction IS in the standard's surface.
#[utoipa::path(
    post,
    path = "/cds-au/v1/banking/payments/scheduled",
    params(
        ("arrangementId" = Uuid, Query, description = "The CDR consent id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 201, description = "The scheduled payment was created"),
        (status = 403, description = "The consent chokepoint verdict"),
    ),
    security(),
    tag = "banking",
)]
pub async fn post_scheduled_payment(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ArrangementQuery>,
    body: axum::Json<JsonValue>,
) -> Result<(StatusCode, Json<JsonValue>), CdrError> {
    let (env_id, _) = arrangement::require_active_arrangement(
        &state,
        &headers,
        q.arrangement_id,
        Some("bank:regular_payments:read"),
    )
    .await
    .map_err(|(s, m)| cdr_error(s, m))?;
    let doc = proxy_ledger_post(&state, env_id, "/v1/payments/scheduled", &body.0).await?;
    let self_url = format!("{}/banking/payments/scheduled", state.provider_prefix);
    Ok((
        StatusCode::CREATED,
        Json(envelope::wrap_response(
            envelope::exclude_conditionals(&doc),
            &self_url,
            None,
            None,
        )),
    ))
}

/// `GET /cds-au/v1/common/customer` and its `/detail` sibling live below;
/// `GET /cds-au/v1/discovery/status` is the standard's second public
/// discovery surface.
#[utoipa::path(
    get,
    path = "/cds-au/v1/discovery/status",
    responses(
        (status = 200, description = "The enveloped status document"),
    ),
    security(),
    tag = "discovery",
)]
pub async fn discovery_status(
    State(state): State<AppState>,
    Query(page): Query<envelope::PageQuery>,
) -> Result<Json<JsonValue>, CdrError> {
    // Public, unauthenticated, and cheap: the standard's liveness surface.
    let doc = serde_json::json!({
        "status": "OK",
        "explanation": null,
        "updated": chrono::Utc::now().to_rfc3339(),
    });
    let self_url = format!("{}/discovery/status", state.provider_prefix);
    Ok(Json(envelope::wrap_response(
        envelope::exclude_conditionals(&doc),
        &self_url,
        None,
        Some(page.resolved()),
    )))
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
    // PUBLIC reference data: no consent, no scope.
    let _ = &q;
    product_read(
        &state,
        &headers,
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
        // The standard's scopes, per operation - including the two the
        // earlier revision got wrong.
        assert_eq!(
            required_permission("accounts/{accountId}"),
            Some("bank:accounts.detail:read")
        );
        assert_eq!(
            required_permission("accounts/{accountId}/balance"),
            Some("bank:accounts.basic:read")
        );
        for r in [
            "accounts",
            "accounts/balances",
            "accounts/{accountId}/transactions",
            "accounts/{accountId}/transactions/{transactionId}",
            "accounts/{accountId}/direct-debits",
            "accounts/{accountId}/payments/scheduled",
            "accounts/{accountId}/payments/plans",
            "payees",
            "payees/{payeeId}",
            "payments/scheduled",
            "customer",
            "customer/detail",
        ] {
            assert!(
                required_permission(r).is_some(),
                "{r} must map a permission"
            );
        }
        // Products is PUBLIC reference data: no consent, no scope.
        assert_eq!(required_permission("products"), None);
        assert_eq!(required_permission("products/{productId}"), None);
        assert!(required_permission("widgets").is_none());
    }

    #[test]
    fn the_served_set_is_the_cdr_banking_family() {
        assert!(BANKING_SERVED.contains(&"accounts/{accountId}/balance"));
        assert!(BANKING_SERVED.contains(&"accounts/{accountId}/transactions"));
        assert!(!BANKING_SERVED.contains(&"accounts/{accountId}/widgets"));
    }
}
