# OpenFin8:AU - CDR Conformance Record

**Status: CONFORMANT surface.** The served paths, scopes and versioning are
checked against the official Consumer Data Right specifications on every
`cargo test` run. This document records what the audit found and what was
done about it, so the reasoning survives the fix.

- **Source**: <https://github.com/ConsumerDataStandardsAustralia/standards>
- **Branch**: `master` (the upstream default - **not** `main`)
- **Commit**: `45f31a807cf6770456eb26aa2c68003d634ea53c`
- **Standards version**: `1.36.0`
- **Fixture**: [`tests/fixtures/cdr_ref.json`](../tests/fixtures/cdr_ref.json)
- **Guard**: [`tests/cdr_conformance.rs`](../tests/cdr_conformance.rs)

Four assertions run in the default suite - no invented paths, every
standard path served or acknowledged, no fiction in the acknowledgements,
and served scopes matching the standard's `x-scopes`. None is `#[ignore]`d
and `KNOWN_GAPS` is empty.

## 1. Invented paths - removed

The audit found four paths that exist in no CDR specification
(`grep -o "arrangement[A-Za-z]*"` over every upstream spec returned **zero
hits**):

| Was served | Why it was wrong | Now |
|---|---|---|
| `POST /cds-au/v1/arrangements` | consent is not a CDR API resource | removed |
| `GET /cds-au/v1/arrangements/{id}` | as above | removed |
| `POST /cdrArrangement` | root-level; in no CDR spec | removed |
| `GET /cds-au/v1/banking/accounts/{accountId}/{resource}` | wildcard; no data holder may serve a catch-all | replaced by concrete routes |
| `GET /banking/accounts/{accountId}/payees` | payees is a **top-level** resource | moved to `GET /banking/payees` |

Consent is established through the CDR authentication flow and the 90-day
reauthorisation rule, not through a REST resource. The consumer dashboard
(the CX obligation) remains, correctly, an **OpenFin8-owned** `/v1/*`
surface - it is our product, not the standard's wire.

## 2. Versioning - implemented

The standard makes `x-v` required and says the data holder responds with the
highest supported version inside `[x-min-v, x-v]`, answering `406` when
nothing in the range is served (`x-min-v >= x-v` treated as absent).

Previously `envelope::check_version` existed and was unit-tested but was
**never called**, and the `x-v` response header was never emitted. Now:

- `envelope::negotiate_version` implements the **range** rule (the earlier
  revision collapsed it to a major compare, which is what a stale client pin
  trips over).
- A router layer (`router::cdr_version_layer`) runs the negotiation on every
  CDR-prefixed request and answers `406` with the CDR error model.
- Every CDR response carries `x-v` and echoes `x-fapi-interaction-id`
  (`envelope::response_headers`).
- The OpenFin8-owned `/v1/*` surfaces are exempt - they are ours.

## 3. Scopes - corrected

| Route | Was | Standard `x-scopes` |
|---|---|---|
| `GET /banking/accounts/{accountId}` | `bank:accounts.basic:read` | `bank:accounts.detail:read` |
| `GET /banking/accounts/{accountId}/balance` | `bank:balances:read` *(invented)* | `bank:accounts.basic:read` |

`bank:accounts.detail:read` is now used; `bank:balances:read` is gone. The
whole map is pinned in `banking::required_permission` and asserted against
the fixture.

## 4. Missing surface - implemented

Served banking operations went from roughly half the standard to all of it:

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

## 5. Public reference data - un-gated

`GET /banking/products` has **no** `security` in the standard and is
described as "products that are currently openly offered to the market".
It was consent-gated; it now passes through `banking::product_read` with no
chokepoint and no scope.

## 6. Deliberately out of scope

The CDR `/admin/*` operations (`GET /admin/metrics`,
`POST /admin/register/metadata`) belong to the **Register** - the
data-recipient and software-product directory - not to a data holder's API.
A data holder must not serve them, so the guard excludes them by rule
rather than listing them as gaps.

## Verification

```
cargo test                          # 39 tests, 0 ignored, 0 failed
cargo test --test cdr_conformance   # the four standard assertions
```

The pinned fixture carries the upstream commit and licence, so refreshing it
is one reviewable diff; a regression in either direction fails the build.
