// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The AU jurisdiction profile (the kernel's `Profile` value, supplied by
//! this adapter at boot).
//!
//! `openfin8-core` ships constructors for the jurisdictions that landed
//! before the CDR family (`canada`, `united_states`, `european_union`,
//! `united_kingdom`). The AU adapter supplies its own profile value here -
//! the same runtime contract (env prefix, family, schema, scopes, version),
//! with the CDR identity - without forking the kernel.
//!
//! Two CDR deltas the kernel's `Profile` deliberately does not encode:
//!
//! 1. **The wire prefix** is `/cds-au/v{maj}`, not `/fdx/v{major}`. The
//!    kernel's `Profile::provider_prefix()` is FDX-shaped, so this adapter
//!    derives its prefix from [`crate::envelope::cdr_prefix`] instead (see
//!    `arrangement::AppState::from_core`).
//! 2. **The `fdx_version` field carries the CDR standards version** (the
//!    adapter's own `OPENFIN8_AU_VERSION`, default `1.36.0`) - the same
//!    reuse the EU and UK adapters make of that field for their own wire
//!    versions.

use openfin8_core::profile::Profile;

/// The CDR standards version default (the served line).
pub const DEFAULT_CDR_VERSION: &str = "1.36.0";

/// Build the AU jurisdiction profile.
///
/// Every identity string the shared machinery needs derives from this one
/// value: env prefix `OPENFIN8_AU`, event family `openfin8-au`, schema
/// `openfin8_au`, scopes `openfin8:au:*`.
pub fn australia() -> Profile {
    Profile {
        jurisdiction: "au",
        service_type: "openfin8:au",
        binary: "openfin8-au",
        env_prefix: "OPENFIN8_AU",
        family: "openfin8-au",
        stream_family: "openfin8-au",
        schema: "openfin8_au",
        // The CDR version column on `provider_profiles` (the CDR line, not
        // the FDX/OB spellings the other adapters use).
        version_column: "cdr_version",
        scope_prefix: "openfin8:au",
        fdx_version: std::env::var("OPENFIN8_AU_VERSION")
            .unwrap_or_else(|_| DEFAULT_CDR_VERSION.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_au_profile_identity() {
        // The env prefix must match what the shell was constructed with
        // (`Sentin8Shell::new("openfin8:au", "OPENFIN8_AU")`) - the captain
        // injects `OPENFIN8_AU_PORT` off it.
        let p = australia();
        assert_eq!(p.jurisdiction, "au");
        assert_eq!(p.service_type, "openfin8:au");
        assert_eq!(p.binary, "openfin8-au");
        assert_eq!(p.env_prefix, "OPENFIN8_AU");
        assert_eq!(p.family, "openfin8-au");
        assert_eq!(p.schema, "openfin8_au");
        assert_eq!(p.scope_prefix, "openfin8:au");
        assert_eq!(p.version_column, "cdr_version");
    }

    #[test]
    fn the_profile_derivations() {
        let p = australia();
        // The scope vocabulary (`openfin8:au:consents:read` etc.).
        assert_eq!(p.scope("consents:read"), "openfin8:au:consents:read");
        // The event grammar (`bank8:openfin8-au:resource:operation` - the
        // kernel's outbox family form).
        assert_eq!(
            p.event("arrangement:created"),
            "bank8:openfin8-au:arrangement:created"
        );
        // The Shield target (`openfin8:au:resource:action`).
        assert_eq!(
            p.target("arrangements:read"),
            "openfin8:au:arrangements:read"
        );
        // The profile-scoped env read.
        assert_eq!(p.env("PORT"), std::env::var("OPENFIN8_AU_PORT").ok());
    }

    #[test]
    fn the_cdr_version_defaults_to_the_v136_line() {
        // Without the env override the profile serves the CDR 1.36.0 line.
        if std::env::var("OPENFIN8_AU_VERSION").is_err() {
            assert_eq!(australia().fdx_version, DEFAULT_CDR_VERSION);
        }
    }
}
