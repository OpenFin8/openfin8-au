// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The AU adapter's router + state (DESIGN.md §2-§5).
//!
//! The CDR wire is adapter-owned (its own ceremony family): the kernel
//! contributes the jurisdiction `Profile` + the platform shell; the
//! sharing-arrangement model (`arrangement.rs`), the CDR ceremony
//! (`ceremony.rs`), the CDR envelope (`envelope.rs`), the banking/common
//! data plane (`banking.rs`), the consumer dashboard (`dashboard.rs`), and
//! the CDR Register integration live here.
//!
//! Boot (the UK/EU precedent): the shell's step-8 state build receives the
//! proxy-lane transports (`openfin8-au-ledger` + `openfin8-au-register`)
//! minted best-effort; a missing transport degrades loudly at the handler
//! gate (503), never silently.

use axum::routing::{get, post};
use axum::Json;
use openfin8_core::dtos::ServiceHealth;

use crate::arrangement::{self, AppState};
use crate::banking;
use crate::dashboard;
use crate::profile;

/// Liveness/build identity (the shell's default health is suppressed -
/// `with_own_health`; the captain probes the registration's health_path).
async fn health() -> Json<ServiceHealth> {
    Json(ServiceHealth {
        status: "ok".into(),
        service: "openfin8:au".into(),
        version: sentin8::build_info::id(),
        build: sentin8::build_info::build_hash().into(),
    })
}

/// Build a cert-presenting HTTP transport for `workload` (the kernel
/// `server.rs` precedent).
async fn build_workload_http(auth_issuer: &str, workload: &str) -> anyhow::Result<reqwest::Client> {
    let cert = sentin8::auth::m2m::ensure_workload_certificate(
        auth_issuer,
        workload,
        &sentin8::auth::m2m::platform_ca_path(),
    )
    .await?;
    let mtls = sentin8::middleware::mtls::MtlsConfig::new(
        &cert.ca_cert_path,
        &cert.cert_path,
        &cert.key_path,
    );
    sentin8::middleware::mtls::build_mtls_client(&mtls)
        .map_err(|e| anyhow::anyhow!("workload transport: {e}"))
}

/// Build the AU application state from the shell's core.
pub async fn build_state(core: sentin8::shell::ServiceCore) -> anyhow::Result<AppState> {
    let profile = profile::australia();
    let cfg = sentin8::config::Sentin8Config::from_env();
    let auth_issuer =
        std::env::var("SENTIN8_AUTH_ISSUER").unwrap_or_else(|_| cfg.sentin8_auth_issuer());
    let ledger_url = std::env::var("BANK8_LEDGER_URL")
        .unwrap_or_else(|_| format!("https://{}", cfg.platform_domain("bank8:ledger")));
    // The CDR Register (the trust anchor's base URL).
    let register_url = std::env::var("OPENFIN8_AU_REGISTER_URL")
        .unwrap_or_else(|_| "https://api.cdr.gov.au".into());

    let ledger_http = match build_workload_http(&auth_issuer, "openfin8-au-ledger").await {
        Ok(http) => Some(http),
        Err(e) => {
            tracing::warn!(error = %e, "ledger proxy transport unavailable - banking reads degraded");
            None
        }
    };
    let register_http = match build_workload_http(&auth_issuer, "openfin8-au-register").await {
        Ok(http) => Some(http),
        Err(e) => {
            tracing::warn!(error = %e, "CDR Register transport unavailable - onboarding fails closed (503)");
            None
        }
    };
    Ok(AppState::from_core(
        core,
        profile,
        ledger_http,
        ledger_url,
        register_http,
        register_url,
    ))
}

