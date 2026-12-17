use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, FeedKind, StepStatus};
use crate::commands::matching_commands;

// Claude Code Orange / Terracotta palette (#DA7756 / #EBA07D) + dark neutral frame
const ACCENT: Color = Color::Rgb(218, 119, 86); // Claude Code Terracotta Orange
const ACCENT_SOFT: Color = Color::Rgb(235, 160, 125); // Soft Peach Orange
const TEXT_PRIMARY: Color = Color::Rgb(235, 235, 240);
const TEXT_MUTED: Color = Color::Rgb(135, 138, 150);
const BORDER_DIM: Color = Color::Rgb(72, 75, 88);
const SUCCESS: Color = Color::Rgb(74, 222, 128);
const ERROR: Color = Color::Rgb(248, 113, 113);
const BG_PANEL: Color = Color::Rgb(26, 28, 34);
const BG_HIGHLIGHT: Color = Color::Rgb(48, 42, 40);

const BANNER_GRADIENT: [Color; 6] = [
    Color::Rgb(251, 191, 36), // Amber Gold
    Color::Rgb(245, 158, 11), // Warm Amber
    Color::Rgb(235, 136, 60), // Bright Terracotta
    Color::Rgb(218, 119, 86), // Claude Code Terracotta
    Color::Rgb(196, 98, 68),  // Deep Terracotta
    Color::Rgb(168, 78, 52),  // Burnt Sienna
];

const ASCII_CODEBOX: &[&str] = &[
    "  ██████╗ ██████╗ ██████╗ ███████╗██████╗  ██████╗ ██╗  ██╗",
    " ██╔════╝██╔═══██╗██╔══██╗██╔════╝██╔══██╗██╔═══██╗╚██╗██╔╝",
    " ██║     ██║   ██║██║  ██║█████╗  ██████╔╝██║   ██║ ╚███╔╝ ",
    " ██║     ██║   ██║██║  ██║██╔══╝  ██╔══██╗██║   ██║ ██╔██╗ ",
    " ╚██████╗╚██████╔╝██████╔╝███████╗██████╔╝╚██████╔╝██╔╝ ██╗",
    "  ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝╚═════╝  ╚═════╝ ╚═╝  ╚═╝",
];

pub fn render(f: &mut Frame, app: &mut App) {
    let area = f.area();

    let inner_width = area.width.saturating_sub(6).max(10) as usize;
    let wrapped_lines = count_wrapped_lines(&app.input, inner_width).clamp(1, 5) as u16;
    let input_height = wrapped_lines + 2;
    let header_height = if area.height >= 20 { 9 } else { 4 };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(input_height),
        ])
        .split(area);

    render_header(f, chunks[0], app);
    render_feed(f, chunks[1], app);
    render_status_bar(f, chunks[2], app);
    render_input_bar(f, chunks[3], app);

    let ac_matches = matching_commands(&app.input);
    let at_matches = app.matching_at_files();
    if !ac_matches.is_empty()
        && app.resume_picker.is_none()
        && app.pending_confirm.is_none()
        && !app.show_context_modal
        && app.setup_wizard.is_none()
    {
        render_autocomplete(f, chunks[3], &ac_matches, app.autocomplete_idx);
    } else if let Some((_, files)) = at_matches {
        if app.resume_picker.is_none()
            && app.pending_confirm.is_none()
            && !app.show_context_modal
            && app.setup_wizard.is_none()
        {
            render_at_autocomplete(f, chunks[3], &files, app.autocomplete_idx);
        }
    }

    if let Some(picker) = &app.resume_picker {
        render_resume_picker(f, area, app, picker);
    }

    if let Some(confirm) = &app.pending_confirm {
        render_confirm_modal(f, area, confirm);
    }

    if app.show_context_modal {
        render_context_modal(f, area, app);
    }

    if let Some(wizard) = &app.setup_wizard {
        render_setup_modal(f, area, wizard);
    }
}

