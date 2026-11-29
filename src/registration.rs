// SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
// SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
// SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
// SPDX-License-Identifier: Apache-2.0

//! Service self-registration data for OpenFin8:AU.
//! Output via `--print-registration` flag. See
//! `sentin8/design/sentin8-service-self-registration-design.md`.
//!
//! The shape follows the `openfin8-uk`/`openfin8-eu` registrations (the
//! per-jurisdiction identity): PG role `openfin8_au_service` on the
//! `openfin8` vertical database, the AU scope vocabulary `openfin8:au:*`,
//! the scope-mirror policy set seeded by `vertical enroll`, and the 90-day
//! reauthorisation expiry schedule (the CDR rule).

use sentin8::registration::{
    AdminScope, AdminUi, AdminUiPage, AuditFinding, ErrorCode, M2mGrant, PgRole, PolicySetDecl,
    Registration, RelationDecl, ScheduleDecl, ServiceActionEntry, SqlMigration,
};

const PG_ROLES: &[PgRole] = &[PgRole {
    scope: "openfin8:au:read,openfin8:au:write",
    role: "openfin8_au_service",
    bypass_rls: false,
    // Grants live in the openfin8 vertical database only (database-per-
    // vertical, schema-per-service).
    database: "openfin8",
    // The CDR adapter owns all its reads - no cross-schema grants.
    cross_schema_grants: &[],
}];

/// M2M scope grants: the service's own workloads + the proxy lanes + the
/// platform standard set.
const M2M_GRANTS: &[M2mGrant] = &[
    // The service's own client (bus produce/consume + stat + flow).
    M2mGrant {
        workload: "openfin8:au",
        scopes: &[
            "sentin8:bus:produce",
            "sentin8:bus:consume",
            "sentin8:stat:measure",
            "sentin8:flow:write",
        ],
    },
    M2mGrant {
        workload: "openfin8-au",
        scopes: &[
            "sentin8:bus:produce",
            "sentin8:bus:consume",
            "sentin8:stat:measure",
            "sentin8:flow:write",
        ],
    },
    // The shell audit-journal pusher workload.
    M2mGrant {
        workload: "openfin8-au-audit",
        scopes: &["sentin8:sys:audit:write"],
    },
    // Shield hot-reload + stat emitter.
    M2mGrant {
        workload: "openfin8:au-policy",
        scopes: &["sentin8:bus:consume", "sentin8:stat:measure"],
    },
    // Tenant-snapshot API (the env-init consumer fetches tenant identity).
    M2mGrant {
        workload: "openfin8-au-sys",
        scopes: &["sentin8:sys:tenants:read"],
    },
    M2mGrant {
        workload: "openfin8-au-tls",
        scopes: &["sentin8:sys:instances:read"],
    },
    // The au→ledger proxy workload (the CDR banking reads).
    M2mGrant {
        workload: "openfin8-au-ledger",
        scopes: &["bank8:ledger:accounts:read", "bank8:ledger:postings:read"],
    },
    // The au→CDR Register proxy workload (the trust anchor's client).
    M2mGrant {
        workload: "openfin8-au-register",
        scopes: &["sentin8:sys:instances:read"],
    },
];

const ADMIN_SCOPES: &[AdminScope] = &[
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:arrangements:write",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:arrangements:read",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:recipient:read",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:recipient:write",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:provider:read",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:provider:write",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:policy:read",
    },
    AdminScope::Typed {
        role: "openfin8:au:admin",
        scope: "openfin8:au:policy:write",
    },
];

const ERROR_CODES: &[ErrorCode] = &[
    ErrorCode {
        enum_name: "AuCdrArrangementInvalid",
        error_code: "au_cdr_arrangement_invalid",
        status_code: 403,
    },
    ErrorCode {
        enum_name: "AuCdrArrangementNotFound",
        error_code: "au_cdr_arrangement_not_found",
        status_code: 404,
    },
    ErrorCode {
        enum_name: "AuCdrArrangementRevoked",
        error_code: "au_cdr_arrangement_revoked",
        status_code: 403,
    },
    ErrorCode {
        enum_name: "AuCdrReauthorisationRequired",
        error_code: "au_cdr_reauthorisation_required",
        status_code: 403,
    },
    ErrorCode {
        enum_name: "AuCdrRegisterUnavailable",
        error_code: "au_cdr_register_unavailable",
        status_code: 503,
    },
    ErrorCode {
        enum_name: "AuCdrLoaInsufficient",
        error_code: "au_cdr_loa_insufficient",
        status_code: 401,
    },
    ErrorCode {
        enum_name: "AuCdrUnsupportedVersion",
        error_code: "au_cdr_unsupported_version",
        status_code: 406,
    },
];