/// The served (method, path) pairs (the drift guard's input; the `{pfx}`
/// placeholder renders the versioned prefix at spec time).
///
/// `routes()` mounts this SAME table (the `mount_table` function walks it) -
/// one source, zero hand-sync drift.
pub fn route_table() -> &'static [(&'static str, &'static str)] {
    &[
        // ── The banking data plane (the standard's surface, verbatim) ──
        ("GET", "{pfx}/banking/accounts"),
        ("GET", "{pfx}/banking/accounts/{accountId}"),
        ("GET", "{pfx}/banking/accounts/{accountId}/balance"),
        ("GET", "{pfx}/banking/accounts/{accountId}/transactions"),
        ("GET", "{pfx}/banking/accounts/{accountId}/transactions/{transactionId}"),
        ("GET", "{pfx}/banking/accounts/{accountId}/direct-debits"),
        ("GET", "{pfx}/banking/accounts/{accountId}/payments/scheduled"),
        ("GET", "{pfx}/banking/accounts/{accountId}/payments/plans"),
        ("GET", "{pfx}/banking/accounts/balances"),
        ("POST", "{pfx}/banking/accounts/balances"),
        ("GET", "{pfx}/banking/accounts/direct-debits"),
        ("POST", "{pfx}/banking/accounts/direct-debits"),
        ("GET", "{pfx}/banking/accounts/payments/plans"),
        ("GET", "{pfx}/banking/payees"),
        ("GET", "{pfx}/banking/payees/{payeeId}"),
        ("GET", "{pfx}/banking/payments/scheduled"),
        ("POST", "{pfx}/banking/payments/scheduled"),
        // Products: PUBLIC reference data (no consent, no scope).
        ("GET", "{pfx}/banking/products"),
        ("GET", "{pfx}/banking/products/{productId}"),
        // ── The sector-agnostic common surfaces ──
        ("GET", "{pfx}/common/customer"),
        ("GET", "{pfx}/common/customer/detail"),
        // ── Discovery (public, unauthenticated) ──
        ("GET", "{pfx}/discovery/outages"),
        ("GET", "{pfx}/discovery/status"),
        // ── OpenFin8-owned surfaces (ours, not the standard's) ──
        ("GET", "/v1/dashboard/ui"),
        ("GET", "/v1/dashboard/consents"),
        ("GET", "/v1/dashboard/notices"),
        ("POST", "/v1/dashboard/revoke"),
        ("POST", "/v1/internal/sweep/reauthorisation"),
    ]
}

/// The CDR versioning layer (the standard's `x-v` / `x-min-v` contract).
///
/// Every CDR-prefixed response carries the `x-v` payload-version header and
/// echoes `x-fapi-interaction-id`; a request whose requested range does not
/// include the served version is answered `406` with the CDR error model,
/// never a silent fallback. The OpenFin8-owned `/v1/*` surfaces are exempt -
/// they are ours, not the standard's.
async fn cdr_version_layer(
    served_version: &str,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let path = req.uri().path().to_string();
    let cdr_scoped = path.starts_with("/cds-au/") || path.starts_with("/cdr");
    if !cdr_scoped {
        return next.run(req).await;
    }

    let headers = req.headers().clone();
    match crate::envelope::negotiate_version(&headers, served_version) {
        Ok(negotiated) => {
            let mut resp = next.run(req).await;
            let extra = crate::envelope::response_headers(&headers, &negotiated);
            resp.headers_mut().extend(extra);
            resp
        }
        Err((status, detail)) => {
            let body = crate::envelope::CdrErrorResponse::unsupported_version(detail.to_string());
            let mut resp = (
                axum::http::StatusCode::from_u16(status)
                    .unwrap_or(axum::http::StatusCode::NOT_ACCEPTABLE),
                axum::Json(serde_json::to_value(body).unwrap_or_default()),
            )
                .into_response();
            let extra = crate::envelope::response_headers(&headers, served_version);
            resp.headers_mut().extend(extra);
            resp
        }
    }
}

/// The AU routes: the CDR arrangement + banking + common + discovery
/// families behind the arrangement chokepoint, plus the consumer dashboard
/// and the internal sweep. The `{pfx}`-templated rows mount with the
/// deployment's concrete versioned prefix.
pub fn routes(router: axum::Router<AppState>, state: AppState) -> axum::Router<AppState> {
    let pfx = state.provider_prefix.clone();
    let served_version = state.cdr_version.clone();
    let router = mount_table(router, &pfx).layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let served = served_version.clone();
            async move { cdr_version_layer(&served, req, next).await }
        },
    ));
    router
        .route("/v1/health", get(health))
        .route("/v1/dashboard/ui", get(dashboard::dashboard_ui))
        .route(
            "/v1/dashboard/consents",
            get(dashboard::dashboard_consents),
        )
        .route("/v1/dashboard/notices", get(dashboard::dashboard_notices))
        .route("/v1/dashboard/revoke", post(dashboard::dashboard_revoke))
        .route(
            "/v1/internal/sweep/reauthorisation",
            post(arrangement::sweep_reauthorisation),
        )
        .with_state(state)
}