fn render_header(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_DIM));

    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    if area.height >= 9 {
        for (i, row) in ASCII_CODEBOX.iter().enumerate() {
            let row_color = BANNER_GRADIENT.get(i).copied().unwrap_or(ACCENT);
            let mut spans = vec![Span::styled(
                *row,
                Style::default().fg(row_color).add_modifier(Modifier::BOLD),
            )];
            if i == 1 {
                spans.push(Span::styled(
                    "   Coding & Refactoring Agent",
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if i == 2 {
                spans.push(Span::styled(
                    "   Read • Edit • Search • Test",
                    Style::default().fg(TEXT_MUTED),
                ));
            } else if i == 4 {
                let mode_color = match app.permission_mode {
                    crate::app::PermissionMode::Auto => SUCCESS,
                    crate::app::PermissionMode::Ask => ACCENT_SOFT,
                    crate::app::PermissionMode::Plan => Color::Rgb(251, 191, 36),
                };
                if let Some(branch) = &app.git_branch {
                    spans.push(Span::styled("   Git: ", Style::default().fg(TEXT_MUTED)));
                    spans.push(Span::styled(branch.clone(), Style::default().fg(SUCCESS)));
                } else {
                    spans.push(Span::styled("   Git: none", Style::default().fg(TEXT_MUTED)));
                }
                spans.push(Span::styled("   Mode: ", Style::default().fg(TEXT_MUTED)));
                spans.push(Span::styled(
                    app.permission_mode.label(),
                    Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
                ));
            }
            lines.push(Line::from(spans));
        }
    } else {
        lines.push(Line::from(vec![
            Span::styled(
                " CODEBOX ",
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  Coding & Refactoring Agent",
                Style::default().fg(TEXT_MUTED),
            ),
        ]));
    }

    let mut footer_spans = vec![
        Span::styled(" Dir: ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            app.workspace.display().to_string(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   Model: ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!(
                "{} ({})",
                app.agent_config.model,
                app.agent_config.provider.label()
            ),
            Style::default().fg(ACCENT_SOFT),
        ),
    ];
    if !app.loaded_instructions.is_empty() {
        footer_spans.push(Span::styled("   Docs: ", Style::default().fg(TEXT_MUTED)));
        footer_spans.push(Span::styled(
            app.loaded_instructions.join("+"),
            Style::default().fg(SUCCESS),
        ));
    }
    lines.push(Line::from(footer_spans));

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn render_feed(f: &mut Frame, area: Rect, app: &App) {
    let mut lines: Vec<Line> = Vec::new();

    for entry in &app.feed {
        match entry.kind {
            FeedKind::UserPrompt => {
                lines.push(Line::from(""));
                let mut first = true;
                for text_line in entry.title.lines() {
                    if first {
                        lines.push(Line::from(vec![
                            Span::styled(
                                " ❯ ",
                                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                text_line.to_string(),
                                Style::default().fg(TEXT_PRIMARY),
                            ),
                        ]));
                        first = false;
                    } else {
                        lines.push(Line::from(vec![
                            Span::raw("   "),
                            Span::styled(
                                text_line.to_string(),
                                Style::default().fg(TEXT_PRIMARY),
                            ),
                        ]));
                    }
                }
            }
            FeedKind::Info => {
                lines.push(Line::from(vec![
                    Span::styled(" ● ", Style::default().fg(ACCENT_SOFT)),
                    Span::styled(entry.title.clone(), Style::default().fg(TEXT_PRIMARY)),
                ]));
            }
            FeedKind::StepTree => {
                let count = entry.steps.len();
                lines.push(Line::from(vec![
                    Span::styled(" ● ", Style::default().fg(ACCENT)),
                    Span::styled(
                        format!("Steps ({count})"),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));

                let spinner = app.current_spinner();
                for (i, step) in entry.steps.iter().enumerate() {
                    let is_last = i + 1 == count;
                    let branch = if is_last { "   └─ " } else { "   ├─ " };
                    let (icon, icon_color) = match step.status {
                        StepStatus::Running => (spinner, ACCENT),
                        StepStatus::Success => ("✓", SUCCESS),
                        StepStatus::Failed => ("✗", ERROR),
                    };

                    let mut spans = vec![
                        Span::styled(branch, Style::default().fg(BORDER_DIM)),
                        Span::styled(
                            format!("{icon} "),
                            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{:<18}", step.name),
                            Style::default()
                                .fg(ACCENT_SOFT)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if !step.detail.is_empty() {
                        spans.push(Span::styled(
                            step.detail.clone(),
                            Style::default().fg(match step.status {
                                StepStatus::Running => TEXT_MUTED,
                                StepStatus::Success => TEXT_PRIMARY,
                                StepStatus::Failed => ERROR,
                            }),
                        ));
                    }
                    if let Some(secs) = step.duration_secs {
                        spans.push(Span::styled(
                            format!("  ({secs:.1}s)"),
                            Style::default().fg(TEXT_MUTED),
                        ));
                    }
                    lines.push(Line::from(spans));
                    if let Some(diff_md) = &step.feed_detail {
                        render_markdown_detail(diff_md, area.width, &mut lines);
                    }
                }
            }
            FeedKind::Success => {
                lines.push(Line::from(vec![
                    Span::styled(" ✓ ", Style::default().fg(SUCCESS)),
                    Span::styled(entry.title.clone(), Style::default().fg(SUCCESS)),
                ]));
            }
            FeedKind::Error => {
                lines.push(Line::from(vec![
                    Span::styled(" ✗ ", Style::default().fg(ERROR)),
                    Span::styled(entry.title.clone(), Style::default().fg(ERROR)),
                ]));
            }
        }

        if let Some(detail) = &entry.detail {
            render_markdown_detail(detail, area.width, &mut lines);
        }
    }

    lines.push(Line::from(""));

    let total_lines = lines.len() as u16;
    let max_scroll = total_lines.saturating_sub(area.height);
    let scroll_top = max_scroll.saturating_sub(app.scroll_from_bottom.min(max_scroll));

    let para = Paragraph::new(Text::from(lines)).scroll((scroll_top, 0));
    f.render_widget(para, area);

    if app.scroll_from_bottom > 0 && area.width > 14 && area.height > 1 {
        let badge = " ↓ PgDn ";
        let bw = badge.len() as u16;
        let badge_rect = Rect::new(
            area.x + area.width.saturating_sub(bw + 1),
            area.y + area.height - 1,
            bw,
            1,
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                badge,
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD),
            )),
            badge_rect,
        );
    }
}

fn render_status_bar(f: &mut Frame, area: Rect, app: &App) {
    let stats = &app.cached_context_stats;
    let ctx_color = if stats.pct >= 90.0 {
        ERROR
    } else if stats.pct >= 70.0 {
        Color::Rgb(251, 191, 36)
    } else {
        ACCENT_SOFT
    };
    let ctx_label = format!("ctx: {:.1}% ", stats.pct);

    if app.is_busy {
        let spinner = app.current_spinner();
        let elapsed = app.elapsed_secs();

        let mut spans = vec![Span::styled(
            format!(" {spinner} "),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )];
        spans.extend(shimmer_spans(&app.status_label, app.spinner_tick));
        spans.push(Span::styled(
            format!(" ({elapsed:.1}s • Esc to cancel)  "),
            Style::default().fg(TEXT_MUTED),
        ));
        spans.push(Span::styled(
            ctx_label,
            Style::default().fg(ctx_color).add_modifier(Modifier::BOLD),
        ));
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    } else {
        let left = Line::from(vec![
            Span::styled(
                " Enter ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("send   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "/ ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("commands   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "Ctrl+J ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("newline   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "Shift+Tab ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("mode   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "PgUp/PgDn ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("scroll   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "Ctrl+C ",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("quit", Style::default().fg(TEXT_MUTED)),
        ]);

        let left_w = left.width();
        let right_w = ctx_label.width();
        if (area.width as usize) > left_w + right_w + 2 {
            let pad = (area.width as usize).saturating_sub(left_w + right_w);
            let mut spans = left.spans;
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(
                ctx_label,
                Style::default().fg(ctx_color).add_modifier(Modifier::BOLD),
            ));
            f.render_widget(Paragraph::new(Line::from(spans)), area);
        } else {
            f.render_widget(Paragraph::new(left), area);
        }
    }
}

fn shimmer_spans(text: &str, tick: usize) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let sweep = tick % (chars.len() + 6);
    chars
        .into_iter()
        .enumerate()
        .map(|(i, ch)| {
            let dist = i.abs_diff(sweep);
            let color = if dist == 0 {
                Color::Rgb(255, 245, 210)
            } else if dist == 1 {
                Color::Rgb(251, 191, 36)
            } else {
                TEXT_PRIMARY
            };
            Span::styled(
                ch.to_string(),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )
        })
        .collect()
}

fn render_input_bar(f: &mut Frame, area: Rect, app: &App) {
    let border_color = if app.is_busy { ACCENT_SOFT } else { ACCENT };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));

    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.input.is_empty() {
        let placeholder = Line::from(vec![
            Span::styled(
                " ❯ ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Ask CODEBOX to read, edit, or test code, or type / for commands...",
                Style::default().fg(TEXT_MUTED),
            ),
        ]);
        f.render_widget(Paragraph::new(placeholder), inner);
        if app.resume_picker.is_none()
            && app.pending_confirm.is_none()
            && !app.show_context_modal
            && app.setup_wizard.is_none()
        {
            f.set_cursor_position((inner.x + 3, inner.y));
        }
        return;
    }

    let inner_width = inner.width.saturating_sub(3).max(1) as usize;
    let wrapped = wrap_with_cursor(&app.input, app.cursor, inner_width);

    let mut lines: Vec<Line> = Vec::new();
    for (idx, text) in wrapped.lines.iter().enumerate() {
        let prefix = if idx == 0 {
            Span::styled(
                " ❯ ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::raw("   ")
        };
        lines.push(Line::from(vec![
            prefix,
            Span::styled(text.clone(), Style::default().fg(TEXT_PRIMARY)),
        ]));
    }

    let max_vis = inner.height as usize;
    let scroll_y = wrapped.cursor_row.saturating_sub(max_vis.saturating_sub(1));

    let para = Paragraph::new(Text::from(lines)).scroll((scroll_y as u16, 0));
    f.render_widget(para, inner);

    let cy = inner.y + (wrapped.cursor_row - scroll_y) as u16;
    let cx = inner.x + 3 + wrapped.cursor_col as u16;
    if app.resume_picker.is_none()
        && app.pending_confirm.is_none()
        && !app.show_context_modal
        && app.setup_wizard.is_none()
        && cy < inner.y + inner.height
        && cx < inner.x + inner.width
    {
        f.set_cursor_position((cx, cy));
    }
}

fn render_setup_modal(f: &mut Frame, area: Rect, wizard: &crate::app::SetupWizardState) {
    use crate::app::SetupStep;
    use crate::config::ALL_PRESETS;

    let width = area.width.min(68).max(42);
    let height = 14u16;
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal = Rect::new(x, y, width, height);

    f.render_widget(Clear, modal);
    let block = Block::default()
        .title(Span::styled(
            " CODEBOX API Setup (/setup • Esc to cancel) ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(modal);
    f.render_widget(block, modal);

    match wizard.step {
        SetupStep::PickProvider => {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(4),
                    Constraint::Length(1),
                ])
                .split(inner);

            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    " Select LLM Provider:",
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ))),
                chunks[0],
            );

            let items: Vec<ListItem> = ALL_PRESETS
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let is_sel = i == wizard.preset_idx;
                    let bg = if is_sel { BG_HIGHLIGHT } else { BG_PANEL };
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            if is_sel { " ❯ " } else { "   " },
                            Style::default().fg(ACCENT).bg(bg),
                        ),
                        Span::styled(
                            format!("{:<26}", p.display_name()),
                            Style::default()
                                .fg(if is_sel { ACCENT } else { TEXT_PRIMARY })
                                .bg(bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            p.default_model(),
                            Style::default().fg(TEXT_MUTED).bg(bg),
                        ),
                    ]))
                    .style(Style::default().bg(bg))
                })
                .collect();

            f.render_widget(List::new(items), chunks[1]);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    " Up/Down select  •  Enter continue  •  Esc cancel",
                    Style::default().fg(TEXT_MUTED),
                ))),
                chunks[2],
            );
        }
        SetupStep::EnterKey => {
            let masked = if wizard.api_key.is_empty() {
                "paste your API key...".to_string()
            } else {
                "*".repeat(wizard.api_key.chars().count().min(36))
            };
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  Provider: ", Style::default().fg(TEXT_MUTED)),
                    Span::styled(
                        wizard.preset().display_name(),
                        Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Enter API Key (stored in ~/.config/codebox/config.json with 0600 perms):",
                    Style::default().fg(TEXT_PRIMARY),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ❯ ", Style::default().fg(ACCENT)),
                    Span::styled(
                        masked,
                        Style::default().fg(if wizard.api_key.is_empty() {
                            TEXT_MUTED
                        } else {
                            TEXT_PRIMARY
                        }),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Enter next  •  Backspace edit  •  Esc cancel",
                    Style::default().fg(TEXT_MUTED),
                )),
            ];
            f.render_widget(Paragraph::new(Text::from(lines)), inner);
        }
        SetupStep::EnterModel => {
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  Provider: ", Style::default().fg(TEXT_MUTED)),
                    Span::styled(
                        wizard.preset().display_name(),
                        Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Model Name (press Enter to keep default or edit):",
                    Style::default().fg(TEXT_PRIMARY),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ❯ ", Style::default().fg(ACCENT)),
                    Span::styled(wizard.model.clone(), Style::default().fg(TEXT_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Enter save/next  •  Backspace edit  •  Esc cancel",
                    Style::default().fg(TEXT_MUTED),
                )),
            ];
            f.render_widget(Paragraph::new(Text::from(lines)), inner);
        }
        SetupStep::EnterBaseUrl => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  API Endpoint URL:",
                    Style::default().fg(TEXT_PRIMARY),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ❯ ", Style::default().fg(ACCENT)),
                    Span::styled(wizard.base_url.clone(), Style::default().fg(TEXT_PRIMARY)),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Enter save  •  Backspace edit  •  Esc cancel",
                    Style::default().fg(TEXT_MUTED),
                )),
            ];
            f.render_widget(Paragraph::new(Text::from(lines)), inner);
        }
    }
}

