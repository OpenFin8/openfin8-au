// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! Router construction smoke test.
//!
//! The static drift guards prove the route TABLE and the spec agree. This
//! test proves the table actually MOUNTS: `routes()` walks the table and
//! builds a real `axum::Router`, which panics on a conflicting/duplicate
//! path, a malformed path template, or an unmatched mount arm. Building the
//! router here turns those runtime panics into a test failure instead of a
//! crash at boot.
//!
//! The state is built without any I/O (a lazy pool + a plain policy engine),
//! so this stays a pure construction check - no database, no network.

use std::sync::Arc;

use openfin8_au_server::arrangement::AppState;
use openfin8_au_server::profile;
use openfin8_au_server::router;

/// A state that needs no live dependencies (lazy pool, local policy engine).
fn test_state() -> AppState {
    // The PQ provider installs first (the platform boot order: before any
    // rustls/reqwest use); idempotent if already installed.
    let _ = sentin8::tls::crypto::sentin8_pq_provider().install_default();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy("postgres://openfin8_au_service@127.0.0.1:5432/openfin8")
        .expect("lazy pool");
    let auth_client = sentin8::auth::client::Client::new(sentin8::auth::client::ClientOptions {
        base_url: "https://auth.invalid".into(),
        api_key: None,
        discovery_ttl: std::time::Duration::from_secs(300),
        jwks_ttl: std::time::Duration::from_secs(300),
    });
    AppState::with_dependencies(
        pool,
        profile::australia(),
        Arc::new(sentin8::shield::PolicyEngine::new("openfin8:au")),
        auth_client,
        "https://ledger.invalid".into(),
        "https://register.invalid".into(),
        "openfin8-au-test".into(),
        "1.36.0".into(),
    )
}

#[tokio::test]
async fn the_router_mounts_without_conflicts() {
    use tower::ServiceExt as _;

    let state = test_state();
    // A duplicate path panics here - the mount is the real check.
    let app = router::routes(axum::Router::new(), state.clone());
    // The shell binds the state with `with_state`; do the same so the
    // router becomes a `Service` we can drive.
    let app = app.with_state(state);
    // Drive one real request: `/v1/health` answers without any dependency.
    let resp = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/v1/health")
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("router served /v1/health");
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn the_state_uses_the_cdr_prefix() {
    let state = test_state();
    // The arrangement chokepoint's prefix is the CDR shape, not FDX's.
    assert_eq!(state.provider_prefix, "/cds-au/v1");
    assert_eq!(state.cdr_version, "1.36.0");
    assert_eq!(state.profile.service_type, "openfin8:au");
}