const ADMIN_UI_PAGES: &[AdminUiPage] = &[
    AdminUiPage {
        route: "overview",
        label: "Overview",
        ui_endpoint: "/v1/admin/ui/overview",
        data_endpoint: "/v1/admin/overview",
        icon: "0xe1b1",
    },
    AdminUiPage {
        route: "arrangements",
        label: "Arrangements",
        ui_endpoint: "/v1/admin/ui/arrangements",
        data_endpoint: "/v1/admin/arrangements",
        icon: "0xe69a",
    },
    AdminUiPage {
        route: "recipients",
        label: "Recipients",
        ui_endpoint: "/v1/admin/ui/recipients",
        data_endpoint: "/v1/admin/recipients",
        icon: "0xe2c8",
    },
    AdminUiPage {
        route: "settings",
        label: "Settings",
        ui_endpoint: "/v1/admin/ui/settings",
        data_endpoint: "/v1/admin/settings",
        icon: "0xe57f",
    },
];

/// The scope-mirror policy set: action-granular scope permits over the LIVE
/// effective scope set (the CA/UK/EU shape).
const SCOPE_MIRROR_POLICIES: &str = concat!(
    "permit(principal, action == Action::\"openfin8:au:arrangements:read\", resource) when { principal.scopes.contains(\"openfin8:au:arrangements:read\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:read\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:read\", resource) when { principal.scopes.contains(\"sentin8:sys:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:read\", resource) when { principal.scopes.contains(\"sentin8:sys:env:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:write\", resource) when { principal.scopes.contains(\"openfin8:au:arrangements:write\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:write\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:write\", resource) when { principal.scopes.contains(\"sentin8:sys:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:arrangements:write\", resource) when { principal.scopes.contains(\"sentin8:sys:env:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:read\", resource) when { principal.scopes.contains(\"openfin8:au:dashboard:read\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:read\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:read\", resource) when { principal.scopes.contains(\"sentin8:sys:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:write\", resource) when { principal.scopes.contains(\"openfin8:au:dashboard:write\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:write\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:dashboard:write\", resource) when { principal.scopes.contains(\"sentin8:sys:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:recipient:read\", resource) when { principal.scopes.contains(\"openfin8:au:recipient:read\") };\n",
    "permit(principal, action == Action::\"openfin8:au:recipient:read\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:recipient:write\", resource) when { principal.scopes.contains(\"openfin8:au:recipient:write\") };\n",
    "permit(principal, action == Action::\"openfin8:au:recipient:write\", resource) when { principal.scopes.contains(\"openfin8:au:admin\") };\n",
    "permit(principal, action == Action::\"openfin8:au:provider:read\", resource) when { principal.scopes.contains(\"openfin8:au:provider:read\") };\n",
    "permit(principal, action == Action::\"openfin8:au:provider:write\", resource) when { principal.scopes.contains(\"openfin8:au:provider:write\") };\n",
    "permit(principal, action == Action::\"openfin8:au:policy:read\", resource) when { principal.scopes.contains(\"openfin8:au:policy:read\") };\n",
    "permit(principal, action == Action::\"openfin8:au:policy:write\", resource) when { principal.scopes.contains(\"openfin8:au:policy:write\") };\n",
);

const POLICIES: &[PolicySetDecl] = &[PolicySetDecl {
    policy_set_name: "scope-mirror",
    description: "Action-granular scope permits for openfin8:au over the LIVE effective scope set (design §3.1d). Step 5 is the only gate.",
    policies: SCOPE_MIRROR_POLICIES,
    schema: None,
    mode: "enforced",
    default_enabled: true,
}];

const RELATIONS: &[RelationDecl] = &[];