fn fmt_k_tokens(tokens: u64) -> String {
    if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        format!("{tokens}")
    }
}

fn render_context_modal(f: &mut Frame, area: Rect, app: &App) {
    let width = area.width.min(72).max(46);
    let height = 17u16;
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal = Rect::new(x, y, width, height);

    f.render_widget(Clear, modal);
    let block = Block::default()
        .title(Span::styled(
            " Context & Token Usage (Esc to close) ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(modal);
    f.render_widget(block, modal);

    let stats = &app.cached_context_stats;
    let cyan = Color::Rgb(56, 189, 248);

    // 40-block (2 rows x 20 cols) Claude Code-style segmented context grid
    const TOTAL_CELLS: usize = 40;
    const COLS: usize = 20;
    let limit = stats.ctx_limit.max(1) as f64;
    let mut sys_cells =
        ((stats.system_tools_tokens as f64 / limit) * TOTAL_CELLS as f64).round() as usize;
    if stats.system_tools_tokens > 0 && sys_cells == 0 {
        sys_cells = 1;
    }
    let mut convo_cells =
        ((stats.convo_tokens as f64 / limit) * TOTAL_CELLS as f64).round() as usize;
    if stats.convo_tokens > 0 && convo_cells == 0 {
        convo_cells = 1;
    }
    let mut tool_cells =
        ((stats.tool_output_tokens as f64 / limit) * TOTAL_CELLS as f64).round() as usize;
    if stats.tool_output_tokens > 0 && tool_cells == 0 {
        tool_cells = 1;
    }
    let used_cells = (sys_cells + convo_cells + tool_cells).min(TOTAL_CELLS);
    if sys_cells + convo_cells + tool_cells > TOTAL_CELLS {
        let excess = (sys_cells + convo_cells + tool_cells) - TOTAL_CELLS;
        sys_cells = sys_cells.saturating_sub(excess);
    }

    let mut grid_cells: Vec<Span<'static>> = Vec::with_capacity(TOTAL_CELLS);
    for idx in 0..TOTAL_CELLS {
        if idx < sys_cells {
            grid_cells.push(Span::styled("■ ", Style::default().fg(ACCENT)));
        } else if idx < sys_cells + convo_cells {
            grid_cells.push(Span::styled("■ ", Style::default().fg(ACCENT_SOFT)));
        } else if idx < used_cells {
            grid_cells.push(Span::styled("■ ", Style::default().fg(cyan)));
        } else {
            grid_cells.push(Span::styled("□ ", Style::default().fg(BORDER_DIM)));
        }
    }

    let mut row1 = vec![Span::raw("  ")];
    row1.extend(grid_cells[..COLS].iter().cloned());
    row1.push(Span::styled(
        format!("  {:.1}% used", stats.pct),
        Style::default()
            .fg(ACCENT_SOFT)
            .add_modifier(Modifier::BOLD),
    ));

    let mut row2 = vec![Span::raw("  ")];
    row2.extend(grid_cells[COLS..].iter().cloned());
    row2.push(Span::styled(
        format!(
            "  {} / {}",
            fmt_k_tokens(stats.active_tokens),
            fmt_k_tokens(stats.ctx_limit)
        ),
        Style::default().fg(TEXT_PRIMARY),
    ));

    let last_turn = if let Some(u) = &app.last_usage {
        format!(
            "In {}  •  Out {}  •  Total {}",
            u.prompt_tokens, u.completion_tokens, u.total_tokens
        )
    } else {
        format!("~{} est. tokens (no turns yet)", stats.est_history_tokens)
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Model      ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!(
                    "{} ({})",
                    app.agent_config.model,
                    app.agent_config.provider.label()
                ),
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(row1),
        Line::from(row2),
        Line::from(""),
        Line::from(vec![
            Span::styled("  ■ ", Style::default().fg(ACCENT)),
            Span::styled(
                format!("Sys/Tools {}   ", fmt_k_tokens(stats.system_tools_tokens)),
                Style::default().fg(TEXT_PRIMARY),
            ),
            Span::styled("■ ", Style::default().fg(ACCENT_SOFT)),
            Span::styled(
                format!("Chat {}   ", fmt_k_tokens(stats.convo_tokens)),
                Style::default().fg(TEXT_PRIMARY),
            ),
            Span::styled("■ ", Style::default().fg(cyan)),
            Span::styled(
                format!("Tools {}   ", fmt_k_tokens(stats.tool_output_tokens)),
                Style::default().fg(TEXT_PRIMARY),
            ),
            Span::styled("□ ", Style::default().fg(BORDER_DIM)),
            Span::styled(
                format!("Free {}", fmt_k_tokens(stats.free_tokens)),
                Style::default().fg(TEXT_MUTED),
            ),
        ]),
        Line::from(Span::styled(
            format!("  {}", "─".repeat((inner.width as usize).saturating_sub(4))),
            Style::default().fg(BORDER_DIM),
        )),
        Line::from(vec![
            Span::styled("  Messages   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!(
                    "{} user  •  {} assistant  •  {} tool",
                    stats.user_msgs, stats.assistant_msgs, stats.tool_msgs
                ),
                Style::default().fg(TEXT_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("  Last Turn  ", Style::default().fg(TEXT_MUTED)),
            Span::styled(last_turn, Style::default().fg(ACCENT_SOFT)),
        ]),
        Line::from(vec![
            Span::styled("  Session    ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!(
                    "In {}  •  Out {}  •  Total {}",
                    app.total_usage.prompt_tokens,
                    app.total_usage.completion_tokens,
                    app.total_usage.total_tokens
                ),
                Style::default().fg(SUCCESS),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Esc / Enter to close  •  /compact or /new to free space",
            Style::default().fg(TEXT_MUTED),
        )),
    ];

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn render_confirm_modal(f: &mut Frame, area: Rect, confirm: &crate::app::ConfirmPrompt) {
    let width = area.width.min(62).max(36);
    let height = 8u16;
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal = Rect::new(x, y, width, height);

    f.render_widget(Clear, modal);
    let block = Block::default()
        .title(Span::styled(
            " Confirm Action ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(modal);
    f.render_widget(block, modal);

    let yes_style = if confirm.selected_yes {
        Style::default()
            .fg(Color::Black)
            .bg(SUCCESS)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_PRIMARY).bg(BG_HIGHLIGHT)
    };
    let no_style = if !confirm.selected_yes {
        Style::default()
            .fg(Color::Black)
            .bg(ERROR)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_PRIMARY).bg(BG_HIGHLIGHT)
    };

    let lines = vec![
        Line::from(Span::styled(
            format!(" {}", confirm.title),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" {}", confirm.detail),
            Style::default().fg(ACCENT_SOFT),
        )),
        Line::from(""),
        Line::from(vec![
            Span::raw("   "),
            Span::styled("  Yes (y)  ", yes_style),
            Span::raw("    "),
            Span::styled("  No (n)  ", no_style),
        ]),
        Line::from(Span::styled(
            "   y / n  •  Left/Right  •  Enter to confirm",
            Style::default().fg(TEXT_MUTED),
        )),
    ];

    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn render_resume_picker(
    f: &mut Frame,
    area: Rect,
    app: &App,
    picker: &crate::app::ResumePickerState,
) {
    let width = area.width.min(78).max(40);
    let height = area.height.min(20).max(10);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal = Rect::new(x, y, width, height);

    f.render_widget(Clear, modal);
    let block = Block::default()
        .title(Span::styled(
            " Resume Conversation (Enter = Load, Esc = Close) ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(modal);
    f.render_widget(block, modal);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(3)])
        .split(inner);

    let search_line = Line::from(vec![
        Span::styled(" Filter: ", Style::default().fg(ACCENT_SOFT)),
        Span::styled(
            if picker.query.is_empty() {
                "type to filter by title or directory...".to_string()
            } else {
                picker.query.clone()
            },
            Style::default().fg(if picker.query.is_empty() {
                TEXT_MUTED
            } else {
                TEXT_PRIMARY
            }),
        ),
    ]);
    f.render_widget(Paragraph::new(search_line), chunks[0]);

    let filtered = picker.filtered();
    let list_height = chunks[1].height as usize;
    let sel = if filtered.is_empty() {
        0
    } else {
        picker.selected.min(filtered.len() - 1)
    };
    let start = sel.saturating_sub(list_height.saturating_sub(1));

    let items: Vec<ListItem> = filtered
        .iter()
        .skip(start)
        .take(list_height)
        .enumerate()
        .map(|(offset, s)| {
            let idx = start + offset;
            let is_sel = idx == sel;
            let is_active = s.id == app.session_id;
            let bg = if is_sel { BG_HIGHLIGHT } else { BG_PANEL };
            let marker = if is_active { "● " } else { "  " };
            let ws_short = s
                .workspace
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| s.workspace.display().to_string());
            let title_trim: String = s.title.chars().take(38).collect();
            ListItem::new(Line::from(vec![
                Span::styled(marker, Style::default().fg(SUCCESS).bg(bg)),
                Span::styled(
                    format!("{:<40}", title_trim),
                    Style::default()
                        .fg(if is_sel { ACCENT } else { TEXT_PRIMARY })
                        .bg(bg)
                        .add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    format!(" [{ws_short}]"),
                    Style::default().fg(TEXT_MUTED).bg(bg),
                ),
            ]))
            .style(Style::default().bg(bg))
        })
        .collect();

    f.render_widget(List::new(items), chunks[1]);
}

fn render_autocomplete(
    f: &mut Frame,
    input_area: Rect,
    matches: &[&crate::commands::SlashCommand],
    selected: usize,
) {
    let total = matches.len();
    let max_visible = total.min(7);
    let sel = selected.min(total.saturating_sub(1));
    let start = sel.saturating_sub(max_visible.saturating_sub(1));

    let height = (max_visible as u16) + 2;
    let width = input_area.width.min(72);
    let y = input_area.y.saturating_sub(height);
    let popup = Rect::new(input_area.x, y, width, height);

    f.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            format!(" Commands ({}/{}, Tab / Enter) ", sel + 1, total),
            Style::default().fg(ACCENT_SOFT),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_DIM))
        .style(Style::default().bg(BG_PANEL));

    let items: Vec<ListItem> = matches
        .iter()
        .skip(start)
        .take(max_visible)
        .enumerate()
        .map(|(offset, cmd)| {
            let i = start + offset;
            let is_sel = i == sel;
            let bg = if is_sel { BG_HIGHLIGHT } else { BG_PANEL };
            let name_style = if is_sel {
                Style::default()
                    .fg(ACCENT)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY).bg(bg)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {:<18}", cmd.usage), name_style),
                Span::styled(
                    cmd.description,
                    Style::default().fg(TEXT_MUTED).bg(bg),
                ),
            ]))
            .style(Style::default().bg(bg))
        })
        .collect();

    f.render_widget(List::new(items).block(block), popup);
}

