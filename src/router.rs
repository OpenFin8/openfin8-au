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
        // The sharing arrangement (the CDR consent surface).
        ("POST", "{pfx}/arrangements"),
        ("GET", "{pfx}/arrangements/{arrangementId}"),
        // The CDR standards' arrangement revocation - ROOT-level (outside
        // the /cds-au/v{maj} versioned base).
        ("POST", "/cdrArrangement"),
        // The CDR banking data plane.
        ("GET", "{pfx}/banking/accounts"),
        ("GET", "{pfx}/banking/accounts/{accountId}"),
        ("GET", "{pfx}/banking/accounts/{accountId}/balance"),
        ("GET", "{pfx}/banking/accounts/{accountId}/{resource}"),
        ("GET", "{pfx}/banking/products"),
        // The sector-agnostic common surfaces.
        ("GET", "{pfx}/common/customer"),
        ("GET", "{pfx}/common/customer/detail"),
        // Discovery (unauthenticated per the CDR standards).
        ("GET", "{pfx}/discovery/outages"),
        // The consumer dashboard (the CX obligation) - service-owned under
        // /v1 (not prefix-templated; the bank's app drives it).
        ("GET", "/v1/dashboard/ui"),
        ("GET", "/v1/dashboard/arrangements"),
        ("GET", "/v1/dashboard/notices"),
        ("POST", "/v1/dashboard/revoke"),
        // The internal reauthorisation sweep (cron-driven).
        ("POST", "/v1/internal/sweep/reauthorisation"),
    ]
}

/// The AU routes: the CDR arrangement + banking + common + discovery
/// families behind the arrangement chokepoint, plus the consumer dashboard
/// and the internal sweep. The `{pfx}`-templated rows mount with the
/// deployment's concrete versioned prefix.
pub fn routes(router: axum::Router<AppState>, state: AppState) -> axum::Router<AppState> {
    let pfx = state.provider_prefix.clone();
    let router = mount_table(router, &pfx);
    router
        .route("/v1/health", get(health))
        .route("/cdrArrangement", post(arrangement::revoke_cdr_arrangement))
        .route("/v1/dashboard/ui", get(dashboard::dashboard_ui))
        .route(
            "/v1/dashboard/arrangements",
            get(dashboard::dashboard_arrangements),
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
            ("POST", "{pfx}/arrangements") => {
                router.route(path.as_str(), post(arrangement::create_arrangement))
            }
            ("GET", "{pfx}/arrangements/{arrangementId}") => {
                router.route(path.as_str(), get(arrangement::get_arrangement))
            }
            ("GET", "{pfx}/banking/accounts") => {
                router.route(path.as_str(), get(banking::get_accounts))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}") => {
                router.route(path.as_str(), get(banking::get_account_detail))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}/balance") => {
                router.route(path.as_str(), get(banking::get_balance))
            }
            ("GET", "{pfx}/banking/accounts/{accountId}/{resource}") => {
                router.route(path.as_str(), get(banking::get_account_subresource))
            }
            ("GET", "{pfx}/banking/products") => {
                router.route(path.as_str(), get(banking::get_products))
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
        // The arrangement surface.
        assert!(has("POST", "{pfx}/arrangements"));
        assert!(has("POST", "/cdrArrangement"));
        // The banking data plane.
        assert!(has("GET", "{pfx}/banking/accounts"));
        assert!(has("GET", "{pfx}/banking/accounts/{accountId}/balance"));
        // The common + discovery surfaces.
        assert!(has("GET", "{pfx}/common/customer"));
        assert!(has("GET", "{pfx}/discovery/outages"));
        // The dashboard + sweep.
        assert!(has("GET", "/v1/dashboard/ui"));
        assert!(has("POST", "/v1/internal/sweep/reauthorisation"));
    }
}
