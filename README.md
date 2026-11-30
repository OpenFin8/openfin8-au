# OpenFin8:AU - README

> **Status: `designed` - NOT CDR-conformant.** This adapter is not yet a
> conformant Consumer Data Right data holder. See
> [`CONFORMANCE.md`](https://github.com/OpenFin8/openfin8-au/blob/main/CONFORMANCE.md)
> for the audited gap list and the acceptance gate
> (`cargo test --test cdr_conformance -- --ignored`).

**Australian open finance (the Consumer Data Right): the banking-sector
data-holder surface, sharing arrangements, the consent dashboard
obligations.**

OpenFin8:AU is the Australian adapter over the openfin8-core kernel:
the CDR data plane - sector-agnostic by legislation (banking first;
energy, telco, non-bank lending follow as profile data). The
ceremony is its own family: CDR Register-mediated onboarding
(legal entity -> brand -> software product, ACCC accredited),
PAR + PKCE + mTLS, Levels of Assurance, pairwise pseudonymous
identifiers. Consent is a **sharing arrangement** with the 90-day
reauthorisation rule - and the binding consumer-experience
obligations (the data-holder consent dashboard, mandated wording,
notifications) are part of the deliverable. Data-plane only: CDR
banking has no payment initiation in the current standards.

[`DESIGN.md`](https://github.com/OpenFin8/openfin8-au/blob/main/DESIGN.md)
covers the CDR wire, the arrangement model, the dashboard
obligations, and the Register integration.

## Served surface

| Family | Routes |
|---|---|
| Sharing arrangement | `POST /cds-au/v1/arrangements`, `GET /cds-au/v1/arrangements/{arrangementId}`, `POST /cdrArrangement` |
| Banking data plane | `GET /cds-au/v1/banking/accounts[/{accountId}[/balance\|/{resource}]]`, `GET /cds-au/v1/banking/products` |
| Common | `GET /cds-au/v1/common/customer[/detail]` |
| Discovery (public) | `GET /cds-au/v1/discovery/outages` |
| Consumer dashboard | `GET /v1/dashboard/ui`, `/arrangements`, `/notices`, `POST /v1/dashboard/revoke` |
| Internal | `POST /v1/internal/sweep/reauthorisation` (the 90-day sweep) |

Every data read passes the arrangement chokepoint (valid, `active`,
within the 90-day reauthorisation window, permission-covered) with the CDR
`{data, links, meta}` envelope and the `urn:au-cds:error:` error model.
Revocation - whether through `POST /cdrArrangement` or the dashboard -
stops serving on the very next call.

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