fn render_at_autocomplete(
    f: &mut Frame,
    input_area: Rect,
    files: &[String],
    selected: usize,
) {
    let total = files.len();
    let max_visible = total.min(7);
    let sel = selected.min(total.saturating_sub(1));
    let start = sel.saturating_sub(max_visible.saturating_sub(1));

    let height = (max_visible as u16) + 2;
    let width = input_area.width.min(64);
    let y = input_area.y.saturating_sub(height);
    let popup = Rect::new(input_area.x, y, width, height);

    f.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            format!(" Files ({}/{}, Tab / Enter) ", sel + 1, total),
            Style::default().fg(ACCENT_SOFT),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_DIM))
        .style(Style::default().bg(BG_PANEL));

    let items: Vec<ListItem> = files
        .iter()
        .skip(start)
        .take(max_visible)
        .enumerate()
        .map(|(offset, path)| {
            let i = start + offset;
            let is_sel = i == sel;
            let bg = if is_sel { BG_HIGHLIGHT } else { BG_PANEL };
            ListItem::new(Line::from(Span::styled(
                format!(" @{path}"),
                if is_sel {
                    Style::default()
                        .fg(ACCENT)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT_PRIMARY).bg(bg)
                },
            )))
            .style(Style::default().bg(bg))
        })
        .collect();

    f.render_widget(List::new(items).block(block), popup);
}

