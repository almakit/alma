//! Companion application state and intent handling.
//!
//! The struct owns a real [`Store`]; every mutation goes through the kernel as an
//! append-only event and then refreshes the in-memory snapshot. Rendering lives
//! in [`crate::ui`]; this module is deliberately free of `ratatui` so the state
//! transitions can be exercised with a real in-memory store (no mocks).

use std::path::{Path, PathBuf};

use alma_core::cold_start::CandidateFacet;
use alma_core::model::{Event, EventType, Facet, Status};
use alma_core::onboarding::{interview, interview_for, profile_template, OnboardingTrack, Prompt};
use alma_core::{export_self, parse_profile, validate_dimension, Grant, Proposal, Store};
use alma_spec::layer_of;
use anyhow::Result;
use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use alma_support::mcp_config::{check_mcp_config, cursor_config_path, McpConfigTarget};
use alma_support::reset::{self, DeleteOptions};

use crate::reading;

const ALL_LAYERS: &str = "all";
const READING_FILE: &str = "alma-reading.md";
const EXPORT_FILE: &str = "alma-export.jws";
const AUDIT_LIMIT: usize = 20;

/// Quick-pick craft/prefs dimensions for self-report (professional vocabulary).
pub const SELF_REPORT_PRESETS: &[(&str, &str)] = &[
    ("craft.code_style", "short functions, naming, structure"),
    ("craft.testing", "unit tests, coverage, TDD"),
    (
        "craft.automation",
        "Rust/Go automations, single responsibility",
    ),
    ("craft.standards", "lint, typing, review norms"),
    ("craft.methods", "how you solve problems in your craft"),
    ("prefs.answer_structure", "how answers should be structured"),
    ("prefs.avoid", "what agents should not do"),
];

/// The top-level sections the Companion exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Browse, review and edit the projected self model.
    Facets,
    /// Preview and export the Reading block for an agent.
    Reading,
    /// Grants, audit trail and signed export.
    Consent,
    /// Keybindings and store status.
    Help,
}

impl Tab {
    /// Tabs in display order.
    pub const ORDER: [Tab; 4] = [Tab::Facets, Tab::Reading, Tab::Consent, Tab::Help];

    /// Human label for the tab bar.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Tab::Facets => "Facets",
            Tab::Reading => "Reading",
            Tab::Consent => "Consent",
            Tab::Help => "Help",
        }
    }

    fn index(self) -> usize {
        Tab::ORDER.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    fn next(self) -> Tab {
        Tab::ORDER[(self.index() + 1) % Tab::ORDER.len()]
    }

    fn prev(self) -> Tab {
        Tab::ORDER[(self.index() + Tab::ORDER.len() - 1) % Tab::ORDER.len()]
    }
}

/// Which list the Consent tab's selection and y/n actions operate on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentFocus {
    /// Pending access (grant) requests.
    Requests,
    /// Pending facet save proposals awaiting approval.
    Proposals,
}

/// Which modal overlay (if any) is currently capturing input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// No overlay; the active tab handles keys.
    None,
    /// Detail and provenance of the selected facet.
    Detail,
    /// Add or correct a facet via a self-report.
    SelfReport,
    /// First-run welcome when the self is empty.
    Welcome,
    /// Guided onboarding over the canonical interview prompts.
    Onboarding,
    /// Import a Markdown profile from a local path.
    ProfileImport,
    /// Detail of a pending access request (approve/deny).
    RequestDetail,
    /// Detail of a pending facet save proposal (approve/deny).
    ProposalDetail,
    /// Strong-confirmation gate for deleting the local Alma.
    DeleteConfirm,
    /// A transient message (export paths, errors) dismissed by any key.
    Message(String),
}

/// Two-field form for adding a self-report (dimension then value).
#[derive(Debug, Default)]
pub struct SelfReportForm {
    /// Canonical dimension being asserted (e.g. `prefs.tone`).
    pub dimension: String,
    /// The value the person asserts.
    pub value: String,
    /// `true` while editing the value field, `false` for the dimension field.
    pub editing_value: bool,
    /// Index into [`SELF_REPORT_PRESETS`] when cycling quick-picks.
    pub preset_idx: usize,
}

/// Progress checklist for onboarding (shown on Facets when building a self).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnboardingChecklist {
    /// At least one facet exists.
    pub profile_created: bool,
    /// No hypotheses awaiting confirmation.
    pub hypotheses_reviewed: bool,
    /// Workspace or global Cursor MCP config looks healthy.
    pub cursor_connected: bool,
    /// At least one read was served (agent used alma_get_reading).
    pub agent_validated: bool,
}

/// Guided onboarding state: walks the interview prompts, collects answers, and
/// shows a preview before anything is written.
#[derive(Debug)]
pub struct Onboarding {
    prompts: Vec<Prompt>,
    index: usize,
    input: String,
    answers: Vec<(String, String)>,
    preview: bool,
    /// When true, show fast/full track picker before questions.
    choosing_track: bool,
}

