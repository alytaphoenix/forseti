use std::collections::HashMap;

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Widget,
    },
};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppPage, DesignPanel, Forseti, Message, SettingsSection};

use super::{
    Overlay, Surface, TuiState, activity, design, forms, modals, sessions,
    widgets::{
        PanelSpec, RowAction, RowSpec, row_error_line, row_style, wrap_display,
        wrapped_before_cursor,
    },
};

pub struct FrameModel {
    pub panels: Vec<PanelSpec>,
    pub modal: Option<PanelSpec>,
    pub focus_keys: Vec<String>,
    pub rows_by_key: HashMap<String, RowSpec>,
    pub field_focus: Vec<(String, String)>,
    pub nav_rows: Vec<RowSpec>,
    pub total_region_count: usize,
}

fn nav_rows(app: &Forseti, surface: Surface) -> Vec<RowSpec> {
    let tab = app.active_tab();
    let input_count = tab
        .workflow
        .nodes
        .values()
        .filter(|n| {
            matches!(
                n.kind,
                crate::model::NodeKind::Chat { .. }
                    | crate::model::NodeKind::Image { .. }
                    | crate::model::NodeKind::Scope { .. }
                    | crate::model::NodeKind::Media { .. }
            )
        })
        .count();
    let out_count = tab
        .workflow
        .nodes
        .values()
        .filter(|n| {
            matches!(
                n.kind,
                crate::model::NodeKind::TextOutput
                    | crate::model::NodeKind::CodeOutput { .. }
                    | crate::model::NodeKind::ImageOutput
                    | crate::model::NodeKind::MediaOutput
                    | crate::model::NodeKind::RestOutput(_)
                    | crate::model::NodeKind::End(_)
            )
        })
        .count();
    vec![
        RowSpec::button(
            "nav:configure",
            "Configure",
            Message::SelectDesignPanel(DesignPanel::Configure),
        )
        .selected(
            surface == Surface::App
                && app.page == AppPage::Design
                && tab.design_panel == DesignPanel::Configure,
        ),
        RowSpec::button(
            "nav:inputs",
            format!("Inputs ({input_count})"),
            Message::SelectDesignPanel(DesignPanel::Inputs),
        )
        .selected(
            surface == Surface::App
                && app.page == AppPage::Design
                && tab.design_panel == DesignPanel::Inputs,
        ),
        RowSpec::button(
            "nav:results",
            format!("Results ({out_count})"),
            Message::SelectDesignPanel(DesignPanel::Results),
        )
        .selected(
            surface == Surface::App
                && app.page == AppPage::Design
                && tab.design_panel == DesignPanel::Results,
        ),
        RowSpec::button("nav:activity", "Activity", Message::OpenActivity)
            .selected(surface == Surface::App && app.page == AppPage::Activity),
        RowSpec::local("nav:sessions", "Sessions", None).selected(surface == Surface::Sessions),
        RowSpec::button("nav:library", "Library", Message::OpenLibrary),
        RowSpec::button(
            "nav:settings",
            "Settings",
            Message::OpenSettings(SettingsSection::Policy),
        ),
    ]
}

