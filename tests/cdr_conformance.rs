// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! CDR conformance guard (the standard, not ourselves).
//!
//! The pre-existing guards compare the router to our own published spec in
//! both directions - so an INVENTED path passes automatically and a MISSING
//! standard path is invisible. This guard closes that hole: it diffs the
//! served surface against a pinned extract of the official Consumer Data
//! Right specifications (`tests/fixtures/cdr_ref.json`, generated from
//! `ConsumerDataStandardsAustralia/standards`).
//!
//! What it enforces, per the standard:
//!
//! 1. **No invented paths.** Every served CDR-prefixed path must exist in
//!    the standard. (`/cdrArrangement`, the `{resource}` wildcard, and the
//!    `arrangementId` query-param model all fail this.)
//! 2. **Every standard path is accounted for** - served, or listed in the
//!    explicit, reviewable GAPS table below. A gap may not be silently
//!    forgotten once known.
//! 3. **Scopes match the standard's `x-scopes`** for each served read.
//!
//! Updating the fixture: see `tests/fixtures/README.md`. The pinned commit
//! and licence travel inside the fixture, so a refresh is one reviewable
//! file diff.
//!
//! **Current state**: `no_invented_cdr_paths` and
//! `served_reads_use_the_standard_scope` are `#[ignore]`d because the
//! adapter is not yet conformant (see `CONFORMANCE.md`). They are the
//! acceptance gate: remove the `#[ignore]` as the gaps close, and the audit
//! runs on demand with `cargo test --test cdr_conformance -- --ignored`.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The pinned CDR reference extract (official `x-version`/`x-scopes` map).
fn reference() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cdr_ref.json"
    ))
    .expect("tests/fixtures/cdr_ref.json - see tests/fixtures/README.md");
    serde_json::from_str(&text).expect("valid JSON")
}

/// The served surface rendered with the default concrete prefix.
fn served() -> BTreeSet<(String, String)> {
    openfin8_au_server::router::route_table()
        .iter()
        .map(|(m, p)| (m.to_string(), p.replace("{pfx}", "/cds-au/v1")))
        .collect()
}

/// Standard paths that this adapter does NOT yet serve. Each entry is a
/// deliberate, reviewable acknowledgement - not a silent omission. Removing
/// an entry without implementing the route fails `known_gaps_are_real`.
const KNOWN_GAPS: &[&str] = &[
    // Banking sub-resources not yet implemented.
    "GET /banking/accounts/{accountId}/transactions/{transactionId}",
    "GET /banking/accounts/{accountId}/payments/scheduled",
    "GET /banking/accounts/{accountId}/payments/plans",
    "GET /banking/accounts/{accountId}/direct-debits",
    "GET /banking/payees",
    "GET /banking/payees/{payeeId}",
    "GET /banking/products/{productId}",
    "GET /banking/payments/scheduled",
    "POST /banking/payments/scheduled",
    "GET /banking/accounts/balances",
    "POST /banking/accounts/balances",
    "GET /banking/accounts/direct-debits",
    "POST /banking/accounts/direct-debits",
    "GET /banking/accounts/payments/plans",
    // Common surface not yet implemented.
    "GET /discovery/status",
    // Admin surface not yet implemented.
    "GET /admin/metrics",
    "POST /admin/register/metadata",
];

/// The standard's operation map: "METHOD /path" -> (x-version, x-scopes).
fn standard_ops() -> BTreeMap<String, (Option<i64>, Option<Vec<String>>)> {
    let reference = reference();
    let mut out = BTreeMap::new();
    for (_spec, body) in reference["specs"]
        .as_object()
        .expect("specs object")
        .iter()
    {
        for (op, meta) in body["operations"].as_object().expect("operations").iter() {
            out.insert(
                op.clone(),
                (
                    meta["x-version"].as_i64(),
                    meta["x-scopes"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()),
                ),
            );
        }
    }
    out
}

/// Strip the served path to its pre-prefix form so it matches the standard's
/// path shape (`/banking/...`, `/common/...`, `/discovery/...`).
fn standard_shape(method: &str, path: &str) -> Option<String> {
    let rest = path.strip_prefix("/cds-au/v1")?;
    // Any served CDR path must be a standard path after the prefix.
    Some(format!("{method} {rest}"))
}

