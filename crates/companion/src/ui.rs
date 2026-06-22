//! `ratatui` rendering for the Companion. Kept thin: it reads [`App`] snapshots
//! and never mutates state, so all behaviour stays in [`crate::app`].

use alma_core::model::{Facet, Status};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::Frame;
use serde_json::Value;

use crate::app::{App, ConsentFocus, Overlay, Tab, SELF_REPORT_PRESETS};

/// Top-level draw entry: tab bar, the active tab body, a status line, then any
/// modal overlay on top.
pub fn draw(frame: &mut Frame, app: &App) {
    let chunks = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(frame.area());

    draw_tabs(frame, chunks[0], app);
    match app.tab {
        Tab::Facets => draw_facets(frame, chunks[1], app),
        Tab::Reading => draw_reading(frame, chunks[1], app),
        Tab::Consent => draw_consent(frame, chunks[1], app),
        Tab::Help => draw_help(frame, chunks[1], app),
    }
    draw_status(frame, chunks[2], app);
    draw_overlay(frame, app);
}

fn draw_tabs(frame: &mut Frame, area: Rect, app: &App) {
    let titles: Vec<Line> = Tab::ORDER
        .iter()
        .map(|tab| Line::from(tab.title()))
        .collect();
    let selected = Tab::ORDER
        .iter()
        .position(|tab| *tab == app.tab)
        .unwrap_or(0);
    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Alma Companion "),
        )
        .select(selected)
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, area);
}

