//! MCP server exposing the self model over stdio across two trust surfaces.
//!
//! The **agent surface** is the default (least privilege) and is all an untrusted
//! agent ever sees: scoped reads and transparency -- `alma_get_reading` (scoped read
//! returning a Reading, recorded in the audit log), `list_dimensions` (grant-filtered
//! dimension discovery ranked by an intent query), `explain` (per-source provenance),
//! `list_catalog`, `read_lens`, `list_lenses`, `audit`, `list_grants`; weak/strong
//! signals -- `observe` and `record_behavior` (both scope-checked); the consented
//! durable-write path -- `alma_propose_facet` (stages a non-mutating proposal) then
//! `alma_record_facet` (persists only when handed a one-time, dimension/value-bound
//! human approval token); onboarding reads -- `interview`, `profile_template`,
//! `pending_hypotheses` (scope-filtered); and out-of-band access requests
//! (`request_access`, `list_requests`).
//!
//! The **admin surface** (opt-in only via `--admin`) adds the privileged human
//! decisions, which are removed from the agent router entirely and re-check the surface
//! in-process: grant management (`issue_grant`, `revoke_grant`, `approve_request`,
//! `deny_request`), `confirm`, bulk/maintenance bootstrap (`cold_start`,
//! `import_profile`, `apply_decay`), lens management (`entitle_lens`,
//! `revoke_entitlement`, `add_lens`, `remove_lens`), and portability
//! (`alma_export_bundle`) that hands the person a signed, verifiable copy of their self.
//!
//! On boot it opens the local store (blank unless `ALMA_SEED` is set), rebuilds
//! the projection (self-healing), applies due decay, and ensures a default local
//! grant exists.
//!
//! Deleting the local Alma is intentionally **not** an MCP tool on either
//! surface: irreversible erasure stays a trusted-human action, reachable only via
//! `alma delete` (CLI) or the Companion delete flow. See
//! `alma_support::reset` for the shared teardown.

use std::sync::{Arc, Mutex, MutexGuard};

use alma_core::grants::{self, DEFAULT_GRANT_ID};
use alma_core::model::{Direction, Event, Facet, Status};
use alma_core::{
    propose_save, validate_known_dimension, AccessError, SelfKey, Store, SuggestionPriority,
};
use alma_spec::{
    all_dimensions, all_layers, dimension_read_scope, is_canonical_layer, is_known_dimension,
    is_known_scope, layer_of, rank_dimensions, read_scope, suggest_dimensions, DimensionSpec,
    ValueKind, DEFAULT_GRANT_LAYERS,
};
use alma_support::db_path::db_path;
use alma_support::{boot, keystore};
use anyhow::anyhow;
use chrono::{DateTime, Duration, Utc};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::transport::stdio;
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use serde_json::{json, Value};

use crate::view;

const DEFAULT_AUDIT_LIMIT: usize = 20;

/// Maximum length of a free-text evidence summary (observe/record_behavior).
const MAX_SUMMARY_LEN: usize = 2_000;
/// Maximum length of a candidate-text snippet passed to a save proposal.
const MAX_CANDIDATE_LEN: usize = 8_000;
/// Maximum length of an inline Markdown profile document.
const MAX_DOCUMENT_LEN: usize = 100_000;
/// Maximum serialized byte length of a single facet value.
const MAX_VALUE_BYTES: usize = 8_192;

/// Tools restricted to the human/admin surface. In agent mode these routes are
/// removed from the router, so an untrusted agent can neither see nor call them.
const ADMIN_TOOLS: &[&str] = &[
    "issue_grant",
    "revoke_grant",
    "approve_request",
    "deny_request",
    "confirm",
    "entitle_lens",
    "revoke_entitlement",
    "add_lens",
    "remove_lens",
    "alma_export_bundle",
    "cold_start",
    "import_profile",
    "apply_decay",
];