pub fn build_frame_model(app: &Forseti, tui: &TuiState) -> FrameModel {
    let nav = nav_rows(app, tui.surface);

    let modal: Option<PanelSpec> = if let Some(q) = &tui.quit_confirm {
        Some(PanelSpec::new(
            "quit-confirm",
            "Quit confirmation",
            vec![
                RowSpec::heading("Quit Forseti?"),
                RowSpec::note(format!("{} unsaved workflows", q.dirty)),
                RowSpec::note(format!("{} active runs", q.active_runs)),
                RowSpec::muted("Durable runs remain active; no run is auto-cancelled."),
                RowSpec::local(
                    "quit:confirm",
                    "Quit without saving; leave durable runs active",
                    Some(!tui.quit_focus_cancel),
                ),
                RowSpec::local("quit:cancel", "Cancel", Some(tui.quit_focus_cancel)),
            ],
        ))
    } else if let Some(prompt) = &tui.prompt {
        let val = prompt.buffer.value().to_owned();
        Some(PanelSpec::new(
            "path-prompt",
            prompt.title.clone(),
            vec![
                RowSpec::note(format!("Selected kind: {}", prompt.kind_label)),
                RowSpec::muted("Literal path (no shell expansion). Enter submits; Escape cancels."),
                RowSpec {
                    key: Some("prompt:path".to_owned()),
                    label: "Path".to_owned(),
                    text: val.clone(),
                    action: Some(RowAction::Text {
                        multiline: false,
                        value: val,
                        on_change: std::rc::Rc::new(|_| Message::RuntimeTick),
                    }),
                    ..RowSpec::note("")
                }
                .error(prompt.error.clone()),
            ],
        ))
    } else if let Some(overlay) = &tui.overlay {
        Some(match overlay {
            Overlay::Help => modals::help_panel(),
            Overlay::Connection(draft) => modals::connection_panel(draft, app),
        })
    } else if app.modal.is_some() {
        Some(modals::modal_panel(app, tui).unwrap_or_else(|| {
            PanelSpec::new(
                "modal-fallback",
                "Dialog",
                vec![RowSpec::button(
                    "modal:close",
                    "Close (Escape)",
                    Message::CloseActiveSurface,
                )],
            )
        }))
    } else {
        None
    };

    let all_panels: Vec<PanelSpec> = if tui.surface == Surface::Sessions {
        sessions::sessions_panels(app)
    } else if app.page == AppPage::Activity {
        activity::activity_panels(app)
    } else {
        let detail = match app.active_tab().design_panel {
            DesignPanel::Configure => design::detail_panel(app),
            DesignPanel::Inputs => forms::inputs_panel(app),
            DesignPanel::Results => forms::results_panel(app),
        };
        vec![
            design::outline_panel(app),
            detail,
            forms::inspector_panel(app),
        ]
    };

    let total_region_count = all_panels.len().max(1);
    let width = tui.layout_width.get();
    let (panels, base_keys): (Vec<PanelSpec>, Vec<String>) = if width >= 100 {
        let keys = panel_focus_keys(&all_panels);
        (all_panels, keys)
    } else if width >= 70 {
        let pair = if tui.surface == Surface::Sessions || app.page == AppPage::Activity {
            let left = all_panels.first().cloned().unwrap_or_else(empty_panel);
            let right = merge_panels("narrow-detail", "Detail", all_panels.iter().skip(1));
            vec![left, right]
        } else {
            match app.active_tab().design_panel {
                DesignPanel::Configure => {
                    let outline = all_panels.first().cloned().unwrap_or_else(empty_panel);
                    let inspector = all_panels.get(2).cloned().unwrap_or_else(empty_panel);
                    vec![outline, inspector]
                }
                _ => {
                    let outline = all_panels.first().cloned().unwrap_or_else(empty_panel);
                    let mid = all_panels.get(1).cloned().unwrap_or_else(empty_panel);
                    vec![outline, mid]
                }
            }
        };
        let keys = panel_focus_keys(&pair);
        (pair, keys)
    } else {
        let selected = tui.narrow_region % total_region_count;
        let current = all_panels
            .get(selected)
            .cloned()
            .unwrap_or_else(empty_panel);
        let mut keys = vec!["region:switch".to_owned()];
        keys.extend(panel_focus_keys(std::slice::from_ref(&current)));
        (vec![current], keys)
    };

    let mut focus_keys = Vec::new();
    if let Some(m) = &modal {
        focus_keys.extend(panel_focus_keys(std::slice::from_ref(m)));
    } else {
        focus_keys.extend(nav.iter().filter_map(|r| r.focus_key().map(str::to_owned)));
        focus_keys.extend(base_keys);
    }

    let mut rows_by_key = HashMap::new();
    let mut field_focus = Vec::new();
    for row in &nav {
        if let Some(key) = &row.key {
            rows_by_key.insert(key.clone(), row.clone());
        }
    }
    if let Some(m) = &modal {
        collect_rows(m, &mut rows_by_key, &mut field_focus);
    }
    for p in &panels {
        collect_rows(p, &mut rows_by_key, &mut field_focus);
    }
    if modal.is_none() && width < 70 {
        let title = panels.first().map(|p| p.title.as_str()).unwrap_or("Panel");
        let row = RowSpec::local(
            "region:switch",
            region_switch_label(tui.narrow_region, total_region_count, title),
            None,
        );
        rows_by_key.insert("region:switch".to_owned(), row);
    }

    FrameModel {
        panels,
        modal,
        focus_keys,
        rows_by_key,
        field_focus,
        nav_rows: nav,
        total_region_count,
    }
}