impl Onboarding {
    fn new() -> Self {
        Self {
            prompts: interview(),
            index: 0,
            input: String::new(),
            answers: Vec::new(),
            preview: false,
            choosing_track: true,
        }
    }

    /// Whether the fast/full track picker is active.
    #[must_use]
    pub fn is_choosing_track(&self) -> bool {
        self.choosing_track
    }

    fn select_track(&mut self, track: OnboardingTrack) {
        self.prompts = interview_for(track);
        self.choosing_track = false;
        self.index = 0;
        self.input.clear();
        self.answers.clear();
    }

    fn go_back(&mut self) {
        if self.preview {
            self.preview = false;
            self.index = self.prompts.len().saturating_sub(1);
            if let Some((_, value)) = self.answers.pop() {
                self.input = value;
            }
            return;
        }
        if self.index == 0 {
            self.choosing_track = true;
            return;
        }
        self.index -= 1;
        if let Some((_, value)) = self.answers.pop() {
            self.input = value;
        } else {
            self.input.clear();
        }
    }

    /// The prompt currently being answered, if the walk is not finished.
    #[must_use]
    pub fn current(&self) -> Option<&Prompt> {
        self.prompts.get(self.index)
    }

    /// Live input buffer for the current answer.
    #[must_use]
    pub fn input(&self) -> &str {
        &self.input
    }

    /// Whether the preview (commit-or-cancel) screen is showing.
    #[must_use]
    pub fn is_preview(&self) -> bool {
        self.preview
    }

    /// Answers collected so far, as `(dimension, value)` pairs.
    #[must_use]
    pub fn answers(&self) -> &[(String, String)] {
        &self.answers
    }

    /// Progress label like `3/7`.
    #[must_use]
    pub fn progress(&self) -> String {
        format!(
            "{}/{}",
            self.index.min(self.prompts.len()),
            self.prompts.len()
        )
    }

    fn record_and_advance(&mut self) {
        if let Some(prompt) = self.prompts.get(self.index) {
            let answer = self.input.trim();
            if !answer.is_empty() {
                self.answers
                    .push((prompt.dimension.to_string(), answer.to_string()));
            }
        }
        self.input.clear();
        self.index += 1;
        if self.index >= self.prompts.len() {
            self.preview = true;
        }
    }
}

/// Profile Markdown import: enter a path, parse with [`parse_profile`], preview
/// candidates, then commit via [`Store::cold_start_from`].
#[derive(Debug)]
pub struct ProfileImport {
    path: String,
    candidates: Option<Vec<CandidateFacet>>,
    preview: bool,
    error: Option<String>,
}

impl ProfileImport {
    fn new() -> Self {
        Self {
            path: String::new(),
            candidates: None,
            preview: false,
            error: None,
        }
    }

    /// Path being edited or the path that was parsed.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Parsed candidates awaiting preview confirmation.
    #[must_use]
    pub fn candidates(&self) -> Option<&[CandidateFacet]> {
        self.candidates.as_deref()
    }