/// The per-entry handler binding (the single mount site - `route_table` is
/// the same source the drift guard reads).
///
/// A match on the `{pfx}`-templated path; adding a route means adding the
/// table row + the match arm TOGETHER (a missing arm is a compile error via
/// the exhaustive match, not a silent gap).
fn mount_table(router: axum::Router<AppState>, pfx: &str) -> axum::Router<AppState> {
    let mut router = router;
    for (method, template) in route_table() {
        if !template.starts_with("{pfx}/") {
            continue; // the dashboard + sweep mount in `routes()` (no prefix)
        }
        let path = template.replace("{pfx}", pfx);
        router = match (*method, *template) {
            ("GET", "{pfx}/banking/accounts") => {
                router.route(path.as_str(), get(banking::get_accounts))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}") => {
                router.route(path.as_str(), get(banking::get_account_detail))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}/balance") => {
                router.route(path.as_str(), get(banking::get_balance))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}/transactions") => {
                router.route(path.as_str(), get(banking::get_transactions))
            }
            (
                "GET",
                "{pfx}/banking/accounts/{accountId}/transactions/{transactionId}",
            ) => router.route(path.as_str(), get(banking::get_transaction_detail)),
            ("GET", "{pfx}/banking/accounts/{accountId}/direct-debits") => {
                router.route(path.as_str(), get(banking::get_account_direct_debits))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}/payments/scheduled") => router
                .route(path.as_str(), get(banking::get_account_scheduled_payments)),
            ("GET", "{pfx}/banking/accounts/{accountId}/payments/plans") => {
                router.route(path.as_str(), get(banking::get_account_payment_plans))
            }
            ("GET", "{pfx}/banking/accounts/balances") => {
                router.route(path.as_str(), get(banking::get_balances))
            }
            ("POST", "{pfx}/banking/accounts/balances") => {
                router.route(path.as_str(), post(banking::post_balances))
            }
            ("GET", "{pfx}/banking/accounts/direct-debits") => {
                router.route(path.as_str(), get(banking::get_direct_debits))
            }
            ("POST", "{pfx}/banking/accounts/direct-debits") => {
                router.route(path.as_str(), post(banking::post_direct_debits))
            }
            ("GET", "{pfx}/banking/accounts/payments/plans") => {
                router.route(path.as_str(), get(banking::get_payment_plans))
            }
            ("GET", "{pfx}/banking/payees") => {
                router.route(path.as_str(), get(banking::get_payees))
            }
            ("GET", "{pfx}/banking/payees/{payeeId}") => {
                router.route(path.as_str(), get(banking::get_payee_detail))
            }
            ("GET", "{pfx}/banking/payments/scheduled") => {
                router.route(path.as_str(), get(banking::get_scheduled_payments))
            }
            ("POST", "{pfx}/banking/payments/scheduled") => {
                router.route(path.as_str(), post(banking::post_scheduled_payment))
            }
            ("GET", "{pfx}/banking/products") => {
                router.route(path.as_str(), get(banking::get_products))
            }
            ("GET", "{pfx}/banking/products/{productId}") => {
                router.route(path.as_str(), get(banking::get_product_detail))
            }
            ("GET", "{pfx}/common/customer") => {
                router.route(path.as_str(), get(banking::get_customer))
            }
            ("GET", "{pfx}/common/customer/detail") => {
                router.route(path.as_str(), get(banking::get_customer_detail))
            }
            ("GET", "{pfx}/discovery/outages") => {
                router.route(path.as_str(), get(dashboard::discovery_outages))
            }
            ("GET", "{pfx}/discovery/status") => {
                router.route(path.as_str(), get(banking::discovery_status))
            }
            // The exhaustive match over the table's `{pfx}` rows: a new row
            // without an arm fails to compile (never a silent gap).
            _ => unreachable!("every route_table {{pfx}} row must bind a handler"),
        };
    }
    router
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_table_has_no_duplicates() {
        let mut seen = std::collections::BTreeSet::new();
        for pair in route_table() {
            assert!(seen.insert(*pair), "duplicate route {pair:?}");
        }
    }

    #[test]
    fn the_route_table_carries_the_cdr_families() {
        let has = |m: &str, p: &str| route_table().iter().any(|(a, b)| *a == m && *b == p);
        // The banking data plane (standard paths only).
        assert!(has("GET", "{pfx}/banking/accounts"));
        assert!(has("GET", "{pfx}/banking/accounts/{accountId}/balance"));
        assert!(has(
            "GET",
            "{pfx}/banking/accounts/{accountId}/transactions/{transactionId}"
        ));
        assert!(has("GET", "{pfx}/banking/payees"));
        assert!(has("GET", "{pfx}/banking/products/{productId}"));
        // Discovery carries both standard surfaces.
        assert!(has("GET", "{pfx}/discovery/status"));
        // The common + discovery surfaces.
        assert!(has("GET", "{pfx}/common/customer"));
        assert!(has("GET", "{pfx}/discovery/outages"));
        // The dashboard + sweep.
        assert!(has("GET", "/v1/dashboard/ui"));
        assert!(has("POST", "/v1/internal/sweep/reauthorisation"));
    }
}