fn empty_panel() -> PanelSpec {
    PanelSpec::new("empty", "Panel", vec![RowSpec::note("Nothing selected")])
}

fn merge_panels<'a, I: Iterator<Item = &'a PanelSpec>>(
    id: &str,
    title: &str,
    iter: I,
) -> PanelSpec {
    let mut rows = Vec::new();
    for panel in iter {
        if !rows.is_empty() {
            rows.push(RowSpec::heading(format!("— {} —", panel.title)));
        }
        rows.extend(panel.rows.clone());
    }
    PanelSpec::new(id, title, rows)
}

fn panel_focus_keys(panels: &[PanelSpec]) -> Vec<String> {
    panels
        .iter()
        .flat_map(|panel| {
            panel
                .rows
                .iter()
                .filter_map(|r| r.focus_key().map(str::to_owned))
        })
        .collect()
}

fn collect_rows(
    panel: &PanelSpec,
    map: &mut HashMap<String, RowSpec>,
    field_focus: &mut Vec<(String, String)>,
) {
    for row in &panel.rows {
        if let Some(key) = &row.key {
            if let Some(err) = &row.error_key {
                if row.focus_key().is_some() {
                    field_focus.push((err.clone(), key.clone()));
                }
            }
            map.insert(key.clone(), row.clone());
        }
    }
}

struct CursorCell;
impl Widget for CursorCell {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if let Some(cell) = buf.cell_mut(Position::new(area.x, area.y)) {
            let style = cell.style().add_modifier(Modifier::REVERSED);
            cell.set_style(style);
        }
    }
}

