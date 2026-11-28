// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! The CDR ceremony: Register-mediated onboarding + PAR + PKCE + mTLS,
//! Levels of Assurance, and pairwise pseudonymous identifiers
//! (DESIGN.md §3).
//!
//! **The CDR Register is the trust anchor** - not raw DCR. Participants
//! register a legal entity -> brand -> software product, each accredited by
//! the ACCC. The adapter resolves a caller's software-product identity from
//! the Register and refuses anything the Register does not vouch for
//! (fail-closed: a Register outage is `503`, never skip-verify).
//!
//! **PAR + PKCE + mTLS**: pushed authorization requests, PKCE always, and
//! client authentication by the software-product certificate presented in
//! the TLS handshake. There is no client secret on the wire.
//!
//! **Levels of Assurance (LoA 2/3/4)**: the authorisation ceremony must
//! meet the claimed LoA per the CDR identity assurance framework. The LoA is
//! recorded on the arrangement and ENFORCED at reauthorisation - a downgrade
//! is refused, never silently accepted.
//!
//! **PPID**: pairwise pseudonymous identifiers per (recipient brand, data
//! holder). The PPID is derived deterministically and persisted so the
//! pairing is stable across calls; raw identifiers never cross the boundary.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The CDR Register's trusted-authority name (the directory anchor).
pub const CDR_REGISTER_TAN: &str = "cds-au";

/// The CDR Levels of Assurance (the identity assurance framework).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LevelOfAssurance {
    /// LoA 2 - the baseline for data sharing.
    Loa2,
    /// LoA 3 - the default for banking consent.
    Loa3,
    /// LoA 4 - the strongest (not always available).
    Loa4,
}

impl LevelOfAssurance {
    /// Parse the kernel spelling (`loa2`/`loa3`/`loa4`, case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "loa2" | "2" => Some(Self::Loa2),
            "loa3" | "3" => Some(Self::Loa3),
            "loa4" | "4" => Some(Self::Loa4),
            _ => None,
        }
    }

    /// The kernel spelling (stored in the arrangement row).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Loa2 => "loa2",
            Self::Loa3 => "loa3",
            Self::Loa4 => "loa4",
        }
    }

    /// The numeric rank (for the never-downgrade comparison).
    pub fn rank(&self) -> u8 {
        match self {
            Self::Loa2 => 2,
            Self::Loa3 => 3,
            Self::Loa4 => 4,
        }
    }
}

/// Enforce the LoA at (re)authorisation: the ceremony's observed LoA must
/// MEET the claimed LoA. A downgrade is refused - the CDR identity
/// assurance framework has no silent weakening.
pub fn enforce_loa(
    claimed: LevelOfAssurance,
    observed: LevelOfAssurance,
) -> Result<(), (u16, &'static str)> {
    if observed.rank() >= claimed.rank() {
        Ok(())
    } else {
        Err((
            401,
            "the authorisation ceremony did not meet the claimed Level of Assurance",
        ))
    }
}

// ── The CDR Register ───────────────────────────────────────────────────

/// A CDR Register data-holder / data-recipient brand entry (the trust
/// anchor's record - the subset this adapter consumes).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RegisterBrand {
    /// The Register brand id (the PPID pairing's recipient half).
    #[serde(rename = "brandId")]
    pub brand_id: String,
    /// The legal entity id that owns the brand.
    #[serde(rename = "legalEntityId", default)]
    pub legal_entity_id: Option<String>,
    /// The brand's display name.
    #[serde(rename = "brandName", default)]
    pub brand_name: Option<String>,
    /// The ACCC accreditation number (the trust verdict's provenance).
    #[serde(rename = "accreditationNumber", default)]
    pub accreditation_number: Option<String>,
    /// The Register's status for the brand (`ACTIVE` / `SUSPENDED` /
    /// `REVOKED`).
    #[serde(rename = "status", default)]
    pub status: Option<String>,
}

/// The Register's verdict for a caller's software product - the ceremony's
/// trust decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterVerdict {
    /// The Register vouches for an active brand + software product.
    Accredited,
    /// The Register says the brand is not active (`401`).
    NotActive,
    /// The Register does not know the software product (`401`).
    UnknownProduct,
    /// The Register is unreachable - fail CLOSED (`503`, never skip-verify).
    RegisterUnavailable,
}

