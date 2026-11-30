// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The CDR envelope codec + the CDR error model (DESIGN.md §2).
//!
//! **The envelope** (`{data, links, meta}`): every response wraps the
//! handler's document in the CDR envelope with an absolute `links.self`
//! plus the pagination links (`links.first`/`last`/`prev`/`next`) and
//! `meta.totalPages`/`meta.totalRecords`. Requests unwrap `data` before
//! the handler sees them.
//!
//! **Versioning** (the CDR versioning contract): the `x-v` request header
//! selects the endpoint version, `x-min-v` states the minimum the client
//! accepts; a requested version that is not served answers `406` with the
//! CDR error model (never a silent fallback).
//!
//! **The error model**: `{errors: [{code, title, detail, meta}]}` with the
//! CDR error-code URNs (`urn:au-cds:error:cds-all:Field/Missing` etc.).
//! Unknown resource id → `404` (`Resource/NotFound`) in the CDR model -
//! unlike the OBL rule the CDR standards define a typed not-found.
//!
//! **Conditional-field semantics**: conditional fields are EXCLUDED (never
//! null/empty-string) and `0..*` arrays are present-but-empty.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// ── The versioning headers (the CDR versioning contract) ───────────────

/// The `x-v` request header: the endpoint version the client requests.
pub const X_V: HeaderName = HeaderName::from_static("x-v");

/// The `x-min-v` request header: the minimum version the client accepts.
pub const X_MIN_V: HeaderName = HeaderName::from_static("x-min-v");

/// The `x-fapi-interaction-id` header (echoed back on every response).
pub const X_FAPI_INTERACTION_ID: HeaderName = HeaderName::from_static("x-fapi-interaction-id");

/// The `x-cds-client-headers` request header (the ADR's client metadata).
pub const X_CDS_CLIENT_HEADERS: HeaderName = HeaderName::from_static("x-cds-client-headers");

/// The `Retry-After` header (the rate-limit contract).
pub const RETRY_AFTER: HeaderName = HeaderName::from_static("retry-after");

/// The served major version segment for the route prefix: the CDR path
/// shape is `/cds-au/v{maj}/...` (major only - unlike the OBL maj.min).
pub fn cdr_prefix(version: &str) -> String {
    let maj = version.split('.').next().unwrap_or("1");
    format!("/cds-au/v{maj}")
}