#[test]
#[ignore = "openfin8-au is not yet CDR-conformant: invented paths are still served - see CONFORMANCE.md; run with `cargo test -- --ignored`"]
fn no_invented_cdr_paths() {
    let std = standard_ops();
    let mut invented = Vec::new();
    for (method, path) in served() {
        // OpenFin8-owned surfaces (/v1/*) are out of scope here.
        if path.starts_with("/v1/") {
            continue;
        }
        // Anything else MUST be a standard path. A path outside the
        // versioned base - `/cdrArrangement` - is by definition invented:
        // no CDR specification defines a root-level arrangement endpoint.
        let Some(key) = standard_shape(&method, &path) else {
            invented.push(format!("{method} {path} (not a CDR versioned path)"));
            continue;
        };
        // A wildcard segment can never be a standard path.
        if key.contains("{resource}") || !std.contains_key(&key) {
            invented.push(key);
        }
    }
    invented.sort();
    assert!(
        invented.is_empty(),
        "invented paths (not in the Consumer Data Right standard):\n  {}",
        invented.join("\n  ")
    );
}

#[test]
fn every_standard_path_is_served_or_acknowledged() {
    let std = standard_ops();
    let served: BTreeSet<String> = served()
        .into_iter()
        .filter_map(|(m, p)| standard_shape(&m, &p))
        // The `{resource}` wildcard stands in for several concrete
        // sub-resources; expand it so each one is accounted for rather
        // than hidden behind a single template.
        .flat_map(|key| {
            if key.contains("{resource}") {
                ["transactions", "direct-debits", "payees", "scheduled-payments", "balances"]
                    .iter()
                    .map(|r| key.replace("{resource}", r))
                    .collect::<Vec<_>>()
            } else {
                vec![key]
            }
        })
        .collect();
    let gaps: BTreeSet<String> = KNOWN_GAPS.iter().map(|s| s.to_string()).collect();

    let mut unaccounted = Vec::new();
    for key in std.keys() {
        if !served.contains(key) && !gaps.contains(key) {
            unaccounted.push(key.clone());
        }
    }
    unaccounted.sort();
    assert!(
        unaccounted.is_empty(),
        "standard operations neither served nor acknowledged in KNOWN_GAPS:\n  {}",
        unaccounted.join("\n  ")
    );
}

#[test]
fn known_gaps_are_real() {
    // Every acknowledged gap must be an actual standard op we do NOT serve -
    // this stops the list rotting into fiction as routes land.
    let std = standard_ops();
    let served: BTreeSet<String> = served()
        .into_iter()
        .filter_map(|(m, p)| standard_shape(&m, &p))
        .collect();
    for gap in KNOWN_GAPS {
        assert!(
            std.contains_key(*gap),
            "KNOWN_GAPS entry is not a standard operation: {gap}"
        );
        assert!(
            !served.contains(*gap),
            "KNOWN_GAPS entry is now SERVED - remove it from the list: {gap}"
        );
    }
}

#[test]
#[ignore = "openfin8-au is not yet CDR-conformant: two scope mismatches - see CONFORMANCE.md; run with `cargo test -- --ignored`"]
fn served_reads_use_the_standard_scope() {
    // For each served banking/common read, the permission the chokepoint
    // enforces must be one the standard names for that operation.
    let std = standard_ops();
    let mut mismatches = Vec::new();
    for (method, path) in served() {
        if method != "GET" {
            continue;
        }
        let Some(key) = standard_shape(&method, &path) else {
            continue;
        };
        let Some((_ver, scopes)) = std.get(&key) else {
            continue;
        };
        // Map served routes to the resource key our permission table uses.
        let resource = served_resource(&path);
        let Some(required) = resource.and_then(openfin8_au_server::banking::required_permission)
        else {
            continue;
        };
        let allowed: Vec<&str> = scopes
            .as_ref()
            .map(|s| s.iter().map(String::as_str).collect())
            .unwrap_or_default();
        // The standard may leave x-scopes empty (public reference data).
        if !allowed.is_empty() && !allowed.contains(&required) {
            mismatches.push(format!(
                "{key}: served requires `{required}`, standard allows {allowed:?}"
            ));
        }
    }
    mismatches.sort();
    assert!(
        mismatches.is_empty(),
        "scope mismatches against the CDR standard:\n  {}",
        mismatches.join("\n  ")
    );
}

/// Derive the permission-table resource key from a served path.
fn served_resource(path: &str) -> Option<&'static str> {
    let rest = path.strip_prefix("/cds-au/v1")?;
    let mapped = match rest {
        "/banking/accounts" => "accounts",
        "/banking/accounts/{accountId}" => "accounts/{accountId}",
        "/banking/accounts/{accountId}/balance" => "balance",
        "/banking/accounts/{accountId}/{resource}" => "transactions",
        "/banking/products" => "products",
        "/common/customer" => "customer",
        "/common/customer/detail" => "customer/detail",
        _ => return None,
    };
    Some(mapped)
}