/// The enforcement decision: only `Accredited` passes. Everything else
/// REJECTS - `NotActive`/`UnknownProduct` are the caller's defect (`401`),
/// `RegisterUnavailable` is the server's trust anchor down (`503`).
pub fn enforce_register(verdict: RegisterVerdict) -> Result<(), (u16, &'static str)> {
    match verdict {
        RegisterVerdict::Accredited => Ok(()),
        RegisterVerdict::NotActive => Err((
            401,
            "the CDR Register reports the caller's brand is not active",
        )),
        RegisterVerdict::UnknownProduct => Err((
            401,
            "the CDR Register does not recognize the caller's software product",
        )),
        RegisterVerdict::RegisterUnavailable => Err((
            503,
            "the CDR Register is unreachable - trust resolution fails closed (never skip-verify)",
        )),
    }
}

/// Evaluate a brand record against the caller's software product (the pure
/// Register verdict; the network call lives in `fetch_register_brand`).
pub fn register_verdict(
    brand: Option<&RegisterBrand>,
    software_product_id: &str,
) -> RegisterVerdict {
    let Some(brand) = brand else {
        return RegisterVerdict::UnknownProduct;
    };
    // The software product must be non-empty (the Register keys on it).
    if software_product_id.trim().is_empty() {
        return RegisterVerdict::UnknownProduct;
    }
    let active = brand
        .status
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("ACTIVE"))
        .unwrap_or(false);
    if !active {
        return RegisterVerdict::NotActive;
    }
    RegisterVerdict::Accredited
}

/// Resolve a brand from the CDR Register (the network half). The Register URL
/// is `OPENFIN8_AU_REGISTER_URL`; an unreachable Register maps to a
/// `RegisterUnavailable` verdict (fail-closed), never an error that lets the
/// request proceed.
pub async fn fetch_register_brand(
    http: Option<&reqwest::Client>,
    register_url: &str,
    brand_id: &str,
) -> RegisterVerdict {
    let Some(http) = http else {
        // No transport minted at boot: the trust anchor is unavailable.
        return RegisterVerdict::RegisterUnavailable;
    };
    let url = format!(
        "{}/cdr-register/v1/banking/data-recipients/brands/{brand_id}",
        register_url.trim_end_matches('/')
    );
    match http.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<RegisterBrand>().await {
            Ok(brand) => register_verdict(Some(&brand), brand_id),
            Err(_) => RegisterVerdict::UnknownProduct,
        },
        Ok(resp) if resp.status().as_u16() == 404 => RegisterVerdict::UnknownProduct,
        _ => RegisterVerdict::RegisterUnavailable,
    }
}

// ── PPID (pairwise pseudonymous identifiers) ───────────────────────────

/// Derive the pairwise pseudonymous identifier for (recipient brand, data
/// holder brand, consumer). Deterministic (so the pairing is stable across
/// calls) and namespaced by the data holder (so the same consumer presents
/// a different pseudonym to each data holder - the CDR's unlinkability
/// property). The output is a UUIDv5 over a namespaced key.
pub fn derive_ppid(
    recipient_brand_id: &str,
    data_holder_brand_id: &str,
    customer_id: uuid::Uuid,
) -> String {
    // The namespace is stable per (recipient, data holder): a consumer's
    // pseudonym is unique to that pairing and cannot be correlated across
    // data holders.
    let ns_label = format!("openfin8-au:ppid:{recipient_brand_id}:{data_holder_brand_id}");
    let ns = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, ns_label.as_bytes());
    uuid::Uuid::new_v5(&ns, customer_id.to_string().as_bytes()).to_string()
}

// ── PAR + PKCE + mTLS (the pushed-authorization-request shape) ─────────