/// Which trust surface the server exposes.
///
/// `Agent` is the least-privilege default for untrusted AI agents: privileged
/// human decisions are hidden, and durable writes require a human approval
/// token. `Admin` is the trusted human surface (CLI/Companion or an explicit
/// `--admin` launch) where the person acts directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerMode {
    /// Untrusted agent surface (default): reduced tools, consent-enforced writes.
    Agent,
    /// Trusted human surface: full tools, direct writes.
    Admin,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct AlmaGetReadingArgs {
    /// The user's question, in their own words. Ranks the most relevant
    /// dimensions into `focus`. Prefer setting this and leaving `dimensions`
    /// empty; the Reading then surfaces the right facets without guessing keys.
    #[serde(default)]
    question: Option<String>,
    /// Optional canonical keys or layers to include, e.g. `["person.display_name"]`,
    /// `["person"]`, or `["prefs.tone"]`. Omit unless you already know the exact
    /// `layer.key` (from `list_dimensions` or a prior tool); do not invent keys.
    #[serde(default)]
    dimensions: Option<Vec<String>>,
    /// Grant authorizing the read (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ObserveArgs {
    /// Dimension to observe, e.g. "craft.style".
    dimension: String,
    /// "supports" or "contradicts" (defaults to supports).
    #[serde(default)]
    direction: Option<String>,
    /// Human-readable evidence summary referencing real behavior.
    summary: String,
    /// Optional value the observation proposes for the dimension.
    #[serde(default)]
    value: Option<Value>,
    /// Grant authorizing the observation (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RecordBehaviorArgs {
    /// Dimension the behavior speaks to, e.g. "`core.decision_style`".
    dimension: String,
    /// "supports" or "contradicts" (defaults to supports).
    #[serde(default)]
    direction: Option<String>,
    /// Human-readable summary of the observed behavior.
    summary: String,
    /// Reference to the concrete evidence backing it (event id, commit, URL).
    evidence_ref: String,
    /// Optional value the behavior proposes for the dimension.
    #[serde(default)]
    value: Option<Value>,
    /// Grant authorizing the record (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct IssueGrantArgs {
    /// Scopes, e.g. `["alma.prefs.read", "alma.observe"]`.
    scopes: Vec<String>,
    /// Purpose the grant is bound to.
    purpose: String,
    /// Optional lifetime in days.
    #[serde(default)]
    ttl_days: Option<i64>,
    /// Include hypothesis facets in views (defaults to false).
    #[serde(default)]
    include_hypotheses: Option<bool>,
    /// Dimensions or layers to exclude from reads.
    #[serde(default)]
    exclude_dimensions: Option<Vec<String>>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RevokeGrantArgs {
    /// Grant id to revoke.
    grant_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct AuditArgs {
    /// Maximum number of recent reads to return.
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ColdStartArgs {
    /// Candidate claims as a JSON array or `{ "claims": [...] }` object. Each
    /// item is `{ "dimension", "value", "source"? }`.
    claims: Value,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ConfirmArgs {
    /// Dimension being answered, e.g. "prefs.tone".
    dimension: String,
    /// Whether the subject confirms the hypothesis (defaults to true).
    #[serde(default)]
    accept: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct AlmaRecordFacetArgs {
    /// Canonical dimension, e.g. "craft.testing".
    dimension: String,
    /// Value the person asserts (string or JSON value).
    value: Value,
    /// One-time human approval token from an approved proposal. Required on the
    /// agent surface; obtained after the person approves an `alma_propose_facet`
    /// candidate out of band (CLI `alma approve-proposal` or Companion).
    #[serde(default)]
    approval_token: Option<String>,
    /// Grant authorizing the write (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct AlmaProposeFacetArgs {
    /// Free-text snippet or paraphrase of what the person said or did.
    candidate_text: String,
    /// Optional canonical dimension if the agent already mapped it.
    #[serde(default)]
    dimension: Option<String>,
    /// Optional normalized value to save if the person confirms.
    #[serde(default)]
    value: Option<Value>,
    /// Why the agent thinks this is worth saving (shown in the proposal).
    reason: String,
    /// Grant authorizing the proposal (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ImportProfileArgs {
    /// Inline Markdown profile ("## dimension" sections).
    document: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ExplainArgs {
    /// Dimension to explain, e.g. "prefs.tone".
    dimension: String,
    /// Grant authorizing the read (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct AddLensArgs {
    /// Lens namespace id, e.g. "big_five" (single segment, no dots).
    lens_id: String,
    /// Native facets in the lens namespace: [{ "key", "value" }].
    #[serde(default)]
    native: Option<Value>,
    /// Mapped priors on canonical dimensions: [{ "dimension", "value" }].
    #[serde(default)]
    mapped: Option<Value>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ReadLensArgs {
    /// Lens namespace to read, e.g. "big_five".
    lens_id: String,
    /// Grant authorizing the read (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct EntitleLensArgs {
    /// Lens id to unlock for installation, e.g. "big_five".
    lens_id: String,
    /// Optional lifetime in days after which the entitlement expires.
    #[serde(default)]
    ttl_days: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RevokeEntitlementArgs {
    /// Lens id whose entitlement to revoke.
    lens_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RemoveLensArgs {
    /// Lens namespace id to remove, e.g. "big_five".
    lens_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RequestAccessArgs {
    /// Scopes the request asks for, e.g. `["alma.prefs.read", "alma.observe"]`.
    scopes: Vec<String>,
    /// Purpose the requested grant would be bound to.
    purpose: String,
    /// Optional lifetime in days for the grant if approved.
    #[serde(default)]
    ttl_days: Option<i64>,
    /// Optional human-readable note explaining the request.
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct RequestDecisionArgs {
    /// Pending access request id from `request_access`.
    request_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct NoArgs {}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ListDimensionsArgs {
    /// English query describing the topic, used to rank dimensions by intent
    /// (e.g. asking about the person's name surfaces `person.display_name`).
    /// Translate the user's question into English keywords if needed. Omit to
    /// list every dimension the grant allows.
    #[serde(default)]
    query: Option<String>,
    /// Restrict the result to a single layer, e.g. "person" or "prefs".
    #[serde(default)]
    layer: Option<String>,
    /// Maximum number of dimensions to return (defaults to all).
    #[serde(default)]
    limit: Option<usize>,
    /// Grant authorizing visibility (defaults to the local Alma grant).
    #[serde(default)]
    grant_id: Option<String>,
}

#[derive(Clone)]
struct Alma {
    store: Arc<Mutex<Store>>,
    mode: ServerMode,
    tool_router: ToolRouter<Alma>,
}

#[tool_router]
impl Alma {
    #[tool(
        description = "Return a consent-filtered Alma Reading for the person and record an audit entry. Requires alma.{layer}.read scopes on the active grant."
    )]
    fn alma_get_reading(&self, Parameters(args): Parameters<AlmaGetReadingArgs>) -> String {
        self.render_alma_get_reading(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Discover the canonical dimensions Alma can hold, filtered to what the active grant allows. Pass an English `query` describing the topic (translate the user's question first if it is in another language) to rank the most relevant dimensions (e.g. a question about the person's name surfaces person.display_name); omit it to list everything visible. Use this before passing `dimensions` to alma_get_reading so you never guess a key. Also returns the visible layers (psychological and lens-gated namespaces included) for broad questions about what Alma knows."
    )]
    fn list_dimensions(&self, Parameters(args): Parameters<ListDimensionsArgs>) -> String {
        self.render_list_dimensions(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Send an observation about the person (a signal). Updates the facet's confidence through the reconciler; never edits a facet directly. Use for weak or one-off signals that are not worth interrupting the person with a save prompt; for a durable stated preference, prefer alma_propose_facet. Requires the alma.observe scope."
    )]
    fn observe(&self, Parameters(args): Parameters<ObserveArgs>) -> String {
        self.render_observe(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Record an observed behavior (a stronger signal, with an evidence_ref). Updates confidence through the reconciler; requires the alma.behavior scope."
    )]
    fn record_behavior(&self, Parameters(args): Parameters<RecordBehaviorArgs>) -> String {
        self.render_record_behavior(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "Issue a grant (scopes + purpose) authorizing reads and/or observations.")]
    fn issue_grant(&self, Parameters(args): Parameters<IssueGrantArgs>) -> String {
        self.render_issue_grant(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "Revoke a grant by id.")]
    fn revoke_grant(&self, Parameters(args): Parameters<RevokeGrantArgs>) -> String {
        self.render_revoke_grant(&args.grant_id)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "List the active grants (transparency).")]
    fn list_grants(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_list_grants()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "List recent reads recorded in the audit log.")]
    fn audit(&self, Parameters(args): Parameters<AuditArgs>) -> String {
        self.render_audit(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Import candidate facets (from an external source) as prior:* hypotheses to bootstrap the self."
    )]
    fn cold_start(&self, Parameters(args): Parameters<ColdStartArgs>) -> String {
        self.render_cold_start(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Import an inline Markdown 'about me' profile document as hypotheses, bootstrapping the self without pasting JSON. Pass the Markdown directly as 'document'; reading from a filesystem path is not supported over MCP."
    )]
    fn import_profile(&self, Parameters(args): Parameters<ImportProfileArgs>) -> String {
        self.render_import_profile(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "List hypotheses the person has not confirmed yet (for the interview).")]
    fn pending_hypotheses(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_pending_hypotheses()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Record the person's answer to an existing hypothesis as a human signal: accepting grounds the leading value, rejecting contradicts it. Requires an existing claim for the dimension."
    )]
    fn confirm(&self, Parameters(args): Parameters<ConfirmArgs>) -> String {
        self.render_confirm(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Persist a person-approved Facet value as an alma_report event. On the agent surface this REQUIRES a one-time approval_token: first call alma_propose_facet, have the person approve that proposal out of band (CLI `alma approve-proposal <id>` or Companion), then pass the returned token here. The token is bound to the exact dimension and value and cannot be reused. Without a valid token the write is rejected (APPROVAL_REQUIRED)."
    )]
    fn alma_record_facet(&self, Parameters(args): Parameters<AlmaRecordFacetArgs>) -> String {
        self.render_alma_record_facet(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Stage a durable preference you noticed into a pending save proposal WITHOUT writing a facet. Call this proactively whenever the person reveals a stable, portable preference (work style, tone, answer structure, format, values, principles, role, current context, or something to avoid). Returns a proposal_id and a confirmation_question to show the person; the facet is persisted only after they approve the proposal and the resulting approval_token is redeemed via alma_record_facet."
    )]
    fn alma_propose_facet(&self, Parameters(args): Parameters<AlmaProposeFacetArgs>) -> String {
        self.render_alma_propose_facet(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Explain how a dimension's confidence was built (provenance by source and weight), without exposing the raw evidence."
    )]
    fn explain(&self, Parameters(args): Parameters<ExplainArgs>) -> String {
        self.render_explain(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Apply temporal decay to facets (maintenance): confidence erodes over time until reinforced again."
    )]
    fn apply_decay(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_apply_decay()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Return the short onboarding interview (one question per canonical dimension) to bootstrap the self."
    )]
    fn interview(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_interview()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Return a Markdown 'about me' profile template for the person to fill in and import via import_profile."
    )]
    fn profile_template(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_profile_template()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Install a Lens (a pluggable profile: a personality test, a work-style assessment, or another third-party profile) as prior:<lens_id> hypotheses. native creates facets in the lens namespace; mapped injects priors into canonical self dimensions."
    )]
    fn add_lens(&self, Parameters(args): Parameters<AddLensArgs>) -> String {
        self.render_add_lens(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "List the installed Lenses (pluggable profiles), detected by namespace.")]
    fn list_lenses(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_list_lenses()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Remove an installed Lens: its native facets and mapped priors drop from the model. Re-installing later works cleanly."
    )]
    fn remove_lens(&self, Parameters(args): Parameters<RemoveLensArgs>) -> String {
        self.render_remove_lens(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Read a Lens's native facets (its own namespace, e.g. big_five.*). Requires the alma.<lens_id>.read grant; records the read in the audit."
    )]
    fn read_lens(&self, Parameters(args): Parameters<ReadLensArgs>) -> String {
        self.render_read_lens(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "List the catalog of available Lenses (extend your profile) with their free/paid tier and whether each is already entitled and installed."
    )]
    fn list_catalog(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_list_catalog()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Unlock a paid Lens for installation (a local entitlement stand-in; this build has no billing backend). Optional ttl_days expires it. Afterwards add_lens accepts the Lens."
    )]
    fn entitle_lens(&self, Parameters(args): Parameters<EntitleLensArgs>) -> String {
        self.render_entitle_lens(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "Revoke a paid Lens entitlement so add_lens gates it again.")]
    fn revoke_entitlement(&self, Parameters(args): Parameters<RevokeEntitlementArgs>) -> String {
        self.render_revoke_entitlement(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Request, out of band, a grant the person can later approve or deny. Returns a request_id; nothing is authorized until approved."
    )]
    fn request_access(&self, Parameters(args): Parameters<RequestAccessArgs>) -> String {
        self.render_request_access(args)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "List access requests still awaiting the person's decision.")]
    fn list_requests(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_list_requests()
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "Approve a pending access request and issue the grant it asked for.")]
    fn approve_request(&self, Parameters(args): Parameters<RequestDecisionArgs>) -> String {
        self.render_approve_request(&args.request_id)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(description = "Deny a pending access request.")]
    fn deny_request(&self, Parameters(args): Parameters<RequestDecisionArgs>) -> String {
        self.render_deny_request(&args.request_id)
            .unwrap_or_else(|err| error_envelope(&err))
    }

    #[tool(
        description = "Export the Alma as a signed portable bundle (compact Ed25519 JWS). Rehydrate on a new device with the `alma import` CLI."
    )]
    fn alma_export_bundle(&self, Parameters(_args): Parameters<NoArgs>) -> String {
        self.render_alma_export_bundle()
            .unwrap_or_else(|err| error_envelope(&err))
    }
}

