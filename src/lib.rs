// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! Library target for the openfin8-au service (the integration tests and the
//! e2e harness link against this; the binary is `src/main.rs`).
//!
//! The AU adapter over the openfin8-core kernel - the Consumer Data Right
//! (CDR) data plane: the banking-sector data-holder surface, the
//! sharing-arrangement consent model with the 90-day reauthorisation rule,
//! the CDR Register-mediated ceremony (PAR + PKCE + mTLS, Levels of
//! Assurance, PPID), and the binding consumer-experience obligations (the
//! consent dashboard, mandated wording, notifications).
//!
//! Module map:
//! - [`profile`] - the AU jurisdiction `Profile` value.
//! - [`arrangement`] - the sharing-arrangement consent model + state.
//! - [`ceremony`] - the CDR Register, LoA, PPID, PAR/PKCE/mTLS.
//! - [`envelope`] - the CDR envelope + error model + versioning headers.
//! - [`banking`] - the banking + common data plane.
//! - [`dashboard`] - the consumer dashboard + 90-day notices + discovery.
//! - [`router`] - the route table + state build + routes.
//! - [`registration`] - the self-registration data.
//! - [`openapi`] - the published (vendored) spec.

pub mod arrangement;
pub mod banking;
pub mod ceremony;
pub mod dashboard;
pub mod envelope;
pub mod openapi;
pub mod profile;
pub mod registration;
pub mod router;

/// The utoipa dump for `registration::print` - the published spec as JSON.
/// Kept in the lib (not `openapi.rs`) so test harnesses embedding
/// `registration.rs` via `#[path]` never carry it.
pub fn openapi_dump() -> serde_json::Value {
    use utoipa::OpenApi as _;
    serde_json::to_value(openapi::AuOpenApi::openapi()).unwrap_or(serde_json::Value::Null)
}
