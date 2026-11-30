# OpenFin8:AU - Australian Open Finance

Australian open finance (the Consumer Data Right, CDR standards v1.36):
the banking-sector data-holder surface - consent-scoped data sharing under
the 90-day reauthorisation rule, with the consumer consent dashboard the CX
standards mandate.

## Summary

OpenFin8:AU is the Australian adapter over the openfin8-core kernel: it
serves the data-holder surface an accredited data recipient (ADR) consumes
under `/cds-au/v1/*`, and the consumer dashboard the CX standards require
under `/v1/dashboard/*`.

The ceremony is its own family. Onboarding is **CDR Register-mediated**:
participants register a legal entity, then brands, then software products,
each accredited by the ACCC - the Register is the trust anchor, not raw
dynamic client registration. Authorization runs PAR + PKCE + mTLS with the
software-product certificate, records the claimed Level of Assurance
(2/3/4), and pairs the parties through pairwise pseudonymous identifiers so
no raw identifier crosses the boundary.

Consent is **not** a CDR API resource - the standards define no consent
endpoint. Consent is established through the CDR authentication flow and
carries the **90-day reauthorisation rule**: the clock never extends
silently, and the chokepoint refuses a consent whose reauthorisation is
due, so the expiry sweep is a consistency pass rather than the only
enforcement.

The served surface is the standard's, verbatim: accounts, balances,
transactions, direct debits, payees, scheduled payments and products, plus
the common and discovery surfaces - including both discovery endpoints
(`/discovery/outages` and `/discovery/status`). Product reference data is
**public**: the standard leaves it openly available to the market, so it is
not consent-gated. Every CDR route carries the `x-v`/`x-min-v` version
negotiation the standard requires, and every response stamps `x-v` and
echoes `x-fapi-interaction-id`.

The CDR is sector-agnostic by legislation: banking is the first sector, and
energy, telco, and non-bank lending arrive as profile data rather than a
second architecture. One scope honesty note - CDR banking has **no payment
initiation** in the current standards (the NPP payment work is
consultation-stage), so this is a data-plane adapter plus the scheduled
payments the standard itself defines.

Conformance is machine-checked: `tests/cdr_conformance.rs` diffs the served
surface against a pinned extract of the official specifications on every
build - no invented path, no dropped standard path, no wrong scope.