struct WrappedInput {
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

fn wrap_with_cursor(input: &str, cursor_byte: usize, max_width: usize) -> WrappedInput {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;
    let mut placed_cursor = false;

    for (idx, ch) in input.char_indices() {
        if !placed_cursor && idx >= cursor_byte {
            cursor_row = lines.len();
            cursor_col = current_w;
            placed_cursor = true;
        }
        if ch == '\n' {
            lines.push(current);
            current = String::new();
            current_w = 0;
            continue;
        }
        let cw = ch.to_string().width();
        if current_w + cw > max_width && !current.is_empty() {
            lines.push(current);
            current = String::new();
            current_w = 0;
        }
        current.push(ch);
        current_w += cw;
    }

    if !placed_cursor {
        cursor_row = lines.len();
        cursor_col = current_w;
    }
    lines.push(current);

    WrappedInput {
        lines,
        cursor_row,
        cursor_col,
    }
}

fn count_wrapped_lines(input: &str, max_width: usize) -> usize {
    wrap_with_cursor(input, input.len(), max_width).lines.len()
}

fn render_markdown_detail(detail: &str, total_width: u16, out: &mut Vec<Line<'static>>) {
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut first = true;
    let content_width = total_width.saturating_sub(7).max(20) as usize;
    let raw_lines: Vec<String> = detail
        .lines()
        .map(|r| r.replace('\t', "    ").replace('\r', ""))
        .collect();

    let mut idx = 0;
    while idx < raw_lines.len() {
        let raw_line = &raw_lines[idx];
        let trimmed = raw_line.trim_start();
        let prefix = if first {
            first = false;
            "   ⎿  "
        } else {
            "      "
        };

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            let lang = trimmed.trim_start_matches('`').trim();
            if in_code_block {
                code_lang = lang.to_lowercase();
                let mut spans = vec![
                    Span::styled(prefix, Style::default().fg(BORDER_DIM)),
                    Span::styled("┌─", Style::default().fg(ACCENT)),
                ];
                if !lang.is_empty() {
                    spans.push(Span::styled(
                        format!(" {lang}"),
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                    ));
                }
                out.push(Line::from(spans));
            } else {
                code_lang.clear();
                out.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(BORDER_DIM)),
                    Span::styled("└─", Style::default().fg(ACCENT)),
                ]));
            }
            idx += 1;
            continue;
        }

        if in_code_block {
            let mut code_spans = vec![Span::styled("│ ", Style::default().fg(ACCENT))];
            code_spans.extend(highlight_code_line(raw_line, &code_lang));
            push_wrapped_spans(prefix, "      ", code_spans, content_width, out);
            idx += 1;
            continue;
        }

        if is_horizontal_rule(trimmed) {
            let rule_w = content_width.min(48);
            out.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(BORDER_DIM)),
                Span::styled("─".repeat(rule_w), Style::default().fg(BORDER_DIM)),
            ]));
            idx += 1;
            continue;
        }

        if let Some(quote) = trimmed.strip_prefix("> ").or_else(|| {
            if trimmed == ">" {
                Some("")
            } else {
                None
            }
        }) {
            let mut q_spans = vec![Span::styled("▎ ", Style::default().fg(ACCENT))];
            q_spans.extend(parse_inline_with_base(
                quote,
                Style::default().fg(TEXT_MUTED).add_modifier(Modifier::ITALIC),
            ));
            push_wrapped_spans(prefix, "      ", q_spans, content_width, out);
            idx += 1;
            continue;
        }

        if is_table_row(trimmed)
            && idx + 1 < raw_lines.len()
            && is_table_separator(raw_lines[idx + 1].trim())
        {
            let mut table_rows = Vec::new();
            table_rows.push(parse_table_cells(trimmed));
            idx += 2;
            while idx < raw_lines.len() {
                let row_trimmed = raw_lines[idx].trim();
                if row_trimmed.is_empty() || !row_trimmed.contains('|') {
                    break;
                }
                if !is_table_separator(row_trimmed) {
                    let cells = parse_table_cells(row_trimmed);
                    if !cells.iter().all(|c| c.is_empty()) {
                        table_rows.push(cells);
                    }
                }
                idx += 1;
            }
            render_markdown_table(prefix, &table_rows, content_width, out);
            continue;
        }

        if let Some(heading) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            let h_style = Style::default()
                .fg(ACCENT_SOFT)
                .add_modifier(Modifier::BOLD);
            let h_spans = parse_inline_with_base(heading, h_style);
            push_wrapped_spans(prefix, "      ", h_spans, content_width, out);
            idx += 1;
            continue;
        }

        let content_line =
            if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
                format!("• {rest}")
            } else {
                raw_line.clone()
            };

        let spans = parse_inline_markdown(&content_line);
        push_wrapped_spans(prefix, "      ", spans, content_width, out);
        idx += 1;
    }
}

fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3
        && (t.chars().all(|c| c == '-' || c == ' ') && t.matches('-').count() >= 3
            || t.chars().all(|c| c == '*' || c == ' ') && t.matches('*').count() >= 3
            || t.chars().all(|c| c == '_' || c == ' ') && t.matches('_').count() >= 3)
}

fn highlight_code_line(line: &str, lang: &str) -> Vec<Span<'static>> {
    if lang == "diff" {
        if line.starts_with('+') && !line.starts_with("+++") {
            return vec![Span::styled(line.to_string(), Style::default().fg(SUCCESS))];
        }
        if line.starts_with('-') && !line.starts_with("---") {
            return vec![Span::styled(line.to_string(), Style::default().fg(ERROR))];
        }
        if line.starts_with("@@") {
            return vec![Span::styled(line.to_string(), Style::default().fg(ACCENT))];
        }
    }

    let trimmed = line.trim_start();
    if trimmed.starts_with('#') || trimmed.starts_with("//") {
        return vec![Span::styled(
            line.to_string(),
            Style::default().fg(TEXT_MUTED),
        )];
    }

    let keywords: &[&str] = match lang {
        "rust" | "rs" => &[
            "fn", "pub", "let", "mut", "struct", "enum", "impl", "trait", "match", "if", "else",
            "for", "while", "loop", "use", "mod", "async", "await", "return", "const", "type",
        ],
        "python" | "py" => &[
            "def", "class", "import", "from", "return", "if", "elif", "else", "for", "while",
            "with", "as", "async", "await", "try", "except", "raise", "yield",
        ],
        "js" | "ts" | "javascript" | "typescript" | "tsx" | "jsx" => &[
            "function", "const", "let", "var", "return", "if", "else", "for", "while", "import",
            "export", "from", "async", "await", "class", "interface", "type",
        ],
        "go" => &[
            "func", "package", "import", "type", "struct", "interface", "return", "if", "else",
            "for", "range", "go", "defer", "var", "const",
        ],
        _ => &[],
    };

    if !keywords.is_empty() {
        if let Some((first_word, rest)) = trimmed.split_once(char::is_whitespace) {
            if keywords.contains(&first_word) {
                let indent_len = line.len() - trimmed.len();
                let indent = &line[..indent_len];
                return vec![
                    Span::raw(indent.to_string()),
                    Span::styled(
                        first_word.to_string(),
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {rest}"), Style::default().fg(ACCENT_SOFT)),
                ];
            }
        }
    }

    if let Some(pos) = line.find(" //").or_else(|| line.find(" #")) {
        let (code_part, comment_part) = line.split_at(pos);
        return vec![
            Span::styled(code_part.to_string(), Style::default().fg(ACCENT_SOFT)),
            Span::styled(comment_part.to_string(), Style::default().fg(TEXT_MUTED)),
        ];
    }

    vec![Span::styled(
        line.to_string(),
        Style::default().fg(ACCENT_SOFT),
    )]
}