/// Read the requested endpoint version (`x-v`), if present.
pub fn requested_version(headers: &HeaderMap) -> Option<String> {
    headers
        .get(&X_V)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Read the client's minimum accepted version (`x-min-v`), if present.
pub fn minimum_version(headers: &HeaderMap) -> Option<String> {
    headers
        .get(&X_MIN_V)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// The response `x-v` header: the endpoint payload version this data
/// holder responded with (CDR `components.headers.XV`, mandatory on every
/// response).
pub const XV_RESPONSE: HeaderName = HeaderName::from_static("x-v");

/// Parse a dotted version into its numeric major segment.
fn major_of(v: &str) -> Option<u32> {
    v.split('.').next().and_then(|m| m.parse::<u32>().ok())
}

/// The version negotiation verdict, and the version the response will
/// advertise.
///
/// The CDR rule (`HeaderXV`/`HeaderXMinV`): the data holder responds with
/// the highest version it supports that sits inside `[x-min-v, x-v]`, and
/// MUST answer `406` when nothing in the requested range is supported.
/// `x-min-v >= x-v` is treated as if `x-min-v` were absent.
///
/// This deployment serves exactly one endpoint version, so the verdict is
/// simply whether that version is inside the requested range - but the
/// RANGE arithmetic is implemented properly, because collapsing it to a
/// major compare is what a client with a stale pin trips over.
pub fn negotiate_version(
    headers: &HeaderMap,
    served_version: &str,
) -> Result<String, (u16, &'static str)> {
    let served = match major_of(served_version) {
        Some(maj) => maj,
        None => 0,
    };
    let requested = match requested_version(headers) {
        Some(v) => match major_of(&v) {
            Some(maj) => Some(maj),
            None => return Err((400, "x-v is not a valid version string")),
        },
        // `x-v` is required by the standard, but a well-formed client may
        // still send only `x-min-v`; honour the floor rather than ignoring
        // it (this is the case a short-circuit gets wrong).
        None => None,
    };
    let minimum = match minimum_version(headers) {
        None => None,
        Some(v) => match major_of(&v) {
            Some(maj) => Some(maj),
            None => return Err((400, "x-min-v is not a valid version string")),
        },
    };
    // `x-min-v >= x-v` is treated as absent.
    let minimum = match (minimum, requested) {
        (Some(min), Some(req)) if min >= req => None,
        (min, _) => min,
    };
    // The upper bound is `x-v` when present; with no `x-v` there is no
    // ceiling, so any version at or above the floor is acceptable.
    let lowest = minimum.unwrap_or(requested.unwrap_or(served));
    if served < lowest || requested.map(|req| served > req).unwrap_or(false) {
        return Err((
            406,
            "no endpoint version in the requested range is served by this data holder",
        ));
    }
    Ok(served_version.to_string())
}

/// The legacy alias for [`negotiate_version`] - kept because the conformance
/// tests and the DESIGN.md wording reference it by name.
pub fn check_version(headers: &HeaderMap, served_version: &str) -> Result<(), (u16, &'static str)> {
    negotiate_version(headers, served_version).map(|_| ())
}

/// The CDR response headers every endpoint must emit: the negotiated `x-v`
/// and the echoed/populated `x-fapi-interaction-id`. Returns a `HeaderMap`
/// the handler attaches to its response.
pub fn response_headers(req: &HeaderMap, served_version: &str) -> HeaderMap {
    let mut resp = HeaderMap::new();
    if let Ok(hv) = HeaderValue::from_str(served_version) {
        resp.insert(XV_RESPONSE.clone(), hv);
    }
    inject_interaction_id(req, &mut resp);
    resp
}

/// Echo the `x-fapi-interaction-id` back onto the response (the CDR
/// envelope contract: the client's correlation id is preserved).
pub fn inject_interaction_id(req: &HeaderMap, resp: &mut HeaderMap) {
    let value = req
        .get(&X_FAPI_INTERACTION_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Ok(hv) = HeaderValue::from_str(&value) {
        resp.insert(X_FAPI_INTERACTION_ID.clone(), hv);
    }
}

// ── The envelope ───────────────────────────────────────────────────────

/// The CDR response envelope: `{data, links, meta}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CdrEnvelope<T> {
    /// The resource document.
    pub data: T,
    /// The links member (absolute URLs; `self` mandatory).
    pub links: CdrLinks,
    /// The pagination meta.
    pub meta: CdrMeta,
}

/// The CDR `links` member (absolute URLs; `self` mandatory; `first`/
/// `last`/`prev`/`next` present only when the page has a neighbour).
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct CdrLinks {
    /// The absolute URL of this response.
    pub self_url: String,
    /// The first page (absent when pagination is not in play).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    /// The last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// The previous page (absent on the first page).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    /// The next page (absent on the last page).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// The CDR `meta` member (the pagination meta; present-but-empty for
/// single documents - the `meta` object is always rendered per the
/// standards).
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct CdrMeta {
    /// The total number of pages (present when paginated).
    #[serde(rename = "totalPages", skip_serializing_if = "Option::is_none")]
    pub total_pages: Option<i64>,
    /// The total number of records (present when paginated).
    #[serde(rename = "totalRecords", skip_serializing_if = "Option::is_none")]
    pub total_records: Option<i64>,
}

/// The CDR request body's unwrapped form: the handler sees `data` only.
#[derive(Debug, Clone, Deserialize)]
pub struct CdrRequestBody {
    #[serde(default)]
    pub data: serde_json::Value,
}

/// Unwrap a CDR request body: accepts BOTH the enveloped form
/// (`{data: {...}}`) and the bare document - the handler always receives
/// the `data` document.
pub fn unwrap_request(body: &serde_json::Value) -> serde_json::Value {
    if let Some(data) = body.get("data") {
        return data.clone();
    }
    body.clone()
}

/// The page context for pagination links: `(current, total)`.
pub type PageContext = Option<(i64, i64)>;

/// Wrap a handler document into the CDR envelope (the codec's response
/// half): `links.self` absolute, pagination links conditional.
pub fn wrap_response(
    data: serde_json::Value,
    self_url: &str,
    total_records: Option<i64>,
    page: PageContext,
) -> serde_json::Value {
    let mut links = serde_json::Map::new();
    links.insert("self".into(), serde_json::json!(self_url));
    let mut meta = serde_json::Map::new();
    match page {
        Some((current, total)) => {
            // The CDR conditional-link rule: absent neighbours are
            // EXCLUDED from links (never null-rendered).
            links.insert(
                "first".into(),
                serde_json::json!(format!("{self_url}?page=1")),
            );
            links.insert(
                "last".into(),
                serde_json::json!(format!("{self_url}?page={total}")),
            );
            if current > 1 {
                links.insert(
                    "prev".into(),
                    serde_json::json!(format!("{self_url}?page={}", current - 1)),
                );
            }
            if current < total {
                links.insert(
                    "next".into(),
                    serde_json::json!(format!("{self_url}?page={}", current + 1)),
                );
            }
            meta.insert("totalPages".into(), serde_json::json!(total));
            if let Some(records) = total_records {
                meta.insert("totalRecords".into(), serde_json::json!(records));
            }
        }
        None => {
            if let Some(records) = total_records {
                meta.insert("totalRecords".into(), serde_json::json!(records));
            }
        }
    }
    serde_json::json!({
        "data": data,
        "links": serde_json::Value::Object(links),
        "meta": serde_json::Value::Object(meta),
    })
}

/// The CDR conditional-field exclusion rule: a `null` field is EXCLUDED
/// from the serialized document; an empty ARRAY stays present-but-empty.
/// Applied recursively over the whole document.
pub fn exclude_conditionals(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if v.is_null() {
                    continue;
                }
                out.insert(k.clone(), exclude_conditionals(v));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(exclude_conditionals).collect())
        }
        other => other.clone(),
    }
}