impl Alma {
    /// Builds the trusted admin surface (full tool set, direct writes). Used by
    /// tests; the binary selects its surface via [`resolve_server_mode`].
    #[cfg(test)]
    fn new(store: Store) -> Self {
        Self::with_mode(store, ServerMode::Admin)
    }

    /// Builds the server for a given trust surface. In [`ServerMode::Agent`] the
    /// admin-only routes are removed from the router, so they are neither listed
    /// nor callable over MCP.
    fn with_mode(store: Store, mode: ServerMode) -> Self {
        let mut router = Self::tool_router();
        if mode == ServerMode::Agent {
            for name in ADMIN_TOOLS {
                router.remove_route(name);
            }
        }
        Self {
            store: Arc::new(Mutex::new(store)),
            mode,
            tool_router: router,
        }
    }

    fn is_admin(&self) -> bool {
        self.mode == ServerMode::Admin
    }

    /// Defense-in-depth gate for admin-only handlers. The router already hides
    /// admin tools from the agent surface; this guarantees that even a direct
    /// in-process call cannot perform a privileged action without admin mode.
    fn ensure_admin(&self) -> anyhow::Result<()> {
        if !self.is_admin() {
            return Err(AccessError::AdminRequired.into());
        }
        Ok(())
    }

    fn store(&self) -> anyhow::Result<MutexGuard<'_, Store>> {
        self.store
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))
    }

    fn render_alma_get_reading(&self, args: AlmaGetReadingArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .clone()
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;

        if let Some(dimensions) = &args.dimensions {
            if let Some(unknown) = first_unknown_canonical_dimension(dimensions) {
                return Ok(unknown_dimension_envelope(&unknown));
            }
            grants::ensure_in_scope(&grant, dimensions)?;
        }

        let visible: Vec<Facet> = store
            .read_facets(args.dimensions.as_deref())?
            .into_iter()
            .filter(|facet| grant.allows_dimension(&facet.dimension))
            .filter(|facet| is_canonical_layer(layer_of(&facet.dimension)))
            .filter(|facet| grant.include_hypotheses || facet.status != Status::Hypothesis)
            .collect();

        store.record_view(json!({
            "grant_id": grant.grant_id,
            "purpose": grant.purpose,
            "dimensions": args.dimensions,
            "question": args.question.clone(),
        }))?;

        let reading = view::build_reading(
            args.question,
            visible,
            &grant.purpose,
            &grant.grant_id,
            grant.exclude_dimensions.clone(),
        );
        Ok(serde_json::to_string_pretty(&reading)?)
    }

    fn render_list_dimensions(&self, args: ListDimensionsArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        let admin = self.is_admin();
        let allows = |key: &str| admin || grant.allows_dimension(key);

        let ranked: Vec<(&'static DimensionSpec, Option<u32>)> = match args.query.as_deref() {
            Some(query) if !query.trim().is_empty() => rank_dimensions(query)
                .into_iter()
                .map(|scored| (scored.spec, Some(scored.score)))
                .collect(),
            _ => all_dimensions().iter().map(|spec| (spec, None)).collect(),
        };

        let limit = args.limit.unwrap_or(usize::MAX);
        let dimensions: Vec<Value> = ranked
            .into_iter()
            .filter(|(spec, _)| allows(spec.key))
            .filter(|(spec, _)| {
                args.layer
                    .as_deref()
                    .is_none_or(|layer| spec.layer == layer)
            })
            .take(limit)
            .map(|(spec, score)| dimension_entry(spec, score))
            .collect();

        let layers: Vec<Value> = all_layers()
            .iter()
            .filter(|layer| allows(layer.id))
            .map(|layer| {
                json!({
                    "id": layer.id,
                    "description": layer.description,
                    "read_scope": read_scope(layer.id),
                    "default_grant": layer.default_grant,
                })
            })
            .collect();

        Ok(serde_json::to_string_pretty(&json!({
            "dimensions": dimensions,
            "layers": layers,
        }))?)
    }

    fn render_observe(&self, args: ObserveArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        if !self.is_admin() && !grant.allows_observe() {
            return Err(AccessError::ObserveForbidden.into());
        }
        if !self.is_admin() {
            grants::ensure_in_scope(&grant, std::slice::from_ref(&args.dimension))?;
        }

        validate_known_dimension(&args.dimension).map_err(anyhow::Error::msg)?;
        validate_summary(&args.summary)?;
        if let Some(value) = &args.value {
            validate_value_size(value)?;
        }
        let direction = parse_direction(args.direction.as_deref())?;
        let facet = store.observe(&args.dimension, direction, &args.summary, args.value)?;
        Ok(serde_json::to_string_pretty(&json!({
            "observed": args.dimension,
            "facet": facet,
        }))?)
    }

    fn render_record_behavior(&self, args: RecordBehaviorArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        if !self.is_admin() && !grant.allows_behavior() {
            return Err(AccessError::BehaviorForbidden.into());
        }
        if !self.is_admin() {
            grants::ensure_in_scope(&grant, std::slice::from_ref(&args.dimension))?;
        }

        validate_known_dimension(&args.dimension).map_err(anyhow::Error::msg)?;
        validate_summary(&args.summary)?;
        if args.evidence_ref.trim().is_empty() {
            return Err(AccessError::InvalidInput("evidence_ref is required".to_string()).into());
        }
        if let Some(value) = &args.value {
            validate_value_size(value)?;
        }
        let direction = parse_direction(args.direction.as_deref())?;
        let facet = store.record_behavior(
            &args.dimension,
            direction,
            &args.summary,
            &args.evidence_ref,
            args.value,
        )?;
        Ok(serde_json::to_string_pretty(&json!({
            "recorded": args.dimension,
            "evidence_ref": args.evidence_ref,
            "facet": facet,
        }))?)
    }

    fn render_issue_grant(&self, args: IssueGrantArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        validate_scopes(&args.scopes)?;
        let ttl = args
            .ttl_days
            .map(|days| (Utc::now() + Duration::days(days)).to_rfc3339());
        let store = self.store()?;
        let grant = store.issue_grant(
            args.scopes,
            args.purpose,
            ttl,
            args.include_hypotheses.unwrap_or(false),
            args.exclude_dimensions.unwrap_or_default(),
        )?;
        Ok(serde_json::to_string_pretty(&grant)?)
    }

    fn render_revoke_grant(&self, grant_id: &str) -> anyhow::Result<String> {
        self.ensure_admin()?;
        self.store()?.revoke_grant(grant_id)?;
        Ok(json!({ "revoked": grant_id }).to_string())
    }

    fn render_list_grants(&self) -> anyhow::Result<String> {
        let grants = self.store()?.active_grants()?;
        Ok(serde_json::to_string_pretty(&grants)?)
    }

    fn render_audit(&self, args: AuditArgs) -> anyhow::Result<String> {
        let limit = args.limit.unwrap_or(DEFAULT_AUDIT_LIMIT);
        let entries = self.store()?.audit(limit)?;
        if self.is_admin() {
            return Ok(serde_json::to_string_pretty(&entries)?);
        }
        let redacted: Vec<Event> = entries.into_iter().map(redact_audit_entry).collect();
        Ok(serde_json::to_string_pretty(&redacted)?)
    }

    fn render_cold_start(&self, args: ColdStartArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let raw = serde_json::to_string(&args.claims)?;
        let candidates = alma_core::cold_start::parse_candidates(&raw)?;
        for candidate in &candidates {
            validate_known_dimension(&candidate.dimension).map_err(anyhow::Error::msg)?;
        }
        let store = self.store()?;
        let imported = store.cold_start_from(&candidates)?;
        let pending: Vec<String> = store
            .pending_hypotheses()?
            .into_iter()
            .map(|facet| facet.dimension)
            .collect();
        Ok(serde_json::to_string_pretty(&json!({
            "imported": imported,
            "pending": pending,
        }))?)
    }

    fn render_import_profile(&self, args: ImportProfileArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        if args.document.len() > MAX_DOCUMENT_LEN {
            return Err(AccessError::InvalidInput(format!(
                "document exceeds {MAX_DOCUMENT_LEN} bytes"
            ))
            .into());
        }
        let candidates = alma_core::profile::parse_profile(&args.document)?;
        for candidate in &candidates {
            validate_known_dimension(&candidate.dimension).map_err(anyhow::Error::msg)?;
        }
        let store = self.store()?;
        let imported = store.cold_start_from(&candidates)?;
        let pending: Vec<String> = store
            .pending_hypotheses()?
            .into_iter()
            .map(|facet| facet.dimension)
            .collect();
        Ok(serde_json::to_string_pretty(&json!({
            "imported": imported,
            "pending": pending,
        }))?)
    }

    fn render_pending_hypotheses(&self) -> anyhow::Result<String> {
        let store = self.store()?;
        let pending = store.pending_hypotheses()?;
        if self.is_admin() {
            return Ok(serde_json::to_string_pretty(&pending)?);
        }
        let events = store.list_ordered()?;
        let grant = grants::resolve(&events, Utc::now(), DEFAULT_GRANT_ID)?;
        let visible: Vec<Facet> = pending
            .into_iter()
            .filter(|facet| grant.allows_dimension(&facet.dimension))
            .filter(|facet| is_canonical_layer(layer_of(&facet.dimension)))
            .collect();
        Ok(serde_json::to_string_pretty(&visible)?)
    }

    fn render_confirm(&self, args: ConfirmArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let accept = args.accept.unwrap_or(true);
        let facet = self.store()?.confirm(&args.dimension, accept)?;
        Ok(serde_json::to_string_pretty(&json!({
            "dimension": args.dimension,
            "accepted": accept,
            "facet": facet,
        }))?)
    }

    fn render_alma_record_facet(&self, args: AlmaRecordFacetArgs) -> anyhow::Result<String> {
        validate_known_dimension(&args.dimension).map_err(anyhow::Error::msg)?;
        validate_value_size(&args.value)?;
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .clone()
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;

        let facet = if self.is_admin() {
            store.record_facet(&args.dimension, args.value)?
        } else {
            self.record_facet_as_agent(&store, &grant, &args)?
        };
        Ok(serde_json::to_string_pretty(&json!({
            "recorded": args.dimension,
            "facet": facet,
        }))?)
    }

    /// Agent-surface durable write: requires the propose scope and a valid,
    /// unexpired, single-use human approval token bound to this dimension/value.
    fn record_facet_as_agent(
        &self,
        store: &Store,
        grant: &grants::Grant,
        args: &AlmaRecordFacetArgs,
    ) -> anyhow::Result<Facet> {
        if !grant.allows_propose() {
            return Err(AccessError::ProposeForbidden.into());
        }
        grants::ensure_in_scope(grant, std::slice::from_ref(&args.dimension))?;
        let token = args
            .approval_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or(AccessError::ApprovalRequired)?;
        store.record_facet_with_token(&args.dimension, &args.value, token, Utc::now())
    }

    fn render_alma_propose_facet(&self, args: AlmaProposeFacetArgs) -> anyhow::Result<String> {
        if args.candidate_text.len() > MAX_CANDIDATE_LEN {
            return Err(AccessError::InvalidInput(format!(
                "candidate_text exceeds {MAX_CANDIDATE_LEN} bytes"
            ))
            .into());
        }
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .clone()
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        if !self.is_admin() && !grant.allows_propose() {
            return Err(AccessError::ProposeForbidden.into());
        }

        let value_str = args
            .value
            .as_ref()
            .map(value_to_string)
            .filter(|v| !v.is_empty());

        let suggestion = propose_save(
            &args.candidate_text,
            args.dimension.as_deref(),
            value_str.as_deref(),
            &args.reason,
        )
        .map_err(anyhow::Error::msg)?;

        if !self.is_admin() {
            grants::ensure_in_scope(&grant, std::slice::from_ref(&suggestion.dimension))?;
        }

        // Preserve the agent's original typed value (when supplied) so the
        // approval token round-trips: redemption requires exact value equality,
        // and coercing a structured value to a string would make it unredeemable.
        let proposal_value = args
            .value
            .clone()
            .filter(|_| value_str.is_some())
            .unwrap_or_else(|| Value::String(suggestion.value.clone()));

        let before_count = store.read_facets(None)?.len();
        let proposal =
            store.propose_facet(&suggestion.dimension, proposal_value, &suggestion.reason)?;
        Ok(serde_json::to_string_pretty(&json!({
            "proposed": true,
            "proposal_id": proposal.proposal_id,
            "dimension": proposal.dimension,
            "value": proposal.value,
            "priority": priority_label(suggestion.priority),
            "reason": proposal.reason,
            "confirmation_question": suggestion.confirmation_question,
            "expires_at": proposal.expires_at,
            "store_unchanged": store.read_facets(None)?.len() == before_count,
        }))?)
    }

    fn render_explain(&self, args: ExplainArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        grants::ensure_in_scope(&grant, std::slice::from_ref(&args.dimension))?;

        let explanation = store.explain(&args.dimension)?;
        store.record_view(json!({
            "grant_id": grant.grant_id,
            "purpose": grant.purpose,
            "explain": args.dimension,
        }))?;
        Ok(serde_json::to_string_pretty(&explanation)?)
    }

    fn render_apply_decay(&self) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let store = self.store()?;
        store.apply_decay(Utc::now())?;
        let facets = store.read_facets(None)?;
        let hypotheses = facets
            .iter()
            .filter(|facet| facet.status == Status::Hypothesis)
            .count();
        Ok(serde_json::to_string_pretty(&json!({
            "decayed": true,
            "facets": facets.len(),
            "hypotheses": hypotheses,
        }))?)
    }

    fn render_interview(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&json!({
            "interview": alma_core::onboarding::interview(),
        }))?)
    }

    fn render_profile_template(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&json!({
            "template": alma_core::onboarding::profile_template(),
        }))?)
    }

    fn render_add_lens(&self, args: AddLensArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let payload = json!({
            "lens_id": args.lens_id,
            "native": args.native.unwrap_or_else(|| json!([])),
            "mapped": args.mapped.unwrap_or_else(|| json!([])),
        });
        let input = alma_core::parse_lens(&serde_json::to_string(&payload)?)?;
        let store = self.store()?;
        let imported = store.add_lens(&input)?;
        let pending: Vec<String> = store
            .pending_hypotheses()?
            .into_iter()
            .map(|facet| facet.dimension)
            .collect();
        Ok(serde_json::to_string_pretty(&json!({
            "lens_id": input.lens_id,
            "imported": imported,
            "pending": pending,
        }))?)
    }

    fn render_list_lenses(&self) -> anyhow::Result<String> {
        let lenses = self.store()?.installed_lenses()?;
        Ok(serde_json::to_string_pretty(&json!({ "lenses": lenses }))?)
    }

    fn render_read_lens(&self, args: ReadLensArgs) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let grant_id = args
            .grant_id
            .unwrap_or_else(|| DEFAULT_GRANT_ID.to_string());
        let grant = grants::resolve(&events, Utc::now(), &grant_id)?;
        let lens_id = args.lens_id;
        grants::ensure_in_scope(&grant, std::slice::from_ref(&lens_id))?;

        let facets = store.read_lens(&lens_id)?;
        store.record_view(json!({
            "grant_id": grant.grant_id,
            "purpose": grant.purpose,
            "lens": lens_id.clone(),
        }))?;
        Ok(serde_json::to_string_pretty(&json!({
            "lens_id": lens_id,
            "facets": facets,
        }))?)
    }

    fn render_list_catalog(&self) -> anyhow::Result<String> {
        let store = self.store()?;
        let entitled = store.entitled_lenses()?;
        let installed = store.installed_lenses()?;
        let entries: Vec<Value> = alma_core::catalog()
            .iter()
            .map(|entry| {
                json!({
                    "lens_id": entry.lens_id,
                    "name": entry.name,
                    "description": entry.description,
                    "tier": entry.tier,
                    "entitled": entitled.iter().any(|id| id == entry.lens_id),
                    "installed": installed.iter().any(|id| id == entry.lens_id),
                })
            })
            .collect();
        Ok(serde_json::to_string_pretty(
            &json!({ "catalog": entries }),
        )?)
    }

    fn render_entitle_lens(&self, args: EntitleLensArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let ttl = args
            .ttl_days
            .map(|days| (Utc::now() + Duration::days(days)).to_rfc3339());
        let store = self.store()?;
        store.entitle_lens(&args.lens_id, ttl.as_deref())?;
        Ok(serde_json::to_string_pretty(&json!({
            "lens_id": args.lens_id,
            "entitled": true,
            "ttl": ttl,
        }))?)
    }

    fn render_revoke_entitlement(&self, args: RevokeEntitlementArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        self.store()?.revoke_entitlement(&args.lens_id)?;
        Ok(serde_json::to_string_pretty(&json!({
            "lens_id": args.lens_id,
            "entitled": false,
        }))?)
    }

    fn render_remove_lens(&self, args: RemoveLensArgs) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let store = self.store()?;
        store.remove_lens(&args.lens_id)?;
        Ok(serde_json::to_string_pretty(&json!({
            "lens_id": args.lens_id,
            "removed": true,
            "installed": store.installed_lenses()?,
        }))?)
    }

    fn render_request_access(&self, args: RequestAccessArgs) -> anyhow::Result<String> {
        validate_scopes(&args.scopes)?;
        let request_id =
            self.store()?
                .request_access(args.scopes, args.purpose, args.ttl_days, args.note)?;
        Ok(serde_json::to_string_pretty(&json!({
            "request_id": request_id,
            "status": "pending",
        }))?)
    }

    fn render_list_requests(&self) -> anyhow::Result<String> {
        let pending = self.store()?.pending_requests()?;
        Ok(serde_json::to_string_pretty(
            &json!({ "requests": pending }),
        )?)
    }

    fn render_approve_request(&self, request_id: &str) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let store = self.store()?;
        let grant = store.approve_request(request_id)?;
        Ok(serde_json::to_string_pretty(&json!({
            "request_id": request_id,
            "status": "approved",
            "grant": grant,
        }))?)
    }

    fn render_deny_request(&self, request_id: &str) -> anyhow::Result<String> {
        self.ensure_admin()?;
        self.store()?.deny_request(request_id)?;
        Ok(serde_json::to_string_pretty(&json!({
            "request_id": request_id,
            "status": "denied",
        }))?)
    }

    fn render_alma_export_bundle(&self) -> anyhow::Result<String> {
        self.ensure_admin()?;
        let key = keystore::load_or_create_key(&keystore::key_path(&db_path()))?;
        self.export_with_key(&key, Utc::now())
    }

    /// Signs the full event log with `key`, records the export in the audit log,
    /// and returns the JWS envelope. Split out so tests can drive it with an
    /// ephemeral key instead of touching the on-disk identity.
    fn export_with_key(&self, key: &SelfKey, now: DateTime<Utc>) -> anyhow::Result<String> {
        let store = self.store()?;
        let events = store.list_ordered()?;
        let subject = keystore::subject_id(&store)?;
        let envelope = alma_core::export_self(&events, &subject, key, now)?;
        let fingerprint = keystore::key_fingerprint(&key.public_bytes());
        store.record_view(json!({
            "purpose": "export",
            "events": events.len(),
            "key": fingerprint,
        }))?;
        Ok(serde_json::to_string_pretty(&json!({
            "exported": events.len(),
            "subject_id": subject,
            "key": fingerprint,
            "envelope": envelope,
            "do_not_store": true,
        }))?)
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "alma",
    version = "0.1.0",
    instructions = "Alma is a portable person model. READING PROTOCOL: to answer anything about the person, call alma_get_reading with `question` set to the user's question and leave `dimensions` empty; the Reading's `focus` ranks the most relevant dimensions. Never invent dimension keys -- there is no identity.name; the name is person.display_name. When you need an exact key, or the Reading is empty or unsure, call list_dimensions with an English `query` describing the topic (translate the user's question if it is in another language) to discover the canonical dimensions the grant allows, then optionally pass those keys back as `dimensions`. Common keys: name=person.display_name, pronouns=person.pronouns, role=identity.role, values=values.named, answer style=prefs.answer_structure, tone=prefs.tone, things to avoid=prefs.avoid, testing=craft.testing, current context=life.current_context. Psychological and lens-gated topics may need an explicit grant; list_dimensions also returns the visible layers, and lenses are reached via list_catalog/read_lens. On SCOPE_EXCEEDED retry without dimensions or call request_access; on UNKNOWN_DIMENSION use the returned suggestions or list_dimensions. CAPTURE MEMORY PROACTIVELY: continuously watch the person's own messages for durable, portable facts about who they are or how they like to work (preferences, tone, answer structure, format, values, principles, role, current context, things to avoid). The moment you notice one, do NOT save it silently -- call alma_propose_facet to stage a pending proposal, then surface its confirmation_question to the person (for example: 'I noticed you prefer X -- want me to remember this in your Alma?'). Persisting the facet then requires explicit human approval: the person approves the proposal out of band (CLI `alma approve-proposal <id>` or Companion), which returns a one-time approval_token you pass to alma_record_facet. You cannot write a durable facet without that token. Ask at most once per distinct preference, and if the person declines, drop it. For weak or one-off signals not worth interrupting the person, use observe; for evidence-backed behavior use record_behavior with evidence_ref (requires the alma.behavior scope). Grant, entitlement, confirmation, and export tools are human/admin-only and are not available on this surface. list_catalog shows Lenses."
)]
impl ServerHandler for Alma {}

