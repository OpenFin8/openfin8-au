# OpenFin8:AU - README

**Website: [openfin8.dev](https://openfin8.dev/)** - the product pages per market and the generated API reference.

> **Status: `serving` - CDR-conformant surface.** The served paths, scopes
> and versioning are checked against the official Consumer Data Right
> specifications on every build (`tests/cdr_conformance.rs`, pinned fixture
> `tests/fixtures/cdr_ref.json`): no invented paths, no dropped standard
> path, no wrong scope. See
> [`CONFORMANCE.md`](https://github.com/OpenFin8/openfin8-au/blob/main/CONFORMANCE.md).

**Australian open finance (the Consumer Data Right): the banking-sector
data-holder surface, CDR consent arrangements, the consumer consent
dashboard obligations.**

OpenFin8:AU is the Australian adapter over the openfin8-core kernel:
the CDR data plane - sector-agnostic by legislation (banking first;
energy, telco, non-bank lending follow as profile data). The
ceremony is its own family: CDR Register-mediated onboarding
(legal entity -> brand -> software product, ACCC accredited),
PAR + PKCE + mTLS, Levels of Assurance, pairwise pseudonymous
identifiers. Consent is **not** a CDR API resource - the standards define
no consent endpoint; consent is established through the CDR authentication
flow and its 90-day reauthorisation rule, and the binding
consumer-experience obligations (the data-holder consent dashboard,
mandated wording, notifications) are part of the deliverable. The served
surface is therefore exactly the standard's banking/common/discovery
surface, plus the OpenFin8-owned dashboard under `/v1/*`. Data-plane only:
CDR banking has no payment initiation.

[`DESIGN.md`](https://github.com/OpenFin8/openfin8-au/blob/main/DESIGN.md)
covers the CDR wire, the arrangement model, the dashboard
obligations, and the Register integration.

## Served surface

| Family | Routes |
|---|---|
| Banking data plane | `GET /banking/accounts`, `/accounts/{accountId}`, `/accounts/{accountId}/balance`, `/accounts/{accountId}/transactions[/{transactionId}]`, `/accounts/{accountId}/direct-debits`, `/accounts/{accountId}/payments/{scheduled\|plans}` |
| Banking (bulk) | `GET\|POST /banking/accounts/balances`, `GET\|POST /banking/accounts/direct-debits`, `GET /banking/accounts/payments/plans` |
| Payees | `GET /banking/payees`, `/banking/payees/{payeeId}` (a TOP-LEVEL resource) |
| Scheduled payments | `GET\|POST /banking/payments/scheduled` |
| Products (public) | `GET /banking/products`, `/banking/products/{productId}` - no consent, no scope |
| Common | `GET /common/customer`, `/common/customer/detail` |
| Discovery (public) | `GET /discovery/outages`, `GET /discovery/status` |
| Consumer dashboard | `GET /v1/dashboard/ui`, `/v1/dashboard/consents`, `/v1/dashboard/notices`, `POST /v1/dashboard/revoke` |
| Internal | `POST /v1/internal/sweep/reauthorisation` (the 90-day sweep) |

All CDR routes are versioned under `OPENFIN8_AU_VERSION` (default `1.36.0`)
and carry the standard's `x-v` / `x-min-v` negotiation: the data holder
answers with the served version, and a requested range that excludes it
gets `406` - never a silent fallback. Every response carries `x-v` and
echoes `x-fapi-interaction-id`.

Every consent-scoped read passes the chokepoint (valid, `active`, within the
90-day reauthorisation window, permission-covered) with the CDR
`{data, links, meta}` envelope and the `urn:au-cds:error:` error model.
Revocation through the dashboard stops serving on the very next call.

**Modules**: `profile` (the AU `Profile` value), `arrangement` (the
sharing-arrangement model + state), `ceremony` (Register, LoA, PPID,
PAR/PKCE/mTLS), `envelope` (the CDR envelope + errors + the `x-v`/`x-min-v`
helpers - **not yet wired into the request path**, see `CONFORMANCE.md`),
`banking` (the data plane), `dashboard` (the CX obligations + discovery),
`router`, `registration`, `openapi`.

- [Architecture (DDD)](https://github.com/OpenFin8/openfin8-au/blob/main/DESIGN.md)
- [Business (BRD)](https://github.com/OpenFin8/openfin8-au/blob/main/BUSINESS.md)
- [CDR conformance audit](https://github.com/OpenFin8/openfin8-au/blob/main/CONFORMANCE.md)
- [Spec references](https://github.com/OpenFin8/openfin8-au/blob/main/specs/README.md)

---

**Architecture & Design:** openfin8:au and its underlying concepts were
designed by [Hamid Jahanzad](https://www.linkedin.com/in/hamidjahanzad/).
