# openfin8-au - Detailed Design Document

> The **Consumer Data Right** (CDR) - the Australian
> Government's sector-agnostic data-sharing regime (banking is the
> first sector; energy, telco, and non-bank lending follow), CDR
> standards v1.36.0 line. Depends on: `openfin8-core`.
> Read `openfin8-uk/DESIGN.md` for the sibling design; this
> document defines the AU deltas.

## 1. Scope & Context

**What this service is.** The Australian open-finance adapter
(`service_type: openfin8:au`, binary `openfin8-au`): the **data
holder** surface for the CDR banking sector - the endpoints an
accredited data recipient consumes - plus the recipient-side
connection surfaces, over the CDR standards.

**The wire family: CDR** - its own ceremony family. Three defining
properties:

1. **The CDR Register** mediates onboarding: participants register
   legal entities → brands → software products, each with
   accreditation by the ACCC; the Register is the trust anchor (not
   raw DCR).
2. **Sharing arrangements** - a CDR consent is an *arrangement* with
   an id (`CDR Arrangement ID`): collection/disclosure permissions
   with duration, revocation rights, and the **90-day
   reauthorisation rule**.
3. **Binding consumer-experience obligations** - the CX standards
   are normative, and the data holder MUST host a **consumer
   consent dashboard** (view/revoke), 90-day notifications, and
   mandated wording. Several obligations are consumer-facing UI, not
   API shape.

**A key scope fact**: CDR banking has **no payment initiation** -
the current standards are data-plane only (NPP payment work is
consultation-stage). The AU adapter is the first data-plane-only
adapter.

## 2. The CDR Wire

| Family | Resources | Notes |
|---|---|---|
| **Banking (data plane)** | accounts, balances, transactions, direct debits, payees, scheduled payments, products, common/customer endpoints, `GET /cds-au/v{maj}/banking/...` | The data-holder surface an ADR consumes; parceled per the CDR data clusters |
| **Common** | the discovery endpoints (`/discovery/outages`, `/discovery/status`), the customer + customer-detail | Both discovery surfaces are public and unauthenticated per the standard |
| **Energy / telco** | the sector extensions | Sector-agnostic by legislation - the adapter's sector dimension is profile data (banking first) |
| **Consent/arrangement** | sharing-arrangement lifecycle, 90-day reauthorisation, revocation | Core's consents + `intent_payload` carry the arrangement + permission sets; the revocation endpoint maps to the kernel's revocation surface |
| **Admin/consumer dashboard** | the data-holder dashboard obligations | The SDUI admin pattern + a consumer-facing dashboard surface (ebank-style) |

**Envelope**: CDR JSON with `_links`, the CDR error model
(`{errors: [{code, title, detail}]}`), the `x-v`/`x-min-v` versioning
headers, the rate-limit headers, and the `x-fapi-interaction-id` echo.
Negotiation is enforced by `router::cdr_version_layer` on every CDR
request: the data holder answers with the highest supported version inside
`[x-min-v, x-v]` (the range rule, not a major compare), returns `406` when
the range excludes it, and stamps `x-v` plus the echoed
`x-fapi-interaction-id` on every response. See CONFORMANCE.md section 2.

## 3. Ceremony: CDR Register + Levels of Assurance

1. **Onboarding via the CDR Register** - the adapter's provider-side
   registration reads participant/brand/software-product data from
   the Register (the directory-mediated model); the recipient plane
   holds per-provider client registrations.
2. **PAR + PKCE + mTLS** - the authorization ceremony per the CDR
   security profile; client authentication by the software-product
   certificate.
3. **Levels of Assurance (LoA 2/3/4)** - the auth ceremony must
   meet the claimed LoA per the CDR identity assurance framework;
   the consent records the LoA.
4. **PPID** - pairwise pseudonymous identifiers per
   (recipient-brand, data-holder) - no raw identifiers cross the
   boundary; the kernel's customer subject maps through the PPID.

**Consent lifecycle mapping** (core ↔ CDR):
`awaiting_authorization` → `active` (the sharing arrangement) →
`revoked` (revocation - the consumer dashboard action lands here) /
`expired` (the 90-day reauthorisation window elapsing maps to a
reauthorisation-required state). The CX obligations (notifications,
dashboard wording) are notification-worker + SDUI content per the
CX standards.

## 4. Money Movement

**None in v1** - CDR banking is data-plane only. The design leaves
the payments dimension to the NPP work (consultation-stage); when
the standards land payment initiation, it arrives as a follow-on
family over bank8:Payments (the same one-executor model).

## 5. Registration & Configuration

- `service-registration.json`: service type `openfin8:au` with the
  software-product cert/key secret references as `extra_env`; Shield
  gates `openfin8:au:*`.
- `catalog.json`: the `openfin8:au` -> `openfin8-au` binary mapping with
  `OPENFIN8_AU_DATABASE_URL`.