/// The CDR pagination query parameters (`page`, `page-size`).
#[derive(Debug, Clone, Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    pub page: Option<i64>,
    #[serde(rename = "page-size", default)]
    pub page_size: Option<i64>,
}

impl PageQuery {
    /// The `(page, page-size)` pair clamped to the CDR bounds (page >= 1;
    /// page-size 1..=1000, default 25).
    pub fn resolved(&self) -> (i64, i64) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(25).clamp(1, 1000);
        (page, size)
    }

    /// The SQL `LIMIT`/`OFFSET` pair for the resolved page.
    pub fn limit_offset(&self) -> (i64, i64) {
        let (page, size) = self.resolved();
        (size, (page - 1) * size)
    }
}

// ── The error model ────────────────────────────────────────────────────

/// One CDR error (`errors[*]`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CdrError {
    /// The error code URN (`urn:au-cds:error:...`).
    pub code: String,
    /// The short human title.
    pub title: String,
    /// The detailed human explanation.
    pub detail: String,
    /// Additional error meta (present-but-empty by default).
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// The CDR error response shape - the adapter's error renderer.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CdrErrorResponse {
    /// The errors array (at least one item).
    pub errors: Vec<CdrError>,
}

// The CDR error-code vocabulary (the `urn:au-cds:error:` URN namespace;
// the subset this adapter emits).
pub const CDR_ERR_FIELD_MISSING: &str = "urn:au-cds:error:cds-all:Field/Missing";
pub const CDR_ERR_FIELD_INVALID: &str = "urn:au-cds:error:cds-all:Field/Invalid";
pub const CDR_ERR_FIELD_INVALID_DATETIME: &str = "urn:au-cds:error:cds-all:Field/InvalidDateTime";
pub const CDR_ERR_RESOURCE_NOT_FOUND: &str = "urn:au-cds:error:cds-all:Resource/NotFound";
pub const CDR_ERR_RESOURCE_NOT_IMPLEMENTED: &str =
    "urn:au-cds:error:cds-all:Resource/NotImplemented";
pub const CDR_ERR_UNSUPPORTED_VERSION: &str = "urn:au-cds:error:cds-all:Header/UnsupportedVersion";
pub const CDR_ERR_INVALID_ARRANGEMENT: &str =
    "urn:au-cds:error:cds-all:Authorisation/InvalidArrangement";
pub const CDR_ERR_ADR_INVALID: &str = "urn:au-cds:error:cds-all:Authorisation/AdrStatusNotActive";
pub const CDR_ERR_LOA_INSUFFICIENT: &str =
    "urn:au-cds:error:cds-all:Authorisation/UnsupportedGrantType";
pub const CDR_ERR_RATE_LIMITED: &str = "urn:au-cds:error:cds-all:Request/TooManyRequests";
pub const CDR_ERR_MTLS_REQUIRED: &str =
    "urn:au-cds:error:cds-all:Authorisation/MissingClientCertificate";
pub const CDR_ERR_FORBIDDEN: &str = "urn:au-cds:error:cds-all:Authorisation/Unauthorized";

