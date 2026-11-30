# CDR conformance fixture

`cdr_ref.json` is a pinned extract of the official Consumer Data Right
specifications, used by `tests/cdr_conformance.rs` to check this adapter
against the **standard** rather than against its own published spec.

- **Source**: <https://github.com/ConsumerDataStandardsAustralia/standards>
- **Branch**: `master` (the upstream default; **not** `main`)
- **Licence**: MIT Open Licence (Data Standards Body / Data61)

The extract carries, per operation, only the two fields that matter for
conformance: `x-version` (the endpoint version) and `x-scopes` (the CDR
scopes the operation requires).

## Regenerating

Fetch `swagger-gen/api/cds_banking.json`, `cds_common.json`, and
`cds_admin.json` from the upstream repo, then emit
`{ "<spec>": { "info_version": ..., "operations": { "METHOD /path": {
"x-version": ..., "x-scopes": [...] } } } }` for each `paths` entry whose
method is a real verb. Keep the `_commit` field updated to the upstream
commit you extracted from, so a review sees exactly which standards
revision moved.

A refresh is a single reviewable file diff - and the guard fails loudly if
the served surface and the fixture disagree in either direction.