pub fn draw_frame(frame: &mut Frame, tui: &TuiState, model: &FrameModel) {
    let app = &tui.app;
    let area = frame.area();
    tui.layout_width.set(area.width);
    if area.width < 40 || area.height < 12 {
        let mut lines = vec![
            "Terminal too small (need at least 40x12)".to_owned(),
            format!("Current size: {}x{}", area.width, area.height),
        ];
        if let Some(q) = &tui.quit_confirm {
            lines.push(format!(
                "Quit confirmation: {} unsaved workflows, {} active runs",
                q.dirty, q.active_runs
            ));
            lines.push("Quit without saving; leave durable runs active".to_owned());
            lines.push("Enter: confirm quit".to_owned());
            lines.push("Escape: cancel".to_owned());
        } else {
            lines.push("Resize terminal to at least 40x12".to_owned());
            lines.push("Ctrl+Q: quit".to_owned());
        }
        let text = lines.join("\n");
        frame.render_widget(Paragraph::new(text), area);
        return;
    }

    let tab = app.active_tab();
    let attention = app.tab_attention(app.active_tab);
    let page_name = if tui.surface == Surface::Sessions {
        "Sessions"
    } else if app.page == AppPage::Activity {
        "Activity"
    } else {
        match tab.design_panel {
            DesignPanel::Configure => "Configure",
            DesignPanel::Inputs => "Inputs",
            DesignPanel::Results => "Results",
        }
    };
    let dirty_label = if tab.workflow_save_in_flight {
        "saving"
    } else if tab.dirty {
        "unsaved"
    } else {
        "saved"
    };
    let header_text = format!(
        "Forseti | pages: Configure Inputs Results Activity Sessions | {} | {} ({}) | {} | {} gates | {} approvals | {} reviews",
        page_name,
        tab.workflow.name,
        dirty_label,
        tab.run_status.label(),
        attention.human_gates,
        attention.approvals,
        attention.reviews
    );
    let compact = area.height <= 16;
    let header_lines = if compact {
        let short = format!(
            "Forseti {page_name} | {} ({}) | {} | {}g {}a {}r",
            tab.workflow.name,
            dirty_label,
            tab.run_status.label(),
            attention.human_gates,
            attention.approvals,
            attention.reviews
        );
        wrap_display(&short, area.width as usize)
            .into_iter()
            .take(2)
            .map(Line::from)
            .collect::<Vec<_>>()
    } else {
        wrap_display(&header_text, area.width as usize)
            .into_iter()
            .map(Line::from)
            .collect::<Vec<_>>()
    };
    let header_h = if compact {
        header_lines.len().clamp(1, 2) as u16
    } else {
        header_lines.len().clamp(1, 3) as u16
    };

    // Compute nav button lines horizontally.
    let nav_lines = build_nav_lines(&model.nav_rows, area.width, tui);
    let nav_h = if compact {
        1
    } else {
        nav_lines.len().clamp(1, 4) as u16
    };

    let footer_key_line = footer_hint(tui);
    let notice = tab
        .errors
        .last()
        .map(|e| format!("Error: {e}"))
        .or_else(|| tab.action_notice.clone().map(|n| format!("Notice: {n}")))
        .or_else(|| app.library_error.clone().map(|e| format!("Library: {e}")))
        .unwrap_or_else(|| "Ready".to_owned());
    let mut footer_wrapped = wrap_display(&footer_key_line, area.width as usize);
    footer_wrapped.extend(wrap_display(&notice, area.width as usize));
    let footer_h = if compact {
        footer_wrapped.len().min(2).max(1) as u16
    } else {
        footer_wrapped.len().clamp(2, 4) as u16
    };
    let footer_lines: Vec<Line<'static>> = footer_wrapped
        .into_iter()
        .take(footer_h as usize)
        .map(Line::from)
        .collect();

    let constraints = if area.width < 70 {
        vec![
            Constraint::Length(header_h),
            Constraint::Length(nav_h),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(footer_h),
        ]
    } else {
        vec![
            Constraint::Length(header_h),
            Constraint::Length(nav_h),
            Constraint::Min(1),
            Constraint::Length(footer_h),
        ]
    };
    let chunks = Layout::vertical(constraints).split(area);
    frame.render_widget(Paragraph::new(header_lines), chunks[0]);
    if compact {
        render_compact_nav(frame, &model.nav_rows, chunks[1], tui);
    } else {
        draw_nav_lines(frame, &model.nav_rows, chunks[1], tui);
    }

    let (body_area, footer_area) = if area.width < 70 {
        let switch_panel = model
            .panels
            .first()
            .map(|p| p.title.clone())
            .unwrap_or_default();
        let label = region_switch_label(tui.narrow_region, model.total_region_count, &switch_panel);
        let switch_text = format!(
            "{}{}",
            if tui.focus == "region:switch" {
                "> "
            } else {
                "  "
            },
            label
        );
        let switch_text = wrap_display(&switch_text, area.width as usize)
            .into_iter()
            .next()
            .unwrap_or_default();
        let mut switch_style = Style::default();
        if tui.focus == "region:switch" {
            switch_style = switch_style.add_modifier(Modifier::REVERSED);
        }
        frame.render_widget(Paragraph::new(switch_text).style(switch_style), chunks[2]);
        (chunks[3], chunks[4])
    } else {
        (chunks[2], chunks[3])
    };
    frame.render_widget(Paragraph::new(footer_lines), footer_area);

    let modal_open = model.modal.is_some();
    let geometry = (
        area.width,
        area.height,
        tui.narrow_region,
        model
            .panels
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default(),
    );
    let geometry_changed = tui.last_render_geometry.borrow().as_ref() != Some(&geometry);
    *tui.last_render_geometry.borrow_mut() = Some(geometry);
    let mut unused_cursor = None;
    draw_panels(
        frame,
        &model.panels,
        body_area,
        app,
        tui,
        modal_open,
        geometry_changed,
        &mut unused_cursor,
    );

    if let Some(modal) = &model.modal {
        let w = area.width.saturating_sub(4).min(100).max(1);
        let h = area.height.saturating_sub(2).min(36).max(1);
        let x = area.x + (area.width - w) / 2;
        let y = area.y + (area.height - h) / 2;
        let rect = Rect::new(x, y, w, h);
        frame.render_widget(Clear, rect);
        draw_panel(
            frame,
            modal,
            rect,
            app,
            tui,
            false,
            geometry_changed,
            &mut unused_cursor,
        );
    }
    *tui.last_focus_for_scroll.borrow_mut() = Some(tui.focus.clone());
}

fn footer_hint(tui: &TuiState) -> &'static str {
    if tui.quit_confirm.is_some() {
        "Tab/arrows: switch choice · Enter: activate · Escape: cancel · Quitting leaves durable runs active"
    } else if tui.prompt.is_some() {
        "Type path · Enter: submit · Escape: cancel · Ctrl+Q: quit"
    } else if tui.modal_like_open() {
        "Tab/Shift+Tab: control · Arrows: move/cycle · Enter/Space: activate · Escape: close · Ctrl+Q: quit"
    } else {
        "Tab/arrows: focus · Enter: select · Ctrl+N/O/S: new/open/save · F5: run · Ctrl+1-5: pages · F1: help · Ctrl+Q: quit"
    }
}