const SQL_1_INIT: &str = include_str!("../sql/init.sql");

/// The 90-day reauthorisation expiry sweep (the CDR rule: sharing stops when
/// the window elapses without reauthorisation). The cron proxy-calls the
/// adapter's internal expiry endpoint on fire.
const SCHEDULES: &[ScheduleDecl] = &[ScheduleDecl {
    schedule_type: "au-reauthorisation-expiry",
    cron_expression: "0 3 * * *",
    timezone: "UTC",
    target_config: "{\"internalPath\": \"/v1/internal/sweep/reauthorisation\"}",
    max_retries: 3,
}];

const AUDIT_FINDINGS: &[AuditFinding] = &[AuditFinding {
    finding: "Integration credentials stored without a secret reference",
    recommendation: "The software-product certificate/key (OPENFIN8_AU_SOFTWARE_PRODUCT_CERT_REF / _KEY_REF) and any third-party credential must be stored as a sentin8-secrets:// reference. The sentin8-secrets crate resolves the reference to the actual value at runtime.",
}];

/// The cross-service action the ADR drives to start a consent journey
/// (recipient-side).
const SERVICE_ACTIONS: &[ServiceActionEntry] = &[ServiceActionEntry {
    action: "au_arrangement_start",
    service_type: "openfin8:au",
    platform_domain_key: "openfin8:au",
    method: "POST",
    endpoint: "/v1/recipient/arrangements/start",
    scope: "openfin8:au:recipient:write",
}];

fn consent_providers_json() -> Vec<serde_json::Value> {
    vec![serde_json::json!({
        "feature": "openfin8-au",
        "data_type": "accounts",
        "service_type": "openfin8:au",
        "platform_domain_key": "openfin8:au",
        "endpoint": "/v1/auth/consent/accounts",
        "scope": "openfin8:au:arrangements:read",
        "response_key": "accounts"
    })]
}

fn consent_flows_json() -> Vec<serde_json::Value> {
    vec![serde_json::json!({
        "id": "au_cdr_arrangement_authorization",
        "trigger_patterns": ["openfin8:au:recipient:*"],
        "service_type": "openfin8:au",
        "ui_endpoint": "/v1/dashboard/ui",
        "approve_endpoint": "/v1/auth/consent/approve",
        "deny_endpoint": "/v1/auth/consent/deny"
    })]
}

/// Print the registration JSON to stdout.
pub fn print(section: Option<String>) -> anyhow::Result<()> {
    let consent_providers: &'static [serde_json::Value] =
        Box::leak(consent_providers_json().into_boxed_slice());
    let consent_flows: &'static [serde_json::Value] =
        Box::leak(consent_flows_json().into_boxed_slice());
    // The utoipa dump lives OUTSIDE this file (OPENAPI_DUMP static in
    // lib.rs): test harnesses embedding this file via #[path] carry neither
    // the static nor the openapi module and never print a spec.
    #[cfg(not(test))]
    let dump: fn() -> serde_json::Value = crate::openapi_dump;
    #[cfg(test)]
    let dump: fn() -> serde_json::Value = || serde_json::Value::Null;

    let reg = Registration {
        service_type: "openfin8:au",
        subdomain: "openfin8-au",
        health_path: "/v1/health",
        exposure: "internal",
        admin_scopes: ADMIN_SCOPES,
        error_codes: ERROR_CODES,
        consent_providers,
        consent_flows,
        policies: POLICIES,
        relations: RELATIONS,
        event_triggers: &[],
        schedules: SCHEDULES,
        admin_ui: Some(AdminUi {
            label: "OpenAU",
            icon: "0xe69a",
            service_flag: "openfin8-au",
            pages: ADMIN_UI_PAGES,
        }),
        sql_migrations: vec![SqlMigration {
            version: 1,
            name: "init",
            sql: SQL_1_INIT,
        }],
        audit_findings: Some(AUDIT_FINDINGS),
        service_actions: Some(SERVICE_ACTIONS),
        m2m_grants: Some(M2M_GRANTS),
        pg_roles: PG_ROLES,
        openapi_url: "/openapi.json",
        openapi: dump,
    };
    sentin8::registration::print_registration(section, &reg, dump)
}