fn draw_status(frame: &mut Frame, area: Rect, app: &App) {
    let hint = match app.tab {
        Tab::Facets => {
            "↑/↓ move · enter detail · f filter · a add · i import · o onboard · t template · q quit"
        }
        Tab::Reading => "e export · ↑/↓ scroll · tab switch · q quit",
        Tab::Consent => {
            "space switch list · ↑/↓ select · enter detail · y approve · n deny · x export · q quit"
        }
        Tab::Help => "↑/↓ scroll · tab switch · q quit",
    };
    let text = if app.status.is_empty() {
        hint.to_string()
    } else {
        format!("{}  ·  {hint}", app.status)
    };
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

fn draw_facets(frame: &mut Frame, area: Rect, app: &App) {
    let rows =
        Layout::horizontal([Constraint::Percentage(72), Constraint::Percentage(28)]).split(area);
    draw_facets_list(frame, rows[0], app);
    draw_checklist(frame, rows[1], app);
}

fn draw_facets_list(frame: &mut Frame, area: Rect, app: &App) {
    let facets = app.filtered();
    let title = format!(
        " Facets [{}] · {} shown · {} pending ",
        app.active_layer(),
        facets.len(),
        app.pending_count()
    );
    if facets.is_empty() {
        let empty =
            Paragraph::new("No facets yet. Press 'o' for guided onboarding or 'a' to add one.")
                .block(Block::default().borders(Borders::ALL).title(title))
                .wrap(Wrap { trim: true });
        frame.render_widget(empty, area);
        return;
    }

    let items: Vec<ListItem> = facets.iter().map(|facet| facet_item(facet)).collect();
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol("▶ ");
    let mut state = ListState::default();
    state.select(Some(app.selected));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_checklist(frame: &mut Frame, area: Rect, app: &App) {
    let c = app.checklist();
    let mark = |done: bool| if done { "✓" } else { "○" };
    let lines = vec![
        Line::from(Span::styled(
            "Onboarding",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!("{} Profile created", mark(c.profile_created))),
        Line::from(format!(
            "{} Hypotheses reviewed",
            mark(c.hypotheses_reviewed)
        )),
        Line::from(format!("{} Cursor connected", mark(c.cursor_connected))),
        Line::from(format!("{} Agent read self", mark(c.agent_validated))),
        Line::from(""),
        Line::from(Span::styled(
            "Run: alma setup cursor",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Checklist "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn facet_item(facet: &Facet) -> ListItem {
    let (marker, color) = status_style(facet.status);
    let dimension = format!("{:<26}", facet.dimension);
    let summary = truncate(&scalar_summary(&facet.value), 36);
    let meta = format!(
        "{} {:>3.0}%",
        status_word(facet.status),
        facet.confidence * 100.0
    );
    ListItem::new(Line::from(vec![
        Span::styled(format!("{marker} "), Style::default().fg(color)),
        Span::raw(dimension),
        Span::raw(summary),
        Span::raw("  "),
        Span::styled(meta, Style::default().fg(color)),
    ]))
}

fn draw_reading(frame: &mut Frame, area: Rect, app: &App) {
    let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(3)]).split(area);
    let paragraph = Paragraph::new(app.reading.as_str())
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Reading preview (press 'e' to write alma-reading.md) "),
        )
        .wrap(Wrap { trim: false })
        .scroll((0, app.scroll_offset as u16));
    frame.render_widget(paragraph, rows[0]);

    let footer = vec![
        Line::from(format!("Store (ALMA_DB): {}", app.db_label)),
        Line::from(Span::styled(
            "Quick start: `alma setup cursor` wires MCP and validates alma_get_reading.",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(footer).block(Block::default().borders(Borders::ALL).title(" Connect ")),
        rows[1],
    );
}

fn draw_consent(frame: &mut Frame, area: Rect, app: &App) {
    let columns = Layout::horizontal([
        Constraint::Percentage(38),
        Constraint::Percentage(32),
        Constraint::Percentage(30),
    ])
    .split(area);

    let requests_focused = app.consent_focus == ConsentFocus::Requests;
    let mut grant_lines: Vec<Line> = if app.grants.is_empty() {
        vec![Line::from("No active grants.")]
    } else {
        app.grants
            .iter()
            .map(|grant| Line::from(format!("{} — {}", grant.grant_id, grant.purpose)))
            .collect()
    };
    grant_lines.push(Line::from(""));
    grant_lines.push(Line::from(Span::styled(
        format!("Pending access requests: {}", app.pending_requests.len()),
        Style::default().fg(Color::DarkGray),
    )));
    for (index, request) in app.pending_requests.iter().enumerate() {
        let selected = requests_focused && index == app.consent_selected;
        grant_lines.push(selectable_line(
            selected,
            format!("{} — {}", request.request_id, request.purpose),
        ));
    }
    frame.render_widget(
        Paragraph::new(grant_lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(focus_title(" Grants & requests ", requests_focused)),
            )
            .wrap(Wrap { trim: true }),
        columns[0],
    );

    draw_proposals(frame, columns[1], app);

    let audit_lines: Vec<Line> = if app.audit.is_empty() {
        vec![Line::from("No reads served yet.")]
    } else {
        app.audit
            .iter()
            .rev()
            .map(|event| Line::from(format!("{}  {}", event.at, event_type_label(event.r#type))))
            .collect()
    };
    frame.render_widget(
        Paragraph::new(audit_lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Recent reads · press 'x' to export signed self "),
            )
            .wrap(Wrap { trim: true }),
        columns[2],
    );
}

fn draw_proposals(frame: &mut Frame, area: Rect, app: &App) {
    let focused = app.consent_focus == ConsentFocus::Proposals;
    let mut lines: Vec<Line> = vec![Line::from(Span::styled(
        format!("Pending save proposals: {}", app.pending_proposals.len()),
        Style::default().fg(Color::DarkGray),
    ))];
    if app.pending_proposals.is_empty() {
        lines.push(Line::from("None — agents propose, you approve here."));
    }
    for (index, proposal) in app.pending_proposals.iter().enumerate() {
        let selected = focused && index == app.proposal_selected;
        lines.push(selectable_line(
            selected,
            format!(
                "{} → {}",
                proposal.dimension,
                truncate(&scalar_summary(&proposal.value), 24)
            ),
        ));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(focus_title(" Save proposals ", focused)),
            )
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn selectable_line(selected: bool, text: String) -> Line<'static> {
    let marker = if selected { "▶ " } else { "  " };
    let style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    Line::from(vec![Span::raw(marker), Span::styled(text, style)])
}

fn focus_title(title: &str, focused: bool) -> String {
    if focused {
        format!("[{}]", title.trim())
    } else {
        title.to_string()
    }
}

fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![
        Line::from(Span::styled(
            "Alma Companion — local-first self model",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("Facets   review, filter, add and correct your self model"),
        Line::from("Reading  preview/export the block you paste into an agent"),
        Line::from("Consent  grants, recent reads, and signed export"),
        Line::from(""),
        Line::from(Span::styled(
            "Keys",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from("  tab / shift-tab   switch sections"),
        Line::from("  ↑ ↓ / k j         move selection"),
        Line::from("  enter             open facet detail"),
        Line::from("  f                 cycle layer filter"),
        Line::from("  a                 add / correct a facet (self-report)"),
        Line::from("  i                 import a filled profile Markdown"),
        Line::from("  t                 write alma-profile-template.md"),
        Line::from("  o                 guided onboarding (fast or full)"),
        Line::from("  y / n             confirm / reject a hypothesis (in detail)"),
        Line::from("  y / n (Consent)   approve / deny a pending request"),
        Line::from("  D (Help)          delete your Alma (type DELETE to confirm)"),
        Line::from("  q / esc           quit"),
        Line::from(""),
        Line::from(Span::styled(
            "Saving preferences",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from("  Companion facet record (a) writes alma_report events immediately."),
        Line::from("  Agents should call alma_propose_facet, ask you, then alma_record_facet."),
        Line::from("  Weak patterns → observe; strong evidence → record_behavior."),
        Line::from(""),
        Line::from(Span::styled(
            "Common craft/prefs dimensions",
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ];
    for (dimension, hint) in SELF_REPORT_PRESETS {
        lines.push(Line::from(format!("  {dimension} — {hint}")));
    }
    lines.extend([
        Line::from(""),
        Line::from(format!("Canonical layers: {}", app.layers.join(", "))),
        Line::from("Everything you change is an append-only event; nothing is overwritten."),
    ]);
    lines.push(Line::from(""));
    lines.push(Line::from(format!("Store (ALMA_DB): {}", app.db_label)));
    lines.push(Line::from(Span::styled(
        "Quick start: `alma setup cursor` (or `alma connect cursor --apply --global`).",
        Style::default().fg(Color::DarkGray),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Help "))
            .wrap(Wrap { trim: true })
            .scroll((0, app.scroll_offset as u16)),
        area,
    );
}

fn draw_overlay(frame: &mut Frame, app: &App) {
    match &app.overlay {
        Overlay::None => {}
        Overlay::Welcome => draw_welcome(frame),
        Overlay::Detail => draw_detail(frame, app),
        Overlay::SelfReport => draw_self_report(frame, app),
        Overlay::Onboarding => draw_onboarding(frame, app),
        Overlay::ProfileImport => draw_profile_import(frame, app),
        Overlay::RequestDetail => draw_request_detail(frame, app),
        Overlay::ProposalDetail => draw_proposal_detail(frame, app),
        Overlay::DeleteConfirm => draw_delete_confirm(frame, app),
        Overlay::Message(text) => draw_message(frame, text),
    }
}

fn draw_delete_confirm(frame: &mut Frame, app: &App) {
    let area = centered_rect(70, 50, frame.area());
    frame.render_widget(Clear, area);
    let lines = vec![
        Line::from(Span::styled(
            "Delete your Alma?",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("This permanently erases all facets, grants, proposals, audit"),
        Line::from("events, and your signing key. This cannot be undone."),
        Line::from(""),
        kv("Store", app.db_label.clone()),
        Line::from(Span::styled(
            "Stop any running alma-server / MCP host first.",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(
            "Tip: press 'x' on Consent to export a signed backup first.",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
        field_line("Type DELETE", app.delete_input(), true),
        Line::from(""),
        Line::from(Span::styled(
            "enter confirm · esc cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Delete Alma "),
            )
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_detail(frame: &mut Frame, app: &App) {
    let Some(facet) = app.selected_facet() else {
        return;
    };
    let area = centered_rect(70, 60, frame.area());
    frame.render_widget(Clear, area);

    let mut lines = vec![
        kv("Dimension", facet.dimension.clone()),
        kv("Value", full_value(&facet.value)),
        kv("Status", status_word(facet.status).to_string()),
        kv("Confidence", format!("{:.0}%", facet.confidence * 100.0)),
        kv("Evidence mass", format!("{:.2}", facet.evidence_mass)),
    ];
    if let Some(alt) = &facet.alternative {
        lines.push(kv("Competing", full_value(&alt.value)));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Provenance",
        Style::default().add_modifier(Modifier::BOLD),
    )));
    match app.selected_explanation() {
        Some(explanation) if !explanation.provenance.is_empty() => {
            for entry in explanation.provenance {
                lines.push(Line::from(format!(
                    "  {:<18} {} signal(s), weight {:.2}",
                    entry.source, entry.signals, entry.weight
                )));
            }
        }
        _ => lines.push(Line::from("  (no recorded evidence)")),
    }
    lines.push(Line::from(""));
    let footer = if matches!(facet.status, Status::Hypothesis) {
        "y confirm · n reject · esc close"
    } else {
        "esc close"
    };
    lines.push(Line::from(Span::styled(
        footer,
        Style::default().fg(Color::DarkGray),
    )));

    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Facet detail "),
            )
            .wrap(Wrap { trim: true })
            .scroll((0, app.scroll_offset as u16)),
        area,
    );
}

fn draw_self_report(frame: &mut Frame, app: &App) {
    let area = centered_rect(60, 40, frame.area());
    frame.render_widget(Clear, area);
    let form = app.self_report_form();
    let preset_hint = SELF_REPORT_PRESETS
        .get(form.preset_idx)
        .map(|(dim, hint)| format!("preset {dim}: {hint}"))
        .unwrap_or_else(|| "p cycle craft/prefs presets".to_string());
    let lines = vec![
        Line::from("Add or correct a facet. It is recorded as a self-report event."),
        Line::from("Agents use alma_propose_facet → ask you → alma_record_facet after approval."),
        Line::from(""),
        field_line("Dimension", &form.dimension, !form.editing_value),
        field_line("Value", &form.value, form.editing_value),
        Line::from(Span::styled(
            preset_hint,
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "tab switch field · p preset · enter save · esc cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Self-report "),
            )
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_welcome(frame: &mut Frame) {
    let area = centered_rect(70, 50, frame.area());
    frame.render_widget(Clear, area);
    let lines = vec![
        Line::from(Span::styled(
            "Create your Alma",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("Alma remembers how you work so agents adapt to you."),
        Line::from(""),
        Line::from("1 / o  Guided questions (fast or full)"),
        Line::from("2 / i  Import a filled profile Markdown"),
        Line::from("3 / t  Write profile template to edit offline"),
        Line::from("a      Add a single preference now"),
        Line::from(""),
        Line::from(Span::styled(
            "After saving: run `alma setup cursor` to connect your agent.",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(
            "esc close",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Welcome "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_onboarding(frame: &mut Frame, app: &App) {
    let Some(onboarding) = app.onboarding() else {
        return;
    };
    let area = centered_rect(70, 55, frame.area());
    frame.render_widget(Clear, area);

    let lines = if onboarding.is_choosing_track() {
        onboarding_track_lines()
    } else if onboarding.is_preview() {
        onboarding_preview_lines(onboarding.answers())
    } else {
        onboarding_question_lines(onboarding)
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Guided onboarding "),
            )
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_profile_import(frame: &mut Frame, app: &App) {
    let Some(import) = app.profile_import() else {
        return;
    };
    let area = centered_rect(75, 60, frame.area());
    frame.render_widget(Clear, area);

    let lines = if import.is_preview() {
        profile_preview_lines(import.candidates().unwrap_or(&[]))
    } else {
        profile_path_lines(import)
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Import profile Markdown "),
            )
            .wrap(Wrap { trim: true })
            .scroll((0, app.scroll_offset as u16)),
        area,
    );
}

fn profile_path_lines(import: &crate::app::ProfileImport) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from("Path to a filled profile (## dimension headings)."),
        Line::from(""),
        field_line("Path", import.path(), true),
    ];
    if let Some(error) = import.error() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.to_string(),
            Style::default().fg(Color::Red),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "enter parse · esc cancel",
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

fn profile_preview_lines(
    candidates: &[alma_core::cold_start::CandidateFacet],
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Review {} facet(s) as hypotheses", candidates.len()),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Imported facets start as hypotheses until you confirm them.",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
    ];
    for candidate in candidates {
        lines.push(Line::from(format!(
            "  {}: {}",
            candidate.dimension,
            truncate(&scalar_summary(&candidate.value), 48)
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "y import · n/esc discard · ↑/↓ scroll",
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

fn draw_request_detail(frame: &mut Frame, app: &App) {
    let Some(request) = app.request_detail() else {
        return;
    };
    let area = centered_rect(70, 55, frame.area());
    frame.render_widget(Clear, area);

    let mut lines = vec![
        kv("Request", request.request_id.clone()),
        kv("Purpose", request.purpose.clone()),
        kv("Scopes", request.scopes.join(", ")),
    ];
    if let Some(ttl) = request.ttl_days {
        lines.push(kv("TTL days", ttl.to_string()));
    }
    if let Some(note) = &request.note {
        lines.push(kv("Note", note.clone()));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "y approve (issues grant) · n deny · esc close",
        Style::default().fg(Color::DarkGray),
    )));

    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Access request "),
            )
            .wrap(Wrap { trim: true })
            .scroll((0, app.scroll_offset as u16)),
        area,
    );
}

fn draw_proposal_detail(frame: &mut Frame, app: &App) {
    let Some(proposal) = app.proposal_detail() else {
        return;
    };
    let area = centered_rect(70, 55, frame.area());
    frame.render_widget(Clear, area);

    let lines = vec![
        kv("Proposal", proposal.proposal_id.clone()),
        kv("Dimension", proposal.dimension.clone()),
        kv("Value", full_value(&proposal.value)),
        kv("Reason", proposal.reason.clone()),
        kv("Expires", proposal.expires_at.clone()),
        Line::from(""),
        Line::from(Span::styled(
            "y approve (mints a one-time token) · n deny · esc close",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Save proposal "),
            )
            .wrap(Wrap { trim: true })
            .scroll((0, app.scroll_offset as u16)),
        area,
    );
}

fn onboarding_question_lines(onboarding: &crate::app::Onboarding) -> Vec<Line> {
    let question = onboarding.current().map_or("", |prompt| prompt.question);
    let dimension = onboarding.current().map_or("", |prompt| prompt.dimension);
    vec![
        Line::from(Span::styled(
            format!("Question {}", onboarding.progress()),
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
        Line::from(Span::styled(
            question,
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("→ {dimension}"),
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
        field_line("Answer", onboarding.input(), true),
        Line::from(""),
        Line::from(Span::styled(
            "enter next (empty = skip) · backspace on empty = back · esc cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ]
}

fn onboarding_track_lines() -> Vec<Line<'static>> {
    vec![
        Line::from(Span::styled(
            "Choose onboarding depth",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("f / 1  Fast — 5 essential questions (~2 min)"),
        Line::from("c / 2  Complete — all canonical dimensions"),
        Line::from(""),
        Line::from(Span::styled(
            "esc cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ]
}

fn onboarding_preview_lines(answers: &[(String, String)]) -> Vec<Line> {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Review {} answer(s) before writing", answers.len()),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    if answers.is_empty() {
        lines.push(Line::from("Nothing to record."));
    }
    for (dimension, value) in answers {
        lines.push(Line::from(format!(
            "  {dimension}: {}",
            truncate(value, 50)
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "y write · n/esc discard",
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

fn draw_message(frame: &mut Frame, text: &str) {
    let area = centered_rect(60, 20, frame.area());
    frame.render_widget(Clear, area);
    let lines = vec![
        Line::from(text),
        Line::from(""),
        Line::from(Span::styled(
            "press any key",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Done "))
            .alignment(Alignment::Center),
        area,
    );
}

fn field_line(label: &str, value: &str, active: bool) -> Line<'static> {
    let cursor = if active { "_" } else { "" };
    let style = if active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    Line::from(vec![
        Span::styled(format!("{label}: "), style),
        Span::raw(format!("{value}{cursor}")),
    ])
}

fn kv(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label}: "), Style::default().fg(Color::DarkGray)),
        Span::raw(value),
    ])
}

fn status_style(status: Status) -> (&'static str, Color) {
    match status {
        Status::Active => ("●", Color::Green),
        Status::Hypothesis => ("◌", Color::Yellow),
        Status::Contested => ("◑", Color::Magenta),
    }
}

fn event_type_label(event_type: alma_core::model::EventType) -> String {
    serde_json::to_value(event_type)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "event".to_string())
}

fn status_word(status: Status) -> &'static str {
    match status {
        Status::Active => "active",
        Status::Hypothesis => "hypothesis",
        Status::Contested => "contested",
    }
}

fn scalar_summary(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn full_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_string)
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return format!("{text:<max$}");
    }
    let clipped: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{clipped}…")
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(area);
    Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use alma_core::model::{Event, ValueType};
    use alma_core::Store;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;
    use std::path::PathBuf;

    fn seeded_app() -> App {
        let store = Store::open_in_memory().unwrap();
        store
            .append(&Event::claim_created(
                "s",
                "prefs.tone",
                json!("direct"),
                ValueType::Narrative,
            ))
            .unwrap();
        store.rebuild().unwrap();
        store
            .propose_facet("prefs.format", json!("markdown"), "stated preference")
            .unwrap();
        App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap()
    }

    fn render(app: &App) {
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
    }

    #[test]
    fn draws_every_tab_without_panicking() {
        let mut app = seeded_app();
        app.overlay = Overlay::None;
        for tab in Tab::ORDER {
            app.tab = tab;
            render(&app);
        }
    }

    #[test]
    fn draws_delete_confirm_overlay() {
        let mut app = seeded_app();
        app.tab = Tab::Help;
        app.overlay = Overlay::DeleteConfirm;
        render(&app);
    }

    #[test]
    fn draws_consent_proposal_detail_overlay() {
        let mut app = seeded_app();
        app.tab = Tab::Consent;
        app.toggle_consent_focus();
        app.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::empty(),
        ))
        .unwrap();
        assert_eq!(app.overlay, Overlay::ProposalDetail);
        render(&app);
    }
}