fn value_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Strips free-text and secret-bearing keys from an audit entry before it is
/// returned over the untrusted agent surface, so one consumer cannot read
/// another consumer's literal questions or any minted approval token.
fn redact_audit_entry(mut entry: Event) -> Event {
    const REDACTED_KEYS: [&str; 3] = ["question", "token", "approval_token"];
    if let Some(Value::Object(map)) = entry.payload.as_mut() {
        for key in REDACTED_KEYS {
            map.remove(key);
        }
    }
    entry
}

fn priority_label(priority: SuggestionPriority) -> &'static str {
    match priority {
        SuggestionPriority::Low => "low",
        SuggestionPriority::Medium => "medium",
        SuggestionPriority::High => "high",
    }
}

fn validate_summary(summary: &str) -> anyhow::Result<()> {
    if summary.trim().is_empty() {
        return Err(AccessError::InvalidInput("summary is required".to_string()).into());
    }
    if summary.len() > MAX_SUMMARY_LEN {
        return Err(
            AccessError::InvalidInput(format!("summary exceeds {MAX_SUMMARY_LEN} bytes")).into(),
        );
    }
    Ok(())
}

fn validate_value_size(value: &Value) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value)?.len();
    if bytes > MAX_VALUE_BYTES {
        return Err(
            AccessError::InvalidInput(format!("value exceeds {MAX_VALUE_BYTES} bytes")).into(),
        );
    }
    Ok(())
}