fn is_table_row(line: &str) -> bool {
    let t = line.trim();
    t.contains('|') && t.split('|').count() >= 2
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return false;
    }
    t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn parse_table_cells(line: &str) -> Vec<String> {
    let mut t = line.trim();
    if let Some(rest) = t.strip_prefix('|') {
        t = rest;
    }
    if let Some(rest) = t.strip_suffix('|') {
        if !rest.ends_with('\\') {
            t = rest;
        }
    }

    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '|' {
            cur.push('|');
            i += 2;
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            cur.push(ch);
            i += 1;
            continue;
        }
        if ch == '|' && !in_code {
            cells.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            continue;
        }
        cur.push(ch);
        i += 1;
    }
    cells.push(cur.trim().to_string());
    cells
}

fn render_markdown_table(
    first_prefix: &'static str,
    rows: &[Vec<String>],
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    if rows.is_empty() {
        return;
    }
    let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
    let mut col_widths = vec![1usize; col_count];

    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            let parsed = parse_inline_markdown(cell);
            let vis_w: usize = parsed.iter().map(|s| s.content.width()).sum();
            col_widths[c] = col_widths[c].max(vis_w);
        }
    }

    let overhead = col_count * 3 + 1;
    let avail = max_width.saturating_sub(overhead);
    let total_w: usize = col_widths.iter().sum();
    if total_w > avail && avail >= col_count * 3 {
        let last = col_count - 1;
        let other: usize = col_widths[..last].iter().sum();
        if avail > other + 4 {
            col_widths[last] = avail - other;
        }
    }

    let make_border = |left: &str, mid: &str, right: &str| -> String {
        let segs: Vec<String> = col_widths.iter().map(|&w| "─".repeat(w + 2)).collect();
        format!("{left}{}{right}", segs.join(mid))
    };

    out.push(Line::from(vec![
        Span::styled(first_prefix, Style::default().fg(BORDER_DIM)),
        Span::styled(make_border("┌", "┬", "┐"), Style::default().fg(BORDER_DIM)),
    ]));

    for (r_idx, row) in rows.iter().enumerate() {
        let mut spans = vec![
            Span::styled("      ", Style::default().fg(BORDER_DIM)),
            Span::styled("│", Style::default().fg(BORDER_DIM)),
        ];
        for (c_idx, &w) in col_widths.iter().enumerate() {
            let raw_cell = row.get(c_idx).map(String::as_str).unwrap_or("");
            let base = if r_idx == 0 {
                Style::default()
                    .fg(ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            };
            let cell_spans = parse_inline_with_base(raw_cell, base);
            let vis_w: usize = cell_spans.iter().map(|s| s.content.width()).sum();

            spans.push(Span::raw(" "));
            if vis_w <= w {
                spans.extend(cell_spans);
                spans.push(Span::raw(" ".repeat(w - vis_w + 1)));
            } else {
                let plain: String = cell_spans.iter().map(|s| s.content.as_ref()).collect();
                let mut clipped = String::new();
                let mut cw = 0;
                for ch in plain.chars() {
                    let ch_w = ch.to_string().width();
                    if cw + ch_w + 1 > w {
                        clipped.push('…');
                        cw += 1;
                        break;
                    }
                    clipped.push(ch);
                    cw += ch_w;
                }
                spans.push(Span::styled(clipped, base));
                spans.push(Span::raw(" ".repeat(w.saturating_sub(cw) + 1)));
            }
            spans.push(Span::styled("│", Style::default().fg(BORDER_DIM)));
        }
        out.push(Line::from(spans));

        if r_idx == 0 && rows.len() > 1 {
            out.push(Line::from(vec![
                Span::styled("      ", Style::default().fg(BORDER_DIM)),
                Span::styled(make_border("├", "┼", "┤"), Style::default().fg(BORDER_DIM)),
            ]));
        }
    }

    out.push(Line::from(vec![
        Span::styled("      ", Style::default().fg(BORDER_DIM)),
        Span::styled(make_border("└", "┴", "┘"), Style::default().fg(BORDER_DIM)),
    ]));
}

