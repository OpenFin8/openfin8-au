# OpenFin8:AU - CDR Conformance Audit

**Status: NOT CONFORMANT.** This adapter is a scaffold, not a
conformant CDR data holder. The status is `designed` in the group
inventory and the site until the gaps below are closed.

Audited against the pinned official specifications:

- **Source**: <https://github.com/ConsumerDataStandardsAustralia/standards>
- **Branch**: `master` (the upstream default - **not** `main`)
- **Commit**: `45f31a807cf6770456eb26aa2c68003d634ea53c`
- **Standards version**: `1.36.0`
- **Fixture**: [`tests/fixtures/cdr_ref.json`](../tests/fixtures/cdr_ref.json)
- **Guard**: [`tests/cdr_conformance.rs`](../tests/cdr_conformance.rs)

The guard diffs the served surface against the standard in both
directions, so neither an invented path nor a forgotten standard path
can hide. It is expected to FAIL until the work below is done - that is
its purpose.

## 1. Invented paths (must be removed or re-based)

None of these exist in any CDR specification (banking, common, admin,
register, DCR). `grep -o "arrangement[A-Za-z]*"` over all upstream specs
returns **zero hits**.

| Served | Problem |
|---|---|
| `POST /cds-au/v1/arrangements` | no CDR consent-resource endpoint; consent is not modelled as an "arrangement" |
| `GET /cds-au/v1/arrangements/{arrangementId}` | as above |
| `POST /cdrArrangement` | root-level, outside the versioned base; invented |
| `GET /cds-au/v1/banking/accounts/{accountId}/{resource}` | wildcard sub-resource; no CDR data holder may serve a catch-all |

`GET /banking/accounts/{accountId}/payees` also has no standard
equivalent - payees is a **top-level** resource (`/banking/payees`),
never account-scoped.

## 2. Versioning is unimplemented

The standard makes `x-v` **required** and says the data holder "**MUST**
respond with a `406 Not Acceptable`" when no requested version is
supported, responding with the highest supported version in
`[x-min-v, x-v]` (`x-min-v >= x-v` treated as absent).

- `envelope::check_version` / `requested_version` / `minimum_version`
  exist and are unit-tested but **are never called**. There is no
  version middleware.
- The `x-v` **response** header (`components.headers.XV`) is never
  emitted. Only `x-fapi-interaction-id` is set - and
  `envelope::inject_interaction_id` is itself unreachable dead code.
- The model collapses to a major-version compare, which is not the
  standard's rule.

## 3. Scope mismatches

| Route | Served scope | Standard `x-scopes` |
|---|---|---|
| `GET /banking/accounts/{accountId}` | `bank:accounts.basic:read` | `bank:accounts.detail:read` |
| `GET /banking/accounts/{accountId}/balance` | `bank:balances:read` *(not a CDR scope)* | `bank:accounts.basic:read` |

`bank:balances:read` and `bank:direct-debits:read` do not exist in the
CDR vocabulary; `bank:accounts.detail:read` is missing entirely.

## 4. Missing standard surface

Served banking operations are roughly half the standard's. Absent:

- `GET /banking/accounts/{accountId}/transactions/{transactionId}`
- `GET /banking/accounts/{accountId}/payments/scheduled`
- `GET /banking/accounts/{accountId}/payments/plans`
- `GET /banking/payees`, `GET /banking/payees/{payeeId}`
- `GET /banking/products/{productId}`
- `GET|POST /banking/payments/scheduled`
- `GET|POST /banking/accounts/balances`
- `GET|POST /banking/accounts/direct-debits`
- `GET /banking/accounts/payments/plans`
- `GET /discovery/status`
- `GET /admin/metrics`, `POST /admin/register/metadata`

## 5. Public reference data made private

`GET /banking/products` has **no** `security` in the standard and is
described as "products that are currently openly offered to the
market". This adapter requires `arrangementId` plus
`bank:accounts.basic:read`, making public product data
consent-gated.

## 6. Auth model

- `components.securitySchemes` is empty; every operation declares
  `security()`.
- Authorisation is a query parameter (`arrangementId`) rather than the
  standard's bearer/MTLS-bound consent model.

## What is correct

The CDR error URN shape (`urn:au-cds:error:cds-all:...`), the
`{data, links, meta}` envelope, `page`/`page-size` paging with
`meta.totalPages`/`meta.totalRecords`, conditional-field exclusion, the
`/cds-au/v{maj}` prefix shape, the MIT licence notice, and the
banking/common scope **names** the standard actually defines.

## Closing the gaps

1. Replace the arrangement model with the CDR consent/authorisation
   model; drop `/arrangements` and `/cdrArrangement`.
2. Wire `x-v`/`x-min-v` middleware and emit the `x-v` response header;
   implement the highest-supported-in-range rule.
3. Fix the two scope mismatches; add `bank:accounts.detail:read`.
4. Implement the missing surface; replace the wildcard with concrete
   routes.
5. Make `/banking/products` unauthenticated.
6. Empty `KNOWN_GAPS` in the guard and delete the corresponding
   acknowledgements.

Once `cargo test --test cdr_conformance` is green **with an empty
`KNOWN_GAPS`**, the adapter may be re-evaluated for `serving` status.