fn validate_scopes(scopes: &[String]) -> anyhow::Result<()> {
    if scopes.is_empty() {
        return Err(AccessError::InvalidInput("at least one scope is required".to_string()).into());
    }
    for scope in scopes {
        if !is_known_scope(scope) {
            return Err(AccessError::UnknownScope(scope.clone()).into());
        }
    }
    Ok(())
}

/// Resolves the trust surface from CLI flags, defaulting to the least-privilege
/// agent surface. The trusted human/admin surface is opt-in **only** via the
/// explicit `--admin` flag.
///
/// Admin is deliberately not reachable through any environment variable: an MCP
/// host's process environment is part of the untrusted boundary, so a
/// host-injected (or stray) env var must never be able to silently elevate the
/// agent surface to admin.
fn resolve_server_mode() -> ServerMode {
    let from_flag = std::env::args().skip(1).find_map(|arg| match arg.as_str() {
        "--admin" => Some(ServerMode::Admin),
        "--agent" => Some(ServerMode::Agent),
        _ => None,
    });
    from_flag.unwrap_or(ServerMode::Agent)
}

fn parse_direction(raw: Option<&str>) -> anyhow::Result<Direction> {
    match raw {
        None | Some("supports") => Ok(Direction::Supports),
        Some("contradicts") => Ok(Direction::Contradicts),
        Some(other) => Err(anyhow!(
            "unknown direction '{other}' (expected 'supports' or 'contradicts')"
        )),
    }
}

