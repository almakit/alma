# Alma Conformance Pack 2026-06

These fixtures exercise the behavioral half of the Alma wire contract. JSON Schema
validates artifact shape; these cases validate protocol behavior such as scopes,
audit, reconciliation weights, Lens boundaries, and portability failures.

## Case Format

Each file in `cases/` is one JSON object:

- `name`: stable case id.
- `category`: broad behavior area.
- `initial_events`: optional event log to replay before the operation.
- `grant`: optional active grant installed before the operation.
- `operation`: tagged operation payload.
- `expected`: status, output assertions, error code, or error substring.

The Rust reference runner lives in `crates/server/tests/conformance.rs`.

## Case Index

### Scope & audit (`scope_audit`)
- `reading_scope_audit` — an in-scope read is served and recorded once in the audit log.
- `reading_out_of_scope` — a read outside the grant's layer fails `SCOPE_EXCEEDED` and is not audited.
- `grant_revoke_denies_read` — a read fails closed with `GRANT_REVOKED` once the grant is revoked.

### Signals (`signal_weighting`)
- `observe_requires_observe` — `observe` without an `alma.observe` scope is `OBSERVE_FORBIDDEN`.
- `behavior_requires_behavior` — `record_behavior` without an `alma.behavior` scope is `BEHAVIOR_FORBIDDEN`.
- `behavior_outweighs_observe` — evidence-backed `record_behavior` moves confidence more than a weak `observe`.

### Consented write (`consented_write`)
- `record_facet_without_report_scope_is_forbidden` — `record_facet` without an `alma.report` scope is `REPORT_FORBIDDEN`.
- `propose_requires_propose` — `propose_facet` without an `alma.propose` scope is `PROPOSE_FORBIDDEN`.
- `propose_out_of_scope_is_rejected` — `propose_facet` to a dimension outside the grant's read scope is `SCOPE_EXCEEDED`.
- `propose_does_not_mutate` — a proposal stages a pending decision without writing a facet.
- `record_facet_requires_approval_token` — a `propose`-scoped agent write without a token is `APPROVAL_REQUIRED`.
- `record_facet_with_approval_persists` — the full propose → approve → redeem path persists a durable facet.
- `record_facet_rejects_forged_token` — an unknown token is `APPROVAL_INVALID`.
- `record_facet_rejects_value_mismatch` — a token redeemed for a different value is `APPROVAL_INVALID`.
- `record_facet_rejects_token_replay` — a consumed single-use token cannot be replayed (`APPROVAL_INVALID`).
- `record_facet_rejects_expired_token` — a token redeemed past its window is `APPROVAL_EXPIRED`.
- `proposal_denied_cannot_be_approved` — a denied proposal can never be approved into a token.

### Lenses (`lens_boundary`)
- `lens_native_hidden_from_reading` — lens-native `{lens_id}.*` keys never surface in a Reading.
- `lens_mapped_target_must_be_canonical` — a lens mapping to a non-canonical target is rejected.

### Portability (`portability`)
- `import_rejects_tampered_export` — a tampered export fails `EXPORT_VERIFICATION_FAILED`.

### Surface gating (cross-process smoke, not store-level)
Surface-level admin gating is not expressible in the store-level conformance runner;
it is covered by `crates/server/tests/smoke.rs` and `crates/server/src/server/tests.rs`:
- `agent_surface_cannot_issue_grants` — the agent surface omits `issue_grant`.
- `agent_surface_cannot_export_bundle` — the agent surface omits `alma_export_bundle`.
- `agent_surface_{cold_start,import_profile,apply_decay}_is_admin_gated` — the bulk/maintenance tools require the admin surface.

## Compatibility

Implementations claiming `WIRE_VERSION = "2026-06"` MUST pass these cases or
document a deliberate incompatibility.

Run with:

```bash
just conformance
```