fn build_nav_lines(nav: &[RowSpec], width: u16, tui: &TuiState) -> Vec<Vec<(String, Style)>> {
    let mut lines: Vec<Vec<(String, Style)>> = vec![Vec::new()];
    let mut x = 0usize;
    let max_w = width.max(1) as usize;
    for row in nav {
        let focused = tui.focus == row.key.as_deref().unwrap_or("") && !tui.modal_like_open();
        let label = format!("{} {}  ", if focused { ">" } else { " " }, row.label);
        let w = UnicodeWidthStr::width(label.as_str());
        if x > 0 && x + w > max_w {
            lines.push(Vec::new());
            x = 0;
        }
        let mut style = Style::default();
        if row.selected {
            style = style.add_modifier(Modifier::BOLD);
            if !tui.no_color {
                style = style.fg(Color::Cyan);
            }
        }
        if focused {
            style = Style::default().add_modifier(Modifier::REVERSED);
            if !tui.no_color {
                style = style.fg(Color::Yellow);
            }
        }
        lines.last_mut().unwrap().push((label, style));
        x += w;
    }
    lines
}

fn region_switch_label(index: usize, total: usize, title: &str) -> String {
    let total = total.max(1);
    format!("Region {}/{}: {}", index % total + 1, total, title)
}

fn render_compact_nav(frame: &mut Frame, nav: &[RowSpec], area: Rect, tui: &TuiState) {
    let mut spans = Vec::new();
    for row in nav {
        let key = row.key.as_deref().unwrap_or("");
        let short = match key {
            "nav:configure" => "Cnf",
            "nav:inputs" => "In",
            "nav:results" => "Out",
            "nav:activity" => "Act",
            "nav:sessions" => "Sess",
            "nav:library" => "Lib",
            "nav:settings" => "Set",
            _ => row.label.as_str(),
        };
        let focused = tui.focus == key && !tui.modal_like_open();
        let label = format!("{}{}", if focused { "> " } else { " " }, short);
        let mut style = Style::default();
        if row.selected {
            style = style.add_modifier(Modifier::BOLD);
        }
        if focused {
            style = Style::default().add_modifier(Modifier::REVERSED);
        }
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(label, style));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

fn draw_nav_lines(frame: &mut Frame, nav: &[RowSpec], area: Rect, tui: &TuiState) {
    let lines = build_nav_lines(nav, area.width, tui);
    for (idx, line) in lines.into_iter().take(area.height as usize).enumerate() {
        let spans: Vec<Span<'static>> = line
            .into_iter()
            .map(|(s, st)| Span::styled(s, st))
            .collect();
        let y = area.y + idx as u16;
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(area.x, y, area.width, 1),
        );
    }
}

fn draw_panels(
    frame: &mut Frame,
    panels: &[PanelSpec],
    area: Rect,
    app: &Forseti,
    tui: &TuiState,
    suppress_focus: bool,
    force_align: bool,
    cursor: &mut Option<(u16, u16)>,
) {
    if panels.is_empty() || area.width == 0 || area.height == 0 {
        return;
    }
    let constraints: Vec<Constraint> = match panels.len() {
        1 => vec![Constraint::Percentage(100)],
        2 => vec![Constraint::Percentage(32), Constraint::Percentage(68)],
        _ => vec![
            Constraint::Percentage(28),
            Constraint::Percentage(36),
            Constraint::Percentage(36),
        ],
    };
    let rects = Layout::horizontal(constraints).split(area);
    for (idx, panel) in panels.iter().enumerate() {
        let Some(rect) = rects.get(idx).copied() else {
            break;
        };
        draw_panel(
            frame,
            panel,
            rect,
            app,
            tui,
            suppress_focus,
            force_align,
            cursor,
        );
    }
}

fn field_error_for(app: &Forseti, row: &RowSpec) -> Option<String> {
    row.error.clone().or_else(|| {
        row.error_key.as_ref().and_then(|key| {
            app.active_tab()
                .selected_node
                .and_then(|id| app.field_error(id, key))
                .map(str::to_owned)
        })
    })
}