fn error_envelope(err: &anyhow::Error) -> String {
    let mut body = json!({ "error": err.to_string() });
    if let Some(access) = err.downcast_ref::<AccessError>() {
        body["code"] = json!(access.code());
    }
    body.to_string()
}

/// Serializes one canonical dimension as a discovery entry. `score` is attached
/// only when the listing was ranked against a query.
fn dimension_entry(spec: &DimensionSpec, score: Option<u32>) -> Value {
    let mut entry = json!({
        "key": spec.key,
        "layer": spec.layer,
        "description": spec.description,
        "value_kind": value_kind_label(spec.value_kind),
        "sensitivity": spec.sensitivity.as_str(),
        "read_scope": dimension_read_scope(spec.key),
        "default_grant": spec.default_grant,
    });
    if let Some(prompt) = spec.onboarding {
        entry["onboarding_question"] = json!(prompt.question);
    }
    if let Some(score) = score {
        entry["score"] = json!(score);
    }
    entry
}

fn value_kind_label(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Text => "text",
        ValueKind::TextList => "text_list",
        ValueKind::Date => "date",
        ValueKind::Time => "time",
        ValueKind::Place => "place",
        ValueKind::Enum => "enum",
        ValueKind::Object => "object",
    }
}

/// Finds the first requested dimension that is well-formed and targets a Phase A
/// layer yet is not a registered key. These layers have a fixed registry, so an
/// unknown `layer.key` there is a genuine mistake (e.g. `identity.name`) rather
/// than a dynamically created psychological dimension (`core.*`).
fn first_unknown_canonical_dimension(dimensions: &[String]) -> Option<String> {
    dimensions
        .iter()
        .find(|dimension| is_unknown_phase_a_dimension(dimension))
        .cloned()
}