- Env: `OPENFIN8_AU_PORT`, `OPENFIN8_AU_DATABASE_URL` (database
  `openfin8`, schema `openfin8_au`), `OPENFIN8_AU_VERSION` (the CDR
  standards version line, default `1.36.0`), `OPENFIN8_AU_REGISTER_URL`
  (the CDR Register, default `https://api.cdr.gov.au`),
  `OPENFIN8_AU_DATA_HOLDER_BRAND_ID` (the PPID pairing's data-holder
  half), and the software-product cert/key references
  (`OPENFIN8_AU_SOFTWARE_PRODUCT_CERT_REF` / `_KEY_REF`). Per-env
  overrides via `sys.services.config`.
- Workloads minted best-effort at boot: `openfin8-au-ledger` (the banking
  reads) and `openfin8-au-register` (the CDR Register client). A missing
  transport degrades loudly at the handler gate (`503`), never silently.
- The 90-day sweep is declared as the `au-reauthorisation-expiry` cron
  schedule targeting `POST /v1/internal/sweep/reauthorisation`; it moves
  `active` -> `expired` arrangements whose `reauth_due_at` has elapsed and
  writes the `expired` CX notice.

## 6. Spec Publication

**Vendored**: the CDR standards are published under the **MIT Open
Licence** (Data61/DSB). This adapter MAY carry the CDR resource
paths with the copyright notice preserved. `src/openapi.rs` carries the
notice as `CDR_OPEN_LICENCE_NOTICE` and composes the spec's info
description from it. Two drift guards enforce the policy:

- `tests/openapi_publication.rs` - the notice is present, every path is a
  CDR path (`/cds-au/v{maj}/{sector|common}/...`) or an OpenFin8-owned
  `/v1/*` path; no `/fdx/` or
  `/open-banking/` leak; the operation floor; the spec version matches the
  crate.
- `tests/openapi_drift.rs` - the served `route_table()` and the published
  spec agree in BOTH directions.

## 7. Invariants

- Every kernel invariant holds.
- **AU additions**: the arrangement revocation is honored on the
  next call AND surfaced to the consumer dashboard; the 90-day
  reauthorisation never extends silently (expiry drives the state);
  the LoA claim is recorded on the consent and enforced at
  reauthorisation; PPID linkage never leaks raw identifiers.
- **Revocation is one record, two doors**: `POST /v1/dashboard/revoke`
  (the consumer path) and the internal ADR path both call
  `arrangement::revoke_arrangement` and land on the same terminal row -
  there is no second revocation bookkeeping to drift.
- **The chokepoint re-checks the clock**: `require_active_arrangement`
  refuses a still-`active` row whose `reauth_due_at` has elapsed, so the
  sweep is a consistency pass, not the only enforcement.

## 7.1 Module map (the implementation)

| Module | Responsibility |
|---|---|
| `profile.rs` | the AU `Profile` value (the kernel ships no `australia()` constructor) |
| `arrangement.rs` | the sharing-arrangement model, state machine, chokepoint, revocation, the 90-day sweep, the `AppState` |
| `ceremony.rs` | the CDR Register verdict (fail-closed), Levels of Assurance (never downgrade), PPID derivation, PAR/PKCE validation, mTLS verdict |
| `envelope.rs` | the `{data, links, meta}` envelope, the `urn:au-cds:error:` model, the `x-v`/`x-min-v` range negotiation (`negotiate_version`) + the response headers, `x-fapi-interaction-id` echo, pagination |
| `banking.rs` | the banking + common data plane behind the chokepoint (Ledger proxy) |
| `dashboard.rs` | the CX-mandated consent dashboard (SDUI), the 90-day notices, discovery outages |
| `router.rs` | the `route_table()` single source + `mount_table()` + state build |
| `registration.rs` | the self-registration data (role, scopes, policies, migrations, schedule, M2M grants) |
| `openapi.rs` | the vendored published spec |

## 8. Open Questions (resolved in v1)

- **The consumer dashboard obligation - RESOLVED**: delivered as SDUI
  pages served to the bank's app (`GET /v1/dashboard/ui`), the
  hosted-consent-screen pattern's consumer-facing variant. The
  view/revoke data surface is `/v1/dashboard/consents` and
  `/v1/dashboard/revoke`; the mandated CX wording lives in
  `src/dashboard.rs` as constants so it cannot drift from the page.
- **Non-bank-lending (integrated) + energy sectors - RESOLVED**: the
  sector is profile data on ONE adapter (`arrangements.sector`, the
  `SECTORS` vocabulary) - energy/telco land without a new binary.
- **The Register in dev/e2e - RESOLVED**: a fixture Register
  (`OPENFIN8_AU_REGISTER_URL` pointed at it) stands in until sandbox
  access exists; the ceremony's Register resolution fails closed
  (`503`) when the Register is unreachable.
- **NPP payment initiation (consultation-stage)**: still tracked, not
  designed - revisit when the standards publish. CDR banking stays
  data-plane only in v1.

---

**Architecture & Design:** openfin8:au and its underlying concepts
were designed by [Hamid Jahanzad](https://www.linkedin.com/in/hamidjahanzad/).