struct PanelText {
    lines: Vec<Line<'static>>,
    focus_bounds: HashMap<String, (usize, usize)>,
    cursor_pos: Option<(usize, usize)>,
}

fn build_panel_text(
    panel: &PanelSpec,
    text_w: usize,
    app: &Forseti,
    tui: &TuiState,
    suppress_focus: bool,
) -> PanelText {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut focus_bounds = HashMap::new();
    let mut cursor_pos: Option<(usize, usize)> = None;

    for row in &panel.rows {
        let focused = !suppress_focus && row.key.as_deref() == Some(tui.focus.as_str());
        let start = lines.len();
        let style = row_style(focused, row, tui.no_color);

        let editor_content = match &row.action {
            Some(RowAction::Chat { node_id }) => app.active_tab().chat_contents.get(node_id),
            Some(RowAction::Contract { node_id, section }) => app
                .active_tab()
                .contract_contents
                .get(&(*node_id, *section)),
            _ => None,
        };
        if editor_content.is_some() {
            let label_line = format!(
                "{}{}{}",
                row.prefix_text(focused),
                row.label,
                row.suffix_text()
            );
            let label_wrapped = wrap_display(&label_line, text_w);
            for l in label_wrapped {
                lines.push(Line::from(Span::styled(l, style)));
            }
            let content_start = lines.len();
            if let Some(content) = editor_content {
                let line_texts: Vec<String> =
                    content.lines().map(|l| l.text.into_owned()).collect();
                for lt in &line_texts {
                    for wrapped in wrap_display(lt, text_w) {
                        lines.push(Line::from(Span::styled(wrapped, Style::default())));
                    }
                }
                if focused {
                    let pos = content.cursor().position;
                    let lines_before: usize = line_texts
                        .iter()
                        .take(pos.line.min(line_texts.len()))
                        .map(|t| wrap_display(t, text_w).len())
                        .sum();
                    let cur_text = line_texts.get(pos.line).map(String::as_str).unwrap_or("");
                    let (dl, dc) = wrapped_before_cursor(cur_text, pos.column, text_w);
                    cursor_pos = Some((content_start + lines_before + dl, dc));
                }
                if content.selection().is_some() {
                    let sel_style = if tui.no_color {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Cyan)
                    };
                    lines.push(Line::from(Span::styled(
                        "  [selection active — Ctrl+C copy, Ctrl+X cut]".to_owned(),
                        sel_style,
                    )));
                }
            } else {
                lines.push(Line::from(Span::styled(
                    "(empty chat buffer)".to_owned(),
                    Style::default(),
                )));
            }
            focus_bounds.insert_key_or(row, focused, start, lines.len());
            continue;
        }

        if let Some(RowAction::Text {
            multiline: _,
            value,
            ..
        }) = &row.action
        {
            let label_line = format!(
                "{}{}{}",
                row.prefix_text(focused),
                row.label,
                row.suffix_text()
            );
            for l in wrap_display(&label_line, text_w) {
                lines.push(Line::from(Span::styled(l, style)));
            }
            let value_start = lines.len();
            let (display_val, cursor_byte) = if row.key.as_deref() == Some("prompt:path") {
                if let Some(prompt) = &tui.prompt {
                    (
                        prompt.buffer.value().to_owned(),
                        prompt.buffer.cursor_byte(),
                    )
                } else {
                    (value.clone(), value.len())
                }
            } else if focused {
                if let Some((ek, editor)) = &tui.focused_editor {
                    if row.key.as_deref() == Some(ek.as_str()) {
                        (editor.value().to_owned(), editor.cursor_byte())
                    } else {
                        (value.clone(), value.len())
                    }
                } else {
                    (value.clone(), value.len())
                }
            } else {
                (value.clone(), value.len())
            };
            let wrapped_value = wrap_display(&display_val, text_w);
            for l in wrapped_value {
                lines.push(Line::from(Span::styled(l, Style::default())));
            }
            if focused {
                let (vl, vc) = wrapped_before_cursor(&display_val, cursor_byte, text_w);
                cursor_pos = Some((value_start + vl, vc));
            }
            if let Some(err) = field_error_for(app, row) {
                let err_style = if tui.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Red)
                };
                for l in row_error_line(&err, text_w) {
                    lines.push(Line::from(Span::styled(l, err_style)));
                }
            }
            focus_bounds.insert_key_or(row, focused, start, lines.len());
            continue;
        }

        let body = if row.action.is_some() || row.checked.is_some() {
            format!(
                "{}{}{}",
                row.prefix_text(focused),
                row.text,
                row.suffix_text()
            )
        } else {
            format!("{}{}", row.text, row.suffix_text())
        };
        for l in wrap_display(&body, text_w) {
            lines.push(Line::from(Span::styled(l, style)));
        }
        if let Some(err) = field_error_for(app, row) {
            let err_style = if tui.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Red)
            };
            for l in row_error_line(&err, text_w) {
                lines.push(Line::from(Span::styled(l, err_style)));
            }
        }
        focus_bounds.insert_key_or(row, focused, start, lines.len());
    }

    PanelText {
        lines,
        focus_bounds,
        cursor_pos,
    }
}