impl CdrErrorResponse {
    /// Build the error response from a single error.
    pub fn single(code: &str, title: &str, detail: impl Into<String>) -> Self {
        Self {
            errors: vec![CdrError {
                code: code.into(),
                title: title.into(),
                detail: detail.into(),
                meta: serde_json::json!({}),
            }],
        }
    }

    /// Build the CDR 404 for an unknown arrangement / resource id (the CDR
    /// standards define a typed not-found - unlike the OBL 400 rule).
    pub fn not_found(id: &str) -> Self {
        Self::single(
            CDR_ERR_RESOURCE_NOT_FOUND,
            "Resource Not Found",
            format!("unknown resource id {id}"),
        )
    }

    /// Build the 404-for-defined-but-unimplemented error.
    pub fn not_implemented(resource: &str) -> Self {
        Self::single(
            CDR_ERR_RESOURCE_NOT_IMPLEMENTED,
            "Resource Not Implemented",
            format!("the {resource} resource is defined but not implemented by this deployment"),
        )
    }

    /// Build the arrangement-invalid error (the chokepoint's verdict).
    pub fn invalid_arrangement(msg: impl Into<String>) -> Self {
        Self::single(
            CDR_ERR_INVALID_ARRANGEMENT,
            "Invalid Consent Arrangement",
            msg,
        )
    }

    /// Build the unsupported-version error (`406`).
    pub fn unsupported_version(msg: impl Into<String>) -> Self {
        Self::single(CDR_ERR_UNSUPPORTED_VERSION, "Unsupported Version", msg)
    }

    /// Build the insufficient-LoA error (the identity assurance framework).
    pub fn insufficient_loa(msg: impl Into<String>) -> Self {
        Self::single(
            CDR_ERR_LOA_INSUFFICIENT,
            "Insufficient Level of Assurance",
            msg,
        )
    }