fn is_unknown_phase_a_dimension(dimension: &str) -> bool {
    let trimmed = dimension.trim();
    let layer = layer_of(trimmed);
    trimmed.contains('.') && DEFAULT_GRANT_LAYERS.contains(&layer) && !is_known_dimension(trimmed)
}

/// Builds an actionable error for an off-registry canonical dimension: the
/// stable code, ranked suggestions, and a hint pointing at the discovery path.
fn unknown_dimension_envelope(dimension: &str) -> String {
    let suggestions: Vec<&str> = suggest_dimensions(dimension, 5)
        .iter()
        .map(|spec| spec.key)
        .collect();
    json!({
        "error": format!("unknown dimension '{dimension}' — not in the canonical registry"),
        "code": "UNKNOWN_DIMENSION",
        "dimension": dimension,
        "suggestions": suggestions,
        "hint": "Call list_dimensions with a natural-language query, or omit dimensions and pass question instead.",
    })
    .to_string()
}

/// How often the background task re-checks whether decay is due.
const DECAY_TICK: std::time::Duration = std::time::Duration::from_secs(3600);

/// Spawns a background task that applies due decay on an interval, so the model
/// stays maintained without depending on restarts. Errors are logged to stderr
/// (stdout carries the MCP protocol).
fn spawn_decay_scheduler(store: Arc<Mutex<Store>>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(DECAY_TICK);
        loop {
            ticker.tick().await;
            let outcome = store
                .lock()
                .map_err(|_| anyhow!("store lock poisoned"))
                .and_then(|store| store.apply_decay_if_due(Duration::days(1)));
            if let Err(err) = outcome {
                eprintln!("scheduled decay failed: {err:#}");
            }
        }
    });
}

/// Boots the local store and serves the Alma MCP tools over stdio until the
/// transport closes. This is the entry point the `alma-server` binary calls.
pub async fn run() -> anyhow::Result<()> {
    let store = Store::open(&db_path())?;
    boot::bootstrap_store(&store, Some(Duration::days(1)))?;

    let alma = Alma::with_mode(store, resolve_server_mode());
    spawn_decay_scheduler(Arc::clone(&alma.store));
    let service = alma.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
