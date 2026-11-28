// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! OpenAPI publication drift guard (the vendored case).
//!
//! The Consumer Data Right specifications are published by the Data
//! Standards Body (Data61) under the MIT Open Licence, so the published spec
//! MAY carry the CDR resource paths. The invariants are therefore:
//!
//! 1. The CDR attribution/copyright notice is present in the spec's info
//!    block (the licence requires it to travel with any copied material).
//! 2. Standard-surface paths conform to the CDR prefix
//!    (`/cds-au/v{maj}/{sector}/...` or `/cds-au/v{maj}/{common-surface}`);
//!    nothing masquerades as another standard's surface (no `/fdx/`, no
//!    `/open-banking/` leaks here).
//! 3. OpenFin8-owned paths are all under `/v1/*`.
//! 4. The OpenFin8-owned operation floor holds.

use serde_json::Value;

const CDR_NOTICE_MARKER: &str = "MIT Open Licence";
const CDR_PATH_PREFIX: &str = "/cds-au/v";
/// The CDR standards' arrangement-revocation endpoint is ROOT-level
/// (outside the versioned base).
const CDR_ROOT_PATHS: &[&str] = &["/cdrArrangement"];
const OWNED_PATH_PREFIX: &str = "/v1/";
const OTHER_STD_PREFIXES: &[&str] = &["/fdx/", "/open-banking/"];

fn spec() -> Value {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/openapi.json"))
        .expect("docs/openapi.json - regenerate via --print-registration --section=openapi");
    serde_json::from_str(&text).expect("valid JSON")
}

#[test]
fn openapi_publication_policy_holds() {
    let spec = spec();

    // Invariant 1: the CDR notice travels with the vendored spec.
    let description = spec
        .pointer("/info/description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        description.contains(CDR_NOTICE_MARKER),
        "published spec must carry the CDR specification attribution notice"
    );
    assert!(
        description.contains("Data Standards Body"),
        "published spec must name the Data Standards Body (Data61)"
    );

    // Invariant 2: no other standard's surface leaks into this spec, and
    // every path is either a CDR standard path or an OpenFin8-owned /v1 path.
    let paths = spec
        .get("paths")
        .and_then(Value::as_object)
        .expect("paths object");
    for path in paths.keys() {
        for prefix in OTHER_STD_PREFIXES {
            assert!(
                !path.starts_with(prefix),
                "published spec must not carry another standard's surface path {path}"
            );
        }
        // Invariant 3: nothing outside the two prefixes (plus the CDR
        // root-level revocation endpoint).
        assert!(
            path.starts_with(CDR_PATH_PREFIX)
                || path.starts_with(OWNED_PATH_PREFIX)
                || CDR_ROOT_PATHS.contains(&path.as_str()),
            "path {path} is neither a CDR, a CDR root-level, nor an OpenFin8-owned (/v1/*) path"
        );
    }

    // The CDR path shape: `/cds-au/v{maj}/{sector-or-common}/...` where {maj}
    // is numeric.
    for path in paths.keys().filter(|p| p.starts_with(CDR_PATH_PREFIX)) {
        let rest = &path[CDR_PATH_PREFIX.len()..];
        let maj = rest.split('/').next().unwrap_or_default();
        assert!(
            !maj.is_empty() && maj.chars().all(|c| c.is_ascii_digit()),
            "CDR path {path} must carry a numeric major version segment"
        );
        let sector = rest.split('/').nth(1).unwrap_or_default();
        assert!(
            !sector.is_empty(),
            "CDR path {path} must name a sector or the common discovery surface"
        );
    }
}

#[test]
fn openapi_operation_floor_holds() {
    let spec = spec();
    let paths = spec
        .get("paths")
        .and_then(Value::as_object)
        .expect("paths object");
    let ops: usize = paths
        .values()
        .map(|v| {
            v.as_object()
                .map(|o| o.keys().filter(|k| *k != "parameters").count())
                .unwrap_or(0)
        })
        .sum();
    // The CDR surface floor: arrangements (3) + banking (5) + common (2) +
    // discovery (1) + dashboard (4) + sweep (1) = 16.
    assert!(
        ops >= 16,
        "spec floor: expected >= 16 CDR-surface ops, got {ops}"
    );
    // The version is the crate version, not a stale 0.1.0.
    let version = spec
        .pointer("/info/version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert_eq!(
        version, "1.0.0",
        "published spec version must match the crate version"
    );
}