    #[must_use]
    pub fn is_preview(&self) -> bool {
        self.preview
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// The whole Companion: a store plus the navigation/snapshot state around it.
pub struct App {
    store: Store,
    data_dir: PathBuf,
    key_path: PathBuf,
    /// Store path on disk, used by the delete flow to wipe the local Alma.
    db_path: PathBuf,
    /// Human-readable path of the open store, shown as MCP "status".
    pub db_label: String,
    /// Active tab.
    pub tab: Tab,
    /// Snapshot of the full facet projection (sorted by dimension).
    pub facets: Vec<Facet>,
    /// Layer filter choices: `all` plus the layers actually present.
    pub layers: Vec<String>,
    /// Index into [`App::layers`].
    pub layer_idx: usize,
    /// Selection index into the currently filtered facets.
    pub selected: usize,
    /// Active overlay.
    pub overlay: Overlay,
    /// Status line text.
    pub status: String,
    /// Active grants snapshot.
    pub grants: Vec<Grant>,
    /// Access requests awaiting a decision.
    pub pending_requests: Vec<alma_core::store::access::AccessRequest>,
    /// Facet save proposals awaiting a human decision.
    pub pending_proposals: Vec<Proposal>,
    /// Recent audit events snapshot.
    pub audit: Vec<Event>,
    /// Rendered Reading block snapshot.
    pub reading: String,
    /// Set once the user asks to quit.
    pub should_quit: bool,
    /// Vertical scroll offset for scrollable panes (Reading, detail, help).
    pub scroll_offset: usize,
    /// Selection index into [`App::pending_requests`] on the Consent tab.
    pub consent_selected: usize,
    /// Selection index into [`App::pending_proposals`] on the Consent tab.
    pub proposal_selected: usize,
    /// Which Consent list the selection and y/n actions currently target.
    pub consent_focus: ConsentFocus,
    /// Index of the proposal shown in [`Overlay::ProposalDetail`], if any.
    proposal_detail_idx: Option<usize>,
    self_report: SelfReportForm,
    onboarding: Option<Onboarding>,
    profile_import: Option<ProfileImport>,
    /// Index of the request shown in [`Overlay::RequestDetail`], if any.
    request_detail_idx: Option<usize>,
    /// Onboarding progress for empty / early self states.
    pub checklist: OnboardingChecklist,
    server_command: PathBuf,
    /// Confirmation buffer for [`Overlay::DeleteConfirm`] (must equal `DELETE`).
    delete_input: String,
}

impl App {
    /// Opens (or creates) the store at `db_path` and builds the initial snapshot.
    pub fn open(db_path: &Path) -> Result<Self> {
        let store = Store::open(db_path)?;
        store.ensure_default_grant()?;
        let data_dir = db_path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let key_path = alma_support::keystore::key_path(db_path);
        let mut app = Self::from_store(store, data_dir, key_path)?;
        app.db_label = db_path.display().to_string();
        app.db_path = db_path.to_path_buf();
        Ok(app)
    }

    /// Builds an app around an already-open store. Used by [`App::open`] and by
    /// tests with an in-memory store.
    pub fn from_store(store: Store, data_dir: PathBuf, key_path: PathBuf) -> Result<Self> {
        let db_path = data_dir.join("alma.db");
        let mut app = Self {
            store,
            data_dir,
            key_path,
            db_path,
            db_label: String::new(),
            tab: Tab::Facets,
            facets: Vec::new(),
            layers: vec![ALL_LAYERS.to_string()],
            layer_idx: 0,
            selected: 0,
            overlay: Overlay::None,
            status: String::new(),
            grants: Vec::new(),
            pending_requests: Vec::new(),
            pending_proposals: Vec::new(),
            audit: Vec::new(),
            reading: String::new(),
            should_quit: false,
            scroll_offset: 0,
            consent_selected: 0,
            proposal_selected: 0,
            consent_focus: ConsentFocus::Requests,
            proposal_detail_idx: None,
            self_report: SelfReportForm::default(),
            onboarding: None,
            profile_import: None,
            request_detail_idx: None,
            checklist: OnboardingChecklist::default(),
            server_command: default_server_command(),
            delete_input: String::new(),
        };
        app.refresh()?;
        if app.facets.is_empty() {
            app.overlay = Overlay::Welcome;
            app.status = "Welcome — create your Alma profile".to_string();
        }
        Ok(app)
    }

    /// Onboarding checklist snapshot.
    #[must_use]
    pub fn checklist(&self) -> &OnboardingChecklist {
        &self.checklist
    }

    fn refresh_checklist(&mut self) {
        let home = std::env::var("HOME").ok().map(PathBuf::from);
        let cwd = std::env::current_dir().unwrap_or_else(|_| self.data_dir.clone());
        let db = PathBuf::from(&self.db_label);
        let workspace = cursor_config_path(McpConfigTarget::Workspace, home.as_deref(), &cwd);
        let global = cursor_config_path(McpConfigTarget::Global, home.as_deref(), &cwd);
        let workspace_ok = check_mcp_config(&workspace, &self.server_command, &db).is_healthy();
        let global_ok = check_mcp_config(&global, &self.server_command, &db).is_healthy();

        self.checklist = OnboardingChecklist {
            profile_created: !self.facets.is_empty(),
            hypotheses_reviewed: self.pending_count() == 0 && !self.facets.is_empty(),
            cursor_connected: workspace_ok || global_ok,
            agent_validated: self.audit.iter().any(|e| e.r#type == EventType::ViewServed),
        };
    }

    /// Reloads every snapshot from the store and clamps the selection.
    pub fn refresh(&mut self) -> Result<()> {
        let mut facets = self.store.read_facets(None)?;
        facets.sort_by(|a, b| a.dimension.cmp(&b.dimension));
        self.facets = facets;
        self.layers = self.layer_choices();
        if self.layer_idx >= self.layers.len() {
            self.layer_idx = 0;
        }
        self.grants = self.store.active_grants()?;
        self.pending_requests = self.store.pending_requests()?;
        self.pending_proposals = self.store.pending_proposals()?;
        self.audit = self.store.audit(AUDIT_LIMIT)?;
        self.reading = reading::render(&self.facets);
        self.clamp_selection();
        if self.consent_selected >= self.pending_requests.len() {
            self.consent_selected = self.pending_requests.len().saturating_sub(1);
        }
        if self.proposal_selected >= self.pending_proposals.len() {
            self.proposal_selected = self.pending_proposals.len().saturating_sub(1);
        }
        self.refresh_checklist();
        Ok(())
    }

    fn layer_choices(&self) -> Vec<String> {
        let mut present: Vec<String> = Vec::new();
        for facet in &self.facets {
            let layer = layer_of(&facet.dimension).to_string();
            if !present.contains(&layer) {
                present.push(layer);
            }
        }
        present.sort();
        let mut layers = vec![ALL_LAYERS.to_string()];
        layers.extend(present);
        layers
    }

    /// Facets visible under the active layer filter.
    #[must_use]
    pub fn filtered(&self) -> Vec<&Facet> {
        let layer = self.active_layer();
        self.facets
            .iter()
            .filter(|facet| layer == ALL_LAYERS || layer_of(&facet.dimension) == layer)
            .collect()
    }

    /// The active layer filter label.
    #[must_use]
    pub fn active_layer(&self) -> &str {
        self.layers
            .get(self.layer_idx)
            .map_or(ALL_LAYERS, String::as_str)
    }

    /// The facet under the cursor, if any.
    #[must_use]
    pub fn selected_facet(&self) -> Option<Facet> {
        self.filtered()
            .get(self.selected)
            .map(|facet| (*facet).clone())
    }

    /// Provenance of the selected facet, when one is selected.
    pub fn selected_explanation(&self) -> Option<alma_core::store::access::Explanation> {
        let facet = self.selected_facet()?;
        self.store.explain(&facet.dimension).ok()
    }

    fn clamp_selection(&mut self) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }

    /// In-progress self-report form (for rendering).
    #[must_use]
    pub fn self_report_form(&self) -> &SelfReportForm {
        &self.self_report
    }

    /// In-progress onboarding (for rendering).
    #[must_use]
    pub fn onboarding(&self) -> Option<&Onboarding> {
        self.onboarding.as_ref()
    }

    /// In-progress profile import (for rendering).
    #[must_use]
    pub fn profile_import(&self) -> Option<&ProfileImport> {
        self.profile_import.as_ref()
    }

    /// The pending request under the cursor on the Consent tab.
    #[must_use]
    pub fn selected_request(&self) -> Option<&alma_core::store::access::AccessRequest> {
        self.pending_requests.get(self.consent_selected)
    }

    /// The request shown in the detail overlay, if any.
    #[must_use]
    pub fn request_detail(&self) -> Option<&alma_core::store::access::AccessRequest> {
        self.request_detail_idx
            .and_then(|idx| self.pending_requests.get(idx))
    }

    /// The pending proposal under the cursor on the Consent tab.
    #[must_use]
    pub fn selected_proposal(&self) -> Option<&Proposal> {
        self.pending_proposals.get(self.proposal_selected)
    }

    /// The proposal shown in the detail overlay, if any.
    #[must_use]
    pub fn proposal_detail(&self) -> Option<&Proposal> {
        self.proposal_detail_idx
            .and_then(|idx| self.pending_proposals.get(idx))
    }

    /// Writes the canonical profile template next to the store for the person to fill in.
    pub fn write_profile_template(&self) -> Result<PathBuf> {
        let path = self.data_dir.join("alma-profile-template.md");
        std::fs::write(&path, profile_template())?;
        Ok(path)
    }

    /// Translates a key event into an intent, dispatched by the active overlay.
    pub fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        match &self.overlay {
            Overlay::None => self.handle_nav_key(key),
            Overlay::Welcome => self.handle_welcome_key(key),
            Overlay::Detail => self.handle_detail_key(key),
            Overlay::SelfReport => self.handle_self_report_key(key),
            Overlay::Onboarding => self.handle_onboarding_key(key),
            Overlay::ProfileImport => self.handle_profile_import_key(key),
            Overlay::RequestDetail => self.handle_request_detail_key(key),
            Overlay::ProposalDetail => self.handle_proposal_detail_key(key),
            Overlay::DeleteConfirm => self.handle_delete_confirm_key(key),
            Overlay::Message(_) => {
                self.overlay = Overlay::None;
                self.scroll_offset = 0;
                Ok(())
            }
        }
    }
    fn handle_welcome_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
            }
            KeyCode::Char('o' | '1') => {
                self.onboarding = Some(Onboarding::new());
                self.scroll_offset = 0;
                self.overlay = Overlay::Onboarding;
            }
            KeyCode::Char('i' | '2') => {
                self.profile_import = Some(ProfileImport::new());
                self.scroll_offset = 0;
                self.overlay = Overlay::ProfileImport;
            }
            KeyCode::Char('t' | '3') => {
                let path = self.write_profile_template()?;
                self.overlay = Overlay::Message(format!(
                    "Template written to {} — fill it in, then import with 'i'",
                    path.display()
                ));
            }
            KeyCode::Char('a') => {
                self.self_report = SelfReportForm::default();
                self.overlay = Overlay::SelfReport;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_nav_key(&mut self, key: KeyEvent) -> Result<()> {
        if is_quit(key) {
            self.should_quit = true;
            return Ok(());
        }
        match key.code {
            KeyCode::Tab | KeyCode::Right => {
                self.tab = self.tab.next();
                self.scroll_offset = 0;
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.tab = self.tab.prev();
                self.scroll_offset = 0;
            }
            KeyCode::Char('r') => self.refresh()?,
            _ => self.handle_tab_key(key)?,
        }
        Ok(())
    }

    fn handle_tab_key(&mut self, key: KeyEvent) -> Result<()> {
        match self.tab {
            Tab::Facets => self.handle_facets_key(key)?,
            Tab::Reading => self.handle_reading_key(key)?,
            Tab::Consent => self.handle_consent_key(key)?,
            Tab::Help => self.handle_help_key(key)?,
        }
        Ok(())
    }

    fn handle_reading_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('e') => self.export_reading()?,
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            _ => {}
        }
        Ok(())
    }

    fn handle_help_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Char('D') => self.open_delete_confirm(),
            _ => {}
        }
        Ok(())
    }

    /// Opens the strong-confirmation gate for deleting the local Alma.
    fn open_delete_confirm(&mut self) {
        self.delete_input.clear();
        self.scroll_offset = 0;
        self.overlay = Overlay::DeleteConfirm;
    }

    /// Live confirmation buffer for the delete overlay (for rendering).
    #[must_use]
    pub fn delete_input(&self) -> &str {
        &self.delete_input
    }

    fn handle_delete_confirm_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.delete_input.clear();
                self.overlay = Overlay::None;
                self.status = "delete cancelled".to_string();
            }
            KeyCode::Enter => {
                if self.delete_input.trim() == "DELETE" {
                    self.confirm_delete()?;
                } else {
                    self.status = "type DELETE to confirm".to_string();
                }
            }
            KeyCode::Backspace => {
                self.delete_input.pop();
            }
            KeyCode::Char(c) => self.delete_input.push(c),
            _ => {}
        }
        Ok(())
    }

    /// Wipes the local Alma (store, sidecars, keys) and quits so the next launch
    /// reopens a fresh self. The store handle is intentionally abandoned rather
    /// than reused after its backing files are gone.
    fn confirm_delete(&mut self) -> Result<()> {
        let outcome = reset::delete_self(&self.db_path, DeleteOptions::default())?;
        self.delete_input.clear();
        self.overlay = Overlay::None;
        self.should_quit = true;
        self.status = format!(
            "deleted {} item(s) — restart to begin fresh",
            outcome.removed.len()
        );
        Ok(())
    }

    fn handle_consent_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('x') => self.export_self()?,
            KeyCode::Char(' ') => self.toggle_consent_focus(),
            KeyCode::Down | KeyCode::Char('j') => self.move_consent_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_consent_selection(-1),
            KeyCode::Enter => self.open_consent_detail(),
            KeyCode::Char('y') => self.approve_consent_selection()?,
            KeyCode::Char('n') => self.deny_consent_selection()?,
            _ => {}
        }
        Ok(())
    }

    /// Switches the Consent tab between the requests and proposals lists.
    pub fn toggle_consent_focus(&mut self) {
        self.consent_focus = match self.consent_focus {
            ConsentFocus::Requests => ConsentFocus::Proposals,
            ConsentFocus::Proposals => ConsentFocus::Requests,
        };
    }

    fn open_consent_detail(&mut self) {
        match self.consent_focus {
            ConsentFocus::Requests => {
                if self.selected_request().is_some() {
                    self.request_detail_idx = Some(self.consent_selected);
                    self.scroll_offset = 0;
                    self.overlay = Overlay::RequestDetail;
                }
            }
            ConsentFocus::Proposals => {
                if self.selected_proposal().is_some() {
                    self.proposal_detail_idx = Some(self.proposal_selected);
                    self.scroll_offset = 0;
                    self.overlay = Overlay::ProposalDetail;
                }
            }
        }
    }

    fn approve_consent_selection(&mut self) -> Result<()> {
        match self.consent_focus {
            ConsentFocus::Requests => self.approve_selected_request(),
            ConsentFocus::Proposals => self.approve_selected_proposal(),
        }
    }

    fn deny_consent_selection(&mut self) -> Result<()> {
        match self.consent_focus {
            ConsentFocus::Requests => self.deny_selected_request(),
            ConsentFocus::Proposals => self.deny_selected_proposal(),
        }
    }

    fn handle_facets_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Char('f') => self.cycle_layer(),
            KeyCode::Enter => {
                if self.selected_facet().is_some() {
                    self.overlay = Overlay::Detail;
                }
            }
            KeyCode::Char('a') => {
                self.self_report = SelfReportForm::default();
                self.overlay = Overlay::SelfReport;
            }
            KeyCode::Char('o') => {
                self.onboarding = Some(Onboarding::new());
                self.scroll_offset = 0;
                self.overlay = Overlay::Onboarding;
            }
            KeyCode::Char('i') => {
                self.profile_import = Some(ProfileImport::new());
                self.scroll_offset = 0;
                self.overlay = Overlay::ProfileImport;
            }
            KeyCode::Char('t') => {
                let path = self.write_profile_template()?;
                self.overlay = Overlay::Message(format!(
                    "Template written to {} — fill it in and import with 'i'",
                    path.display()
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// Moves the focused Consent-tab list selection by `delta`, clamped.
    pub fn move_consent_selection(&mut self, delta: i64) {
        match self.consent_focus {
            ConsentFocus::Requests => {
                self.consent_selected =
                    clamp_selection(self.consent_selected, delta, self.pending_requests.len());
            }
            ConsentFocus::Proposals => {
                self.proposal_selected =
                    clamp_selection(self.proposal_selected, delta, self.pending_proposals.len());
            }
        }
    }

    fn scroll_by(&mut self, delta: i64) {
        let next = (self.scroll_offset as i64 + delta).max(0);
        self.scroll_offset = next as usize;
    }

    /// Moves the facet selection by `delta`, clamped to the filtered range.
    pub fn move_selection(&mut self, delta: i64) {
        let len = self.filtered().len();
        if len == 0 {
            return;
        }
        let next = (self.selected as i64 + delta).clamp(0, len as i64 - 1);
        self.selected = next as usize;
    }

    /// Advances the layer filter and resets the selection to the top.
    pub fn cycle_layer(&mut self) {
        if self.layers.is_empty() {
            return;
        }
        self.layer_idx = (self.layer_idx + 1) % self.layers.len();
        self.selected = 0;
    }

    fn handle_detail_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(facet) = self.selected_facet() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        let is_hypothesis = matches!(facet.status, Status::Hypothesis);
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.overlay = Overlay::None;
                self.scroll_offset = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Char('y') if is_hypothesis => {
                self.answer_hypothesis(&facet.dimension, true)?;
            }
            KeyCode::Char('n') if is_hypothesis => {
                self.answer_hypothesis(&facet.dimension, false)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn answer_hypothesis(&mut self, dimension: &str, accept: bool) -> Result<()> {
        self.store.confirm(dimension, accept)?;
        self.refresh()?;
        let verb = if accept { "confirmed" } else { "rejected" };
        self.status = format!("{verb} {dimension}");
        self.overlay = Overlay::None;
        Ok(())
    }

    fn handle_self_report_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Tab => self.self_report.editing_value = !self.self_report.editing_value,
            KeyCode::Char('p') if !self.self_report.editing_value => {
                self.cycle_self_report_preset();
            }
            KeyCode::Enter => self.commit_self_report()?,
            KeyCode::Backspace => {
                active_field(&mut self.self_report).pop();
            }
            KeyCode::Char(c) => active_field(&mut self.self_report).push(c),
            _ => {}
        }
        Ok(())
    }

    fn cycle_self_report_preset(&mut self) {
        let (dimension, hint) = SELF_REPORT_PRESETS[self.self_report.preset_idx];
        self.self_report.dimension = dimension.to_string();
        if self.self_report.value.is_empty() {
            self.self_report.value = format!("e.g. {hint}");
        }
        self.self_report.preset_idx = (self.self_report.preset_idx + 1) % SELF_REPORT_PRESETS.len();
    }

    fn commit_self_report(&mut self) -> Result<()> {
        let dimension = self.self_report.dimension.trim().to_string();
        let value = self.self_report.value.trim().to_string();
        if dimension.is_empty() || value.is_empty() {
            self.status = "dimension and value are both required".to_string();
            return Ok(());
        }
        if let Err(reason) = validate_dimension(&dimension) {
            self.status = reason;
            return Ok(());
        }
        self.store.record_facet(&dimension, Value::String(value))?;
        self.refresh()?;
        self.select_dimension(&dimension);
        self.status = format!("recorded {dimension}");
        self.overlay = Overlay::None;
        Ok(())
    }

    fn select_dimension(&mut self, dimension: &str) {
        if let Some(index) = self
            .filtered()
            .iter()
            .position(|facet| facet.dimension == dimension)
        {
            self.selected = index;
        }
    }

    fn handle_onboarding_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(onboarding) = self.onboarding.as_mut() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        if onboarding.choosing_track {
            return self.handle_onboarding_track_key(key);
        }
        if onboarding.preview {
            return self.handle_onboarding_preview_key(key);
        }
        match key.code {
            KeyCode::Esc => {
                self.onboarding = None;
                self.overlay = if self.facets.is_empty() {
                    Overlay::Welcome
                } else {
                    Overlay::None
                };
            }
            KeyCode::Backspace if onboarding.input.is_empty() => onboarding.go_back(),
            KeyCode::Enter => onboarding.record_and_advance(),
            KeyCode::Backspace => {
                onboarding.input.pop();
            }
            KeyCode::Char(c) => onboarding.input.push(c),
            _ => {}
        }
        Ok(())
    }

    fn handle_onboarding_track_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(onboarding) = self.onboarding.as_mut() else {
            return Ok(());
        };
        match key.code {
            KeyCode::Esc => {
                self.onboarding = None;
                self.overlay = Overlay::Welcome;
            }
            KeyCode::Char('f' | '1') => {
                onboarding.select_track(OnboardingTrack::Fast);
            }
            KeyCode::Char('c' | '2') => {
                onboarding.select_track(OnboardingTrack::Full);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_onboarding_preview_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => self.commit_onboarding()?,
            KeyCode::Esc | KeyCode::Char('n') => {
                self.onboarding = None;
                self.overlay = if self.facets.is_empty() {
                    Overlay::Welcome
                } else {
                    Overlay::None
                };
            }
            KeyCode::Backspace => {
                if let Some(onboarding) = self.onboarding.as_mut() {
                    onboarding.go_back();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn commit_onboarding(&mut self) -> Result<()> {
        let answers = self
            .onboarding
            .take()
            .map(|onboarding| onboarding.answers)
            .unwrap_or_default();
        let count = answers.len();
        for (dimension, value) in answers {
            self.store.record_facet(&dimension, Value::String(value))?;
        }
        self.refresh()?;
        self.status = format!("onboarding recorded {count} facets");
        self.overlay = Overlay::Message(
            "Profile saved. Run `alma connect cursor --apply` (or `alma setup cursor`) to wire Cursor, then reload MCP.".to_string(),
        );
        Ok(())
    }

    fn handle_profile_import_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(import) = self.profile_import.as_mut() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        if import.preview {
            return self.handle_profile_preview_key(key);
        }
        match key.code {
            KeyCode::Esc => {
                self.profile_import = None;
                self.overlay = Overlay::None;
            }
            KeyCode::Enter => self.try_parse_profile()?,
            KeyCode::Backspace => {
                import.path.pop();
                import.error = None;
            }
            KeyCode::Char(c) => {
                import.path.push(c);
                import.error = None;
            }
            _ => {}
        }
        Ok(())
    }

    fn try_parse_profile(&mut self) -> Result<()> {
        let path = self
            .profile_import
            .as_ref()
            .map(|import| import.path.trim().to_string())
            .unwrap_or_default();
        if path.is_empty() {
            if let Some(import) = self.profile_import.as_mut() {
                import.error = Some("path is required".to_string());
            }
            return Ok(());
        }
        let resolved = resolve_profile_path(&self.data_dir, &path);
        let markdown = match std::fs::read_to_string(&resolved) {
            Ok(content) => content,
            Err(err) => {
                if let Some(import) = self.profile_import.as_mut() {
                    import.error = Some(format!("cannot read {}: {err}", resolved.display()));
                }
                return Ok(());
            }
        };
        match parse_profile(&markdown) {
            Ok(candidates) => {
                if let Some(import) = self.profile_import.as_mut() {
                    import.path = resolved.display().to_string();
                    import.candidates = Some(candidates);
                    import.preview = true;
                    import.error = None;
                }
                self.scroll_offset = 0;
            }
            Err(err) => {
                if let Some(import) = self.profile_import.as_mut() {
                    import.error = Some(err.to_string());
                }
            }
        }
        Ok(())
    }

    fn handle_profile_preview_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => self.commit_profile_import()?,
            KeyCode::Esc | KeyCode::Char('n') => {
                self.profile_import = None;
                self.overlay = Overlay::None;
                self.scroll_offset = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            _ => {}
        }
        Ok(())
    }

    fn commit_profile_import(&mut self) -> Result<()> {
        let candidates = self
            .profile_import
            .take()
            .and_then(|import| import.candidates)
            .unwrap_or_default();
        let count = candidates.len();
        self.store.cold_start_from(&candidates)?;
        self.refresh()?;
        self.status = format!("imported {count} profile facets as hypotheses");
        self.overlay = Overlay::None;
        self.scroll_offset = 0;
        Ok(())
    }

    fn handle_request_detail_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.request_detail_idx = None;
                self.overlay = Overlay::None;
                self.scroll_offset = 0;
            }
            KeyCode::Char('y') => self.approve_detail_request()?,
            KeyCode::Char('n') => self.deny_detail_request()?,
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            _ => {}
        }
        Ok(())
    }

    fn approve_selected_request(&mut self) -> Result<()> {
        let Some(request) = self.selected_request() else {
            self.status = "no pending request selected".to_string();
            return Ok(());
        };
        let id = request.request_id.clone();
        self.store.approve_request(&id)?;
        self.refresh()?;
        self.status = format!("approved {id}");
        Ok(())
    }

    fn deny_selected_request(&mut self) -> Result<()> {
        let Some(request) = self.selected_request() else {
            self.status = "no pending request selected".to_string();
            return Ok(());
        };
        let id = request.request_id.clone();
        self.store.deny_request(&id)?;
        self.refresh()?;
        self.status = format!("denied {id}");
        Ok(())
    }

    fn approve_detail_request(&mut self) -> Result<()> {
        let Some(request) = self.request_detail() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        let id = request.request_id.clone();
        self.store.approve_request(&id)?;
        self.refresh()?;
        self.request_detail_idx = None;
        self.overlay = Overlay::None;
        self.status = format!("approved {id}");
        Ok(())
    }

    fn deny_detail_request(&mut self) -> Result<()> {
        let Some(request) = self.request_detail() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        let id = request.request_id.clone();
        self.store.deny_request(&id)?;
        self.refresh()?;
        self.request_detail_idx = None;
        self.overlay = Overlay::None;
        self.status = format!("denied {id}");
        Ok(())
    }

    fn handle_proposal_detail_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.proposal_detail_idx = None;
                self.overlay = Overlay::None;
                self.scroll_offset = 0;
            }
            KeyCode::Char('y') => self.approve_detail_proposal()?,
            KeyCode::Char('n') => self.deny_detail_proposal()?,
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            _ => {}
        }
        Ok(())
    }

    /// Approves the selected proposal and surfaces the minted approval token so
    /// the person can hand it to the agent to redeem.
    fn approve_selected_proposal(&mut self) -> Result<()> {
        let Some(proposal) = self.selected_proposal() else {
            self.status = "no pending proposal selected".to_string();
            return Ok(());
        };
        let id = proposal.proposal_id.clone();
        self.approve_proposal_by_id(&id)
    }

    fn deny_selected_proposal(&mut self) -> Result<()> {
        let Some(proposal) = self.selected_proposal() else {
            self.status = "no pending proposal selected".to_string();
            return Ok(());
        };
        let id = proposal.proposal_id.clone();
        self.store.deny_proposal(&id)?;
        self.refresh()?;
        self.status = format!("denied proposal {id}");
        Ok(())
    }

    fn approve_detail_proposal(&mut self) -> Result<()> {
        let Some(proposal) = self.proposal_detail() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        let id = proposal.proposal_id.clone();
        self.proposal_detail_idx = None;
        self.approve_proposal_by_id(&id)
    }

    fn deny_detail_proposal(&mut self) -> Result<()> {
        let Some(proposal) = self.proposal_detail() else {
            self.overlay = Overlay::None;
            return Ok(());
        };
        let id = proposal.proposal_id.clone();
        self.store.deny_proposal(&id)?;
        self.refresh()?;
        self.proposal_detail_idx = None;
        self.overlay = Overlay::None;
        self.status = format!("denied proposal {id}");
        Ok(())
    }

    fn approve_proposal_by_id(&mut self, proposal_id: &str) -> Result<()> {
        let token = self.store.approve_proposal(proposal_id)?;
        self.refresh()?;
        self.status = format!("approved proposal {proposal_id}");
        self.overlay = Overlay::Message(format!(
            "Approved {proposal_id}. Approval token (give to the agent to redeem):\n\n{token}"
        ));
        Ok(())
    }

    /// Writes the current Reading block to `<data_dir>/alma-reading.md`.
    pub fn export_reading(&mut self) -> Result<()> {
        let path = self.data_dir.join(READING_FILE);
        self.write_reading_to(&path)?;
        self.overlay = Overlay::Message(format!("Reading written to {}", path.display()));
        Ok(())
    }

    /// Writes the Reading block to an explicit path (testable seam).
    pub fn write_reading_to(&self, path: &Path) -> Result<()> {
        std::fs::write(path, &self.reading)?;
        Ok(())
    }

    /// Exports a signed Alma bundle to `<data_dir>/alma-export.jws` using the local key.
    pub fn export_self(&mut self) -> Result<()> {
        let key = alma_support::keystore::load_or_create_key(&self.key_path)?;
        let path = self.data_dir.join(EXPORT_FILE);
        let count = self.export_self_to(&key, &path)?;
        self.overlay = Overlay::Message(format!("Exported {count} events to {}", path.display()));
        Ok(())
    }

    /// Signs and writes the export to an explicit path (testable seam).
    pub fn export_self_to(&self, key: &alma_core::SelfKey, path: &Path) -> Result<usize> {
        let events = self.store.list_ordered()?;
        let subject = alma_support::keystore::subject_id(&self.store)?;
        let envelope = export_self(&events, &subject, key, Utc::now())?;
        std::fs::write(path, envelope)?;
        Ok(events.len())
    }

    /// Number of facets still awaiting confirmation (for the status line).
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.facets
            .iter()
            .filter(|facet| matches!(facet.status, Status::Hypothesis))
            .count()
    }
}

fn default_server_command() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("alma-server")))
        .unwrap_or_else(|| PathBuf::from("alma-server"))
}

/// Clamps a moved list selection to `[0, len)`, returning 0 for an empty list.
fn clamp_selection(current: usize, delta: i64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (current as i64 + delta).clamp(0, len as i64 - 1) as usize
}

fn active_field(form: &mut SelfReportForm) -> &mut String {
    if form.editing_value {
        &mut form.value
    } else {
        &mut form.dimension
    }
}

fn is_quit(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// Resolves a profile path relative to the store directory when not absolute.
#[must_use]
pub fn resolve_profile_path(data_dir: &Path, path: &str) -> PathBuf {
    let candidate = PathBuf::from(path);
    if candidate.is_absolute() {
        return candidate;
    }
    data_dir.join(path)
}

#[cfg(test)]
mod tests;