trait BoundsInsert {
    fn insert_key_or(&mut self, row: &RowSpec, focused: bool, start: usize, end: usize);
}
impl BoundsInsert for HashMap<String, (usize, usize)> {
    fn insert_key_or(&mut self, row: &RowSpec, _focused: bool, start: usize, end: usize) {
        if let Some(key) = row.focus_key() {
            self.insert(key.to_owned(), (start, end));
        }
    }
}

fn draw_panel(
    frame: &mut Frame,
    panel: &PanelSpec,
    area: Rect,
    app: &Forseti,
    tui: &TuiState,
    suppress_focus: bool,
    force_align: bool,
    cursor_out: &mut Option<(u16, u16)>,
) {
    if area.width < 4 || area.height < 3 {
        frame.render_widget(Paragraph::new(panel.title.clone()), area);
        return;
    }
    let has_focus = !suppress_focus
        && panel
            .rows
            .iter()
            .any(|r| r.key.as_deref() == Some(tui.focus.as_str()));
    let title = if has_focus {
        format!("> {} ", panel.title)
    } else {
        format!(" {} ", panel.title)
    };
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 2 || inner.height == 0 {
        return;
    }

    let show_scrollbar = panel.rows.len() > inner.height as usize || true; // reserve gutter so text never collides with bar
    let text_w = (inner.width as usize)
        .saturating_sub(if show_scrollbar { 1 } else { 0 })
        .max(1);
    let built = build_panel_text(panel, text_w, app, tui, suppress_focus);
    let view_h = inner.height as usize;
    let max_scroll = built.lines.len().saturating_sub(view_h);
    let mut scroll = tui
        .scroll
        .borrow()
        .get(&panel.id)
        .copied()
        .unwrap_or(0)
        .min(max_scroll);

    if !suppress_focus {
        if let Some(&(start, end)) = built.focus_bounds.get(&tui.focus) {
            let last = tui.last_focus_for_scroll.borrow();
            let focus_changed = last.as_deref() != Some(tui.focus.as_str());
            if focus_changed || force_align {
                if end.saturating_sub(start) > view_h || start < scroll {
                    scroll = start;
                } else if end > scroll + view_h {
                    scroll = end.saturating_sub(view_h);
                }
                scroll = scroll.min(max_scroll);
            }
        }
    }
    tui.scroll.borrow_mut().insert(panel.id.clone(), scroll);

    let text_area = Rect::new(inner.x, inner.y, text_w as u16, inner.height);
    let end_idx = (scroll + view_h).min(built.lines.len());
    let visible: Vec<Line<'static>> = built.lines[scroll.min(built.lines.len())..end_idx].to_vec();
    frame.render_widget(Paragraph::new(visible), text_area);

    if built.lines.len() > view_h {
        let mut state = ScrollbarState::new(built.lines.len()).position(scroll);
        let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight);
        let sb_area = Rect::new(inner.right().saturating_sub(1), inner.y, 1, inner.height);
        frame.render_stateful_widget(sb, sb_area, &mut state);
    }

    if !suppress_focus {
        if let Some((cl, cc)) = built.cursor_pos {
            if cl >= scroll && cl < scroll + view_h {
                let cx = inner
                    .x
                    .saturating_add(cc.min(text_w.saturating_sub(1)) as u16);
                let cy = inner.y + (cl - scroll) as u16;
                frame.set_cursor_position((cx, cy));
                frame.render_widget(CursorCell, Rect::new(cx, cy, 1, 1));
                *cursor_out = Some((cx, cy));
            }
        }
    }
}