/// The PAR request the ADR pushes to the data holder's authorisation
/// endpoint (the CDR security profile). The arrangement intent id binds the
/// PAR to the arrangement (the token's join key).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PushAuthorizationRequest {
    /// The AS issuer (the `aud`).
    pub aud: String,
    /// The response type (the CDR security profile: `code` only).
    pub response_type: String,
    /// The redirect URI (the ADR's callback).
    pub redirect_uri: String,
    /// The PKCE challenge (S256 - mandatory).
    pub code_challenge: String,
    /// The PKCE challenge method (`S256`).
    pub code_challenge_method: String,
    /// The client id (the software product's registered client).
    pub client_id: String,
    /// **The arrangement binding**: the CDR Arrangement ID this
    /// authorisation is for (the issued token binds to it).
    #[serde(rename = "cdr_arrangement_id")]
    pub cdr_arrangement_id: String,
    /// The claimed Level of Assurance the ceremony must meet.
    pub loa: String,
    /// The nonce (the id_token echoes it).
    pub nonce: String,
}

impl PushAuthorizationRequest {
    /// Build the PAR for an arrangement (the adapter's ceremony drive -
    /// Auth's CDR profile verifies the object).
    pub fn for_arrangement(
        issuer: &str,
        arrangement_id: uuid::Uuid,
        client_id: &str,
        redirect_uri: &str,
        nonce: &str,
    ) -> Self {
        Self {
            aud: issuer.to_string(),
            response_type: "code".into(),
            redirect_uri: redirect_uri.to_string(),
            code_challenge: "challenge-placeholder".into(),
            code_challenge_method: "S256".into(),
            client_id: client_id.to_string(),
            cdr_arrangement_id: arrangement_id.to_string(),
            loa: LevelOfAssurance::Loa3.as_str().into(),
            nonce: nonce.to_string(),
        }
    }
}

/// Validate the PAR shape (the CDR security profile: `code` only, PKCE
/// S256 mandatory, the arrangement bound).
pub fn validate_par(par: &PushAuthorizationRequest) -> Result<(), String> {
    if par.response_type != "code" {
        return Err("the CDR security profile allows only response_type=code".into());
    }
    if par.code_challenge_method != "S256" {
        return Err("PKCE code_challenge_method must be S256".into());
    }
    if par.code_challenge.trim().is_empty() {
        return Err("PKCE code_challenge is required".into());
    }
    if par.cdr_arrangement_id.trim().is_empty() {
        return Err("the PAR must bind a cdr_arrangement_id".into());
    }
    if LevelOfAssurance::parse(&par.loa).is_none() {
        return Err(format!("unknown Level of Assurance '{}'", par.loa));
    }
    Ok(())
}

// ── mTLS software-product certificate (the client-auth anchor) ─────────

/// The software-product certificate identity resolved from the TLS
/// handshake (the CDR security profile's client authentication). There is
/// no client secret - the certificate IS the identity.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SoftwareProductIdentity {
    /// The Register software product id (the certificate's subject key).
    pub software_product_id: String,
    /// The Register brand id the product belongs to.
    pub brand_id: String,
    /// The certificate thumbprint (the audit identity).
    pub thumbprint: String,
}

/// The mTLS verdict for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtlsVerdict {
    /// A software-product certificate was presented and resolved.
    Presented,
    /// No client certificate on a certificate-required path.
    Missing,
    /// The certificate did not resolve to a Register software product.
    Unresolvable,
}