fn push_wrapped_spans(
    first_prefix: &'static str,
    rest_prefix: &'static str,
    spans: Vec<Span<'static>>,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    if spans.is_empty() {
        out.push(Line::from(vec![Span::styled(
            first_prefix,
            Style::default().fg(BORDER_DIM),
        )]));
        return;
    }

    enum Cluster {
        Space(Vec<(String, Style)>),
        Word(Vec<(String, Style)>),
    }

    let mut clusters: Vec<Cluster> = Vec::new();
    for span in spans {
        let style = span.style;
        let mut cur = String::new();
        let mut cur_ws: Option<bool> = None;

        let flush = |buf: String, is_ws: bool, clusters: &mut Vec<Cluster>| {
            if buf.is_empty() {
                return;
            }
            if is_ws {
                match clusters.last_mut() {
                    Some(Cluster::Space(seg)) => seg.push((buf, style)),
                    _ => clusters.push(Cluster::Space(vec![(buf, style)])),
                }
            } else {
                match clusters.last_mut() {
                    Some(Cluster::Word(seg)) => seg.push((buf, style)),
                    _ => clusters.push(Cluster::Word(vec![(buf, style)])),
                }
            }
        };

        for ch in span.content.chars() {
            let is_ws = ch.is_whitespace();
            if cur_ws == Some(is_ws) || cur_ws.is_none() {
                cur.push(ch);
                cur_ws = Some(is_ws);
            } else {
                flush(
                    std::mem::take(&mut cur),
                    cur_ws.unwrap_or(false),
                    &mut clusters,
                );
                cur.push(ch);
                cur_ws = Some(is_ws);
            }
        }
        flush(cur, cur_ws.unwrap_or(false), &mut clusters);
    }

    let mut current_spans: Vec<Span<'static>> = vec![Span::styled(
        first_prefix,
        Style::default().fg(BORDER_DIM),
    )];
    let mut current_w = 0usize;

    for cluster in clusters {
        let (segs, is_ws) = match cluster {
            Cluster::Space(s) => (s, true),
            Cluster::Word(s) => (s, false),
        };
        let cw: usize = segs.iter().map(|(t, _)| t.width()).sum();

        if current_w > 0 && current_w + cw > max_width {
            out.push(Line::from(current_spans));
            current_spans = vec![Span::styled(
                rest_prefix,
                Style::default().fg(BORDER_DIM),
            )];
            current_w = 0;
            if is_ws {
                continue;
            }
        }

        current_w += cw;
        for (t, style) in segs {
            current_spans.push(Span::styled(t, style));
        }
    }

    out.push(Line::from(current_spans));
}

fn parse_inline_markdown(text: &str) -> Vec<Span<'static>> {
    parse_inline_with_base(text, Style::default().fg(TEXT_PRIMARY))
}

fn parse_inline_with_base(text: &str, base_style: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '`') {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), base_style));
                }
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                let code_style = base_style.fg(ACCENT_SOFT).bg(BG_HIGHLIGHT);
                spans.push(Span::styled(code, code_style));
                i += end + 2;
                continue;
            }
        }

        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(end) = chars[i + 2..]
                .windows(2)
                .position(|w| w[0] == '*' && w[1] == '*')
            {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), base_style));
                }
                let inner: String = chars[i + 2..i + 2 + end].iter().collect();
                let bold_style = base_style.add_modifier(Modifier::BOLD);
                spans.extend(parse_inline_with_base(&inner, bold_style));
                i += end + 4;
                continue;
            }
        }

        if chars[i] == '*' && i + 1 < chars.len() && !chars[i + 1].is_whitespace() {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '*') {
                if end > 0 {
                    if !buf.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut buf), base_style));
                    }
                    let inner: String = chars[i + 1..i + 1 + end].iter().collect();
                    let italic_style = base_style.add_modifier(Modifier::ITALIC);
                    spans.extend(parse_inline_with_base(&inner, italic_style));
                    i += end + 2;
                    continue;
                }
            }
        }

        buf.push(chars[i]);
        i += 1;
    }

    if !buf.is_empty() {
        spans.push(Span::styled(buf, base_style));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_code_inside_bold() {
        let spans = parse_inline_markdown("**edit `src/main.rs` now**");
        let texts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, vec!["edit ", "src/main.rs", " now"]);
        assert!(spans[1].style.add_modifier == Modifier::BOLD);
        assert_eq!(spans[1].style.bg, Some(BG_HIGHLIGHT));
    }

    #[test]
    fn renders_markdown_table_with_box_borders() {
        let md = "| File | Purpose |\n|---|---|\n| `main.rs` | Entrypoint |";
        let mut out = Vec::new();
        render_markdown_detail(md, 80, &mut out);
        let rendered: Vec<String> = out
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect();
        assert!(rendered.iter().any(|l| l.contains('┌') && l.contains('┬')));
        assert!(rendered.iter().any(|l| l.contains("main.rs") && l.contains("Entrypoint")));
        assert!(rendered.iter().any(|l| l.contains('└') && l.contains('┴')));
    }

    #[test]
    fn parses_single_asterisk_italic() {
        let spans = parse_inline_markdown("fast *and* clean");
        let texts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, vec!["fast ", "and", " clean"]);
        assert!(spans[1].style.add_modifier.contains(Modifier::ITALIC));
    }
}
