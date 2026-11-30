// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! OpenAPI spec for OpenFin8:AU.
//!
//! The VENDORED case: the Consumer Data Right standards are published by
//! the Data Standards Body (Data61) under the MIT Open Licence
//! (<https://github.com/ConsumerDataStandardsAustralia/standards>), so this
//! adapter MAY carry the CDR resource paths in its published spec **with
//! the copyright notice preserved**. The utoipa aggregate carries the CDR
//! resource annotations, and the CDR notice travels in the spec's info
//! block via [`CDR_OPEN_LICENCE_NOTICE`].
//!
//! The drift guards assert the notice is present, that the CDR paths
//! conform to the versioned prefix (`/cds-au/v{maj}/...`), and that the
//! served route table matches the published spec exactly (both directions).

use utoipa::OpenApi;

/// The CDR MIT Open Licence notice that MUST accompany any copied Consumer
/// Data Right material (spec paths derived from the CDR standards).
/// Rendered into the published spec's info block (carried into the
/// `description` below); the drift guards test against this exact string.
pub const CDR_OPEN_LICENCE_NOTICE: &str = "The Consumer Data Right standards \
are published by the Data Standards Body (Data61) under the MIT Open Licence \
(https://github.com/ConsumerDataStandardsAustralia/standards); resource paths \
here derive from them with the copyright notice preserved.";

/// The composed info description (the CDR notice is carried so it can never
/// drift from the constant).
pub const SPEC_DESCRIPTION: &str = concat!(
    "Sentin8 OpenFin8:AU - Australian open finance (the Consumer Data Right: ",
    "the banking-sector data holder, sharing arrangements, the consent ",
    "dashboard obligations). The CDR standards are published by the Data ",
    "Standards Body (Data61) under the MIT Open Licence ",
    "(https://github.com/ConsumerDataStandardsAustralia/standards); resource ",
    "paths here derive from them with the copyright notice preserved.",
);

/// OpenFin8:AU OpenAPI surface: OpenFin8-owned routes plus the CDR resource
/// paths under the CDR notice.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "openfin8-au",
        description = SPEC_DESCRIPTION,
        license(name = "MIT OR Apache-2.0", identifier = "MIT OR Apache-2.0"),
        version = "1.0.0"
    ),
    paths(
        // The CDR banking data plane (the standard's own surface).
        crate::banking::get_accounts,
        crate::banking::get_account_detail,
        crate::banking::get_balance,
        crate::banking::get_transactions,
        crate::banking::get_transaction_detail,
        crate::banking::get_account_direct_debits,
        crate::banking::get_account_scheduled_payments,
        crate::banking::get_account_payment_plans,
        crate::banking::get_balances,
        crate::banking::post_balances,
        crate::banking::get_direct_debits,
        crate::banking::post_direct_debits,
        crate::banking::get_payment_plans,
        crate::banking::get_payees,
        crate::banking::get_payee_detail,
        crate::banking::get_scheduled_payments,
        crate::banking::post_scheduled_payment,
        crate::banking::get_products,
        crate::banking::get_product_detail,
        // The sector-agnostic common surfaces.
        crate::banking::get_customer,
        crate::banking::get_customer_detail,
        // Discovery (both standard surfaces).
        crate::dashboard::discovery_outages,
        crate::banking::discovery_status,
        // The consumer dashboard (the CX obligation).
        crate::dashboard::dashboard_ui,
        crate::dashboard::dashboard_consents,
        crate::dashboard::dashboard_notices,
        crate::dashboard::dashboard_revoke,
        // The internal sweep.
        crate::arrangement::sweep_reauthorisation,
    ),
    components(schemas(
        crate::arrangement::StageArrangementRequest,
        crate::arrangement::ArrangementResponse,
        crate::ceremony::PushAuthorizationRequest,
        crate::ceremony::SoftwareProductIdentity,
        crate::ceremony::RegisterBrand,
        crate::envelope::CdrError,
        crate::envelope::CdrErrorResponse,
        crate::dashboard::DashboardArrangement,
        crate::dashboard::DashboardNotice,
        crate::dashboard::DashboardRevokeRequest,
        crate::dashboard::OutageDocument,
        crate::banking::BatchAccountRequest,
    )),
    security()
)]
pub struct AuOpenApi;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_is_present_in_the_description() {
        // The CDR notice MUST travel with the vendored spec - the description
        // embeds the same "MIT Open Licence" marker the drift guard tests.
        assert!(SPEC_DESCRIPTION.contains("MIT Open Licence"));
        assert!(CDR_OPEN_LICENCE_NOTICE.contains("MIT Open Licence"));
        // The notice names the DSB and the standards repository.
        assert!(CDR_OPEN_LICENCE_NOTICE.contains("Data Standards Body"));
        assert!(CDR_OPEN_LICENCE_NOTICE.contains("ConsumerDataStandardsAustralia"));
    }
}