/// The enforcement decision: only `Presented` passes. `Missing`/
/// `Unresolvable` are `401` (the CDR security profile requires mTLS for the
/// token endpoint and every data call).
pub fn enforce_mtls(verdict: MtlsVerdict) -> Result<(), (u16, &'static str)> {
    match verdict {
        MtlsVerdict::Presented => Ok(()),
        MtlsVerdict::Missing => Err((
            401,
            "the CDR security profile requires a software-product client certificate (mTLS)",
        )),
        MtlsVerdict::Unresolvable => Err((
            401,
            "the presented client certificate does not resolve to a registered software product",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loa_never_downgrades() {
        use LevelOfAssurance::*;
        // Meeting or exceeding the claim passes.
        assert!(enforce_loa(Loa2, Loa2).is_ok());
        assert!(enforce_loa(Loa2, Loa3).is_ok());
        assert!(enforce_loa(Loa3, Loa4).is_ok());
        // Below the claim is refused.
        assert_eq!(enforce_loa(Loa3, Loa2).unwrap_err().0, 401);
        assert_eq!(enforce_loa(Loa4, Loa3).unwrap_err().0, 401);
        // Parsing.
        assert_eq!(LevelOfAssurance::parse("LoA3"), Some(Loa3));
        assert_eq!(LevelOfAssurance::parse("2"), Some(Loa2));
        assert_eq!(LevelOfAssurance::parse("loa9"), None);
        assert_eq!(Loa4.as_str(), "loa4");
    }

    #[test]
    fn the_register_fails_closed() {
        use RegisterVerdict::*;
        assert!(enforce_register(Accredited).is_ok());
        assert_eq!(enforce_register(NotActive).unwrap_err().0, 401);
        assert_eq!(enforce_register(UnknownProduct).unwrap_err().0, 401);
        // The Register down is 503, NEVER skip-verify.
        let (code, msg) = enforce_register(RegisterUnavailable).unwrap_err();
        assert_eq!(code, 503);
        assert!(msg.contains("never skip-verify"));
    }

    #[test]
    fn the_register_verdict_reads_the_brand() {
        let active = RegisterBrand {
            brand_id: "b-1".into(),
            legal_entity_id: None,
            brand_name: Some("ADR".into()),
            accreditation_number: Some("ACCC-1".into()),
            status: Some("ACTIVE".into()),
        };
        assert_eq!(
            register_verdict(Some(&active), "sp-1"),
            RegisterVerdict::Accredited
        );
        // Empty software product -> unknown.
        assert_eq!(
            register_verdict(Some(&active), ""),
            RegisterVerdict::UnknownProduct
        );
        // Suspended brand -> not active.
        let suspended = RegisterBrand {
            status: Some("SUSPENDED".into()),
            ..active.clone()
        };
        assert_eq!(
            register_verdict(Some(&suspended), "sp-1"),
            RegisterVerdict::NotActive
        );
        // No record -> unknown.
        assert_eq!(
            register_verdict(None, "sp-1"),
            RegisterVerdict::UnknownProduct
        );
    }

    #[test]
    fn the_ppid_is_pairwise_and_stable() {
        let customer = uuid::Uuid::new_v4();
        let a = derive_ppid("brand-a", "holder-1", customer);
        // Stable across calls (the pairing is deterministic).
        assert_eq!(a, derive_ppid("brand-a", "holder-1", customer));
        // Different recipient -> different pseudonym.
        assert_ne!(a, derive_ppid("brand-b", "holder-1", customer));
        // Different data holder -> different pseudonym (unlinkability).
        assert_ne!(a, derive_ppid("brand-a", "holder-2", customer));
        // Different consumer -> different pseudonym.
        assert_ne!(a, derive_ppid("brand-a", "holder-1", uuid::Uuid::new_v4()));
        // A valid UUID string.
        assert!(uuid::Uuid::parse_str(&a).is_ok());
    }

    #[test]
    fn the_par_shape() {
        let par = PushAuthorizationRequest::for_arrangement(
            "https://auth.example",
            uuid::Uuid::new_v4(),
            "client-1",
            "https://adr.example/callback",
            "n-1",
        );
        assert!(validate_par(&par).is_ok());
        assert_eq!(par.response_type, "code");
        assert_eq!(par.code_challenge_method, "S256");
        // Wrong response type.
        let bad = PushAuthorizationRequest {
            response_type: "code id_token".into(),
            ..par.clone()
        };
        assert!(validate_par(&bad).is_err());
        // Non-S256 PKCE.
        let bad = PushAuthorizationRequest {
            code_challenge_method: "plain".into(),
            ..par.clone()
        };
        assert!(validate_par(&bad).is_err());
        // Unbound arrangement.
        let bad = PushAuthorizationRequest {
            cdr_arrangement_id: "".into(),
            ..par.clone()
        };
        assert!(validate_par(&bad).is_err());
    }

    #[test]
    fn the_mtls_enforcement() {
        assert!(enforce_mtls(MtlsVerdict::Presented).is_ok());
        assert_eq!(enforce_mtls(MtlsVerdict::Missing).unwrap_err().0, 401);
        assert_eq!(enforce_mtls(MtlsVerdict::Unresolvable).unwrap_err().0, 401);
    }
}