    /// Build a generic field error.
    pub fn field(code: &str, title: &str, detail: impl Into<String>) -> Self {
        Self::single(code, title, detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdrs(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    #[test]
    fn the_cdr_prefix_is_major_only() {
        assert_eq!(cdr_prefix("1.36.0"), "/cds-au/v1");
        assert_eq!(cdr_prefix("2.0"), "/cds-au/v2");
    }

    #[test]
    fn the_version_negotiation() {
        // No headers -> the served version is advertised.
        assert_eq!(
            negotiate_version(&HeaderMap::new(), "1.36.0").unwrap(),
            "1.36.0"
        );
        // Matching major requested -> served.
        assert!(check_version(&hdrs(&[("x-v", "1")]), "1.36.0").is_ok());
        // Older major requested -> not served (no downgrade).
        assert_eq!(
            check_version(&hdrs(&[("x-v", "0")]), "1.36.0")
                .unwrap_err()
                .0,
            406
        );
        // Newer major requested -> 406.
        assert_eq!(
            check_version(&hdrs(&[("x-v", "3")]), "1.36.0")
                .unwrap_err()
                .0,
            406
        );
        // The RANGE rule, not a major compare: x-min-v=2 with x-v=3 asks for
        // the 2..=3 window; our 1 is outside it -> 406.
        assert_eq!(
            check_version(&hdrs(&[("x-v", "3"), ("x-min-v", "2")]), "1.36.0")
                .unwrap_err()
                .0,
            406
        );
        // x-min-v=1 with x-v=3 contains our version -> served.
        assert!(check_version(&hdrs(&[("x-v", "3"), ("x-min-v", "1")]), "1.36.0").is_ok());
        // x-min-v >= x-v is treated as absent: x-v=1 with x-min-v=2 -> served.
        assert!(check_version(&hdrs(&[("x-v", "1"), ("x-min-v", "2")]), "1.36.0").is_ok());
        // A minimum above the served major with no x-v -> 406.
        assert_eq!(
            check_version(&hdrs(&[("x-min-v", "2")]), "1.36.0")
                .unwrap_err()
                .0,
            406
        );
        assert!(check_version(&hdrs(&[("x-min-v", "1")]), "1.36.0").is_ok());
    }

    #[test]
    fn the_envelope_wraps_with_absolute_self_link() {
        let data = serde_json::json!({"arrangementId": "a-1"});
        let env = wrap_response(
            data.clone(),
            "https://bank.example/cds-au/v1/banking/accounts",
            None,
            None,
        );
        assert_eq!(env["data"], data);
        assert_eq!(
            env["links"]["self"],
            "https://bank.example/cds-au/v1/banking/accounts"
        );
        // Single documents carry a present-but-empty meta.
        assert_eq!(env["meta"], serde_json::json!({}));
        // No pagination context -> no neighbour links (the conditional rule).
        assert!(env["links"].get("next").is_none());
        assert!(env["links"].get("prev").is_none());
    }

    #[test]
    fn the_pagination_links_are_conditional() {
        // Page 1 of 3.
        let env = wrap_response(
            serde_json::json!([1]),
            "https://bank.example/accounts",
            Some(30),
            Some((1, 3)),
        );
        assert_eq!(
            env["links"]["first"],
            "https://bank.example/accounts?page=1"
        );
        assert_eq!(env["links"]["last"], "https://bank.example/accounts?page=3");
        assert_eq!(env["links"]["next"], "https://bank.example/accounts?page=2");
        assert!(env["links"].get("prev").is_none());
        assert_eq!(env["meta"]["totalPages"], 3);
        assert_eq!(env["meta"]["totalRecords"], 30);
        // Page 3 of 3.
        let env = wrap_response(
            serde_json::json!([3]),
            "https://bank.example/accounts",
            None,
            Some((3, 3)),
        );
        assert_eq!(env["links"]["prev"], "https://bank.example/accounts?page=2");
        assert!(env["links"].get("next").is_none());
    }

    #[test]
    fn the_request_unwrap_strips_the_envelope() {
        let enveloped = serde_json::json!({
            "data": {"permissions": ["bank:accounts.basic:read"]}
        });
        assert_eq!(
            unwrap_request(&enveloped),
            serde_json::json!({"permissions": ["bank:accounts.basic:read"]})
        );
        let bare = serde_json::json!({"permissions": ["bank:accounts.basic:read"]});
        assert_eq!(unwrap_request(&bare), bare);
    }

    #[test]
    fn the_conditional_exclusion_rule() {
        let doc = serde_json::json!({
            "always": "present",
            "conditional": null,
            "empty_array": [],
            "nested": {"also_null": null, "kept": 1},
            "zero": 0,
        });
        let out = exclude_conditionals(&doc);
        assert!(out.get("conditional").is_none());
        assert_eq!(out["empty_array"], serde_json::json!([]));
        assert!(out["nested"].get("also_null").is_none());
        assert_eq!(out["nested"]["kept"], 1);
        assert_eq!(out["zero"], 0);
    }

    #[test]
    fn the_page_query_bounds() {
        let q = PageQuery {
            page: Some(0),
            page_size: Some(5000),
        };
        // Clamped: page >= 1, page-size <= 1000.
        assert_eq!(q.resolved(), (1, 1000));
        assert_eq!(q.limit_offset(), (1000, 0));
        let q = PageQuery {
            page: Some(3),
            page_size: Some(50),
        };
        assert_eq!(q.limit_offset(), (50, 100));
        // Defaults.
        let q = PageQuery {
            page: None,
            page_size: None,
        };
        assert_eq!(q.resolved(), (1, 25));
    }

    #[test]
    fn the_cdr_error_rules() {
        let e = CdrErrorResponse::not_found("a-1");
        assert_eq!(e.errors[0].code, CDR_ERR_RESOURCE_NOT_FOUND);
        assert!(e.errors[0].detail.contains("a-1"));
        let e = CdrErrorResponse::not_implemented("payees");
        assert_eq!(e.errors[0].code, CDR_ERR_RESOURCE_NOT_IMPLEMENTED);
        let e = CdrErrorResponse::invalid_arrangement("the arrangement was revoked");
        assert_eq!(e.errors[0].code, CDR_ERR_INVALID_ARRANGEMENT);
        let e = CdrErrorResponse::unsupported_version("x-v is newer");
        assert_eq!(e.errors[0].code, CDR_ERR_UNSUPPORTED_VERSION);
        let e = CdrErrorResponse::insufficient_loa("LoA 2 required");
        assert_eq!(e.errors[0].code, CDR_ERR_LOA_INSUFFICIENT);
    }

    #[test]
    fn the_interaction_id_is_echoed() {
        let req = hdrs(&[("x-fapi-interaction-id", "corr-123")]);
        let mut resp = HeaderMap::new();
        inject_interaction_id(&req, &mut resp);
        assert_eq!(
            resp.get(&X_FAPI_INTERACTION_ID).unwrap().to_str().unwrap(),
            "corr-123"
        );
        // Absent -> a fresh id is minted.
        let mut resp = HeaderMap::new();
        inject_interaction_id(&HeaderMap::new(), &mut resp);
        assert!(resp.get(&X_FAPI_INTERACTION_ID).is_some());
    }
}
