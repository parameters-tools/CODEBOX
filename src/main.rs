mod agent;
mod app;
mod commands;
mod config;
mod sessions;
mod tools;
mod ui;

use std::io::{self, Stdout};
use std::time::Duration;

use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend};
use tokio::sync::mpsc;

use crate::agent::AgentUpdate;
use crate::app::App;
use crate::commands::matching_commands;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        default_hook(info);
    }));

    let mut terminal = setup_terminal()?;
    let result = run_app(&mut terminal).await;
    restore_terminal()?;

    if let Err(err) = result {
        eprintln!("CODEBOX error: {err}");
    }
    Ok(())
}

fn setup_terminal() -> io::Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend)
}

fn restore_terminal() -> io::Result<()> {
    disable_raw_mode()?;
    execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    Ok(())
}

async fn run_app(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> io::Result<()> {
    let initial_dir = std::env::args().nth(1).map(|arg| {
        if let Some(rest) = arg.strip_prefix("~/") {
            if let Some(home) = std::env::var_os("HOME") {
                return std::path::PathBuf::from(home).join(rest);
            }
        }
        std::path::PathBuf::from(arg)
    });
    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<AgentUpdate>();
    let mut app = App::new(event_tx, initial_dir);

    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    let mut needs_redraw = true;

    loop {
        if needs_redraw {
            terminal.draw(|f| ui::render(f, &mut app))?;
            needs_redraw = false;
        }

        if app.should_quit {
            break;
        }

        tokio::select! {
            _ = tick.tick() => {
                if app.is_busy {
                    app.spinner_tick = app.spinner_tick.wrapping_add(1);
                    needs_redraw = true;
                }
            }
            Some(upd) = event_rx.recv() => {
                app.handle_update(upd);
                needs_redraw = true;
            }
            Some(Ok(ev)) = term_events.next() => {
                match ev {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        handle_key(&mut app, key);
                        needs_redraw = true;
                    }
                    Event::Paste(text) => {
                        handle_paste(&mut app, &text);
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse) => match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(3);
                            needs_redraw = true;
                        }
                        MouseEventKind::ScrollDown => {
                            app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(3);
                            needs_redraw = true;
                        }
                        _ => {}
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(())
}

fn handle_key(app: &mut App, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.cancel_task();
        app.save_current_session();
        app.should_quit = true;
        return;
    }

    if app.setup_wizard.is_some() {
        handle_setup_key(app, key);
        return;
    }

    if app.pending_confirm.is_some() {
        handle_confirm_key(app, key);
        return;
    }

    if app.show_context_modal {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                app.show_context_modal = false;
            }
            _ => {}
        }
        return;
    }

    if app.resume_picker.is_some() {
        handle_resume_picker_key(app, key);
        return;
    }

    if key.code == KeyCode::Esc {
        if app.is_busy {
            app.cancel_task();
        } else if !app.input.is_empty() {
            app.clear_input();
        }
        return;
    }

    let ac_matches = matching_commands(&app.input);
    let ac_open = !ac_matches.is_empty();
    let at_matches = app.matching_at_files().map(|(_, f)| f).unwrap_or_default();
    let at_open = !ac_open && !at_matches.is_empty();

    match key.code {
        KeyCode::BackTab => {
            app.permission_mode = app.permission_mode.next();
        }
        KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
            app.permission_mode = app.permission_mode.next();
        }
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT)
            {
                app.insert_char('\n');
            } else if at_open {
                app.apply_at_autocomplete();
            } else if ac_open
                && ac_matches.len() > 1
                && !ac_matches
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(app.input.trim()))
            {
                let chosen = ac_matches[app.autocomplete_idx.min(ac_matches.len() - 1)].name;
                app.input = chosen.to_string();
                app.cursor = app.input.len();
                if chosen == "/dir" || chosen == "/model" {
                    app.insert_char(' ');
                } else {
                    app.submit();
                }
            } else {
                app.submit();
            }
        }
        KeyCode::Tab => {
            if ac_open {
                app.apply_autocomplete();
            } else if at_open {
                app.apply_at_autocomplete();
            }
        }
        KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.insert_char('\n');
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.clear_input();
        }
        KeyCode::Char('y') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.copy_last_response();
        }
        KeyCode::Up => {
            if ac_open {
                let len = ac_matches.len();
                app.autocomplete_idx = if app.autocomplete_idx == 0 {
                    len - 1
                } else {
                    app.autocomplete_idx - 1
                };
            } else if at_open {
                let len = at_matches.len();
                app.autocomplete_idx = if app.autocomplete_idx == 0 {
                    len - 1
                } else {
                    app.autocomplete_idx - 1
                };
            } else {
                app.history_prev();
            }
        }
        KeyCode::Down => {
            if ac_open {
                let len = ac_matches.len();
                app.autocomplete_idx = (app.autocomplete_idx + 1) % len;
            } else if at_open {
                let len = at_matches.len();
                app.autocomplete_idx = (app.autocomplete_idx + 1) % len;
            } else {
                app.history_next();
            }
        }
        KeyCode::PageUp => {
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(5);
        }
        KeyCode::PageDown => {
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(5);
        }
        KeyCode::Left => app.move_left(),
        KeyCode::Right => app.move_right(),
        KeyCode::Home => app.move_home(),
        KeyCode::End => app.move_end(),
        KeyCode::Backspace => app.backspace(),
        KeyCode::Delete => app.delete(),
        KeyCode::Char(c) => {
            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                app.insert_char(c);
            }
        }
        _ => {}
    }
}

fn handle_paste(app: &mut App, text: &str) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if let Some(wizard) = &mut app.setup_wizard {
        use crate::app::SetupStep;
        let single = normalized.replace('\n', "");
        match wizard.step {
            SetupStep::EnterKey => wizard.api_key.push_str(single.trim()),
            SetupStep::EnterModel => wizard.model.push_str(single.trim()),
            SetupStep::EnterBaseUrl => wizard.base_url.push_str(single.trim()),
            SetupStep::PickProvider => {}
        }
        return;
    }
    if let Some(picker) = &mut app.resume_picker {
        let single = normalized.replace('\n', " ");
        picker.query.push_str(&single);
        picker.selected = 0;
        return;
    }
    app.insert_str(&normalized);
}

fn handle_resume_picker_key(app: &mut App, key: KeyEvent) {
    let Some(mut picker) = app.resume_picker.take() else {
        return;
    };

    let count = picker.filtered().len();

    match key.code {
        KeyCode::Esc => {
            return;
        }
        KeyCode::Enter => {
            let chosen = picker
                .filtered()
                .get(picker.selected.min(count.saturating_sub(1)))
                .cloned()
                .cloned();
            if let Some(session) = chosen {
                app.load_session(session);
            }
            return;
        }
        KeyCode::Up => {
            if count > 0 {
                picker.selected = if picker.selected == 0 {
                    count - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if count > 0 {
                picker.selected = (picker.selected + 1) % count;
            }
        }
        KeyCode::PageUp => {
            picker.selected = picker.selected.saturating_sub(8);
        }
        KeyCode::PageDown => {
            if count > 0 {
                picker.selected = (picker.selected + 8).min(count - 1);
            }
        }
        KeyCode::Backspace => {
            picker.query.pop();
            picker.selected = 0;
        }
        KeyCode::Char(c) => {
            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                picker.query.push(c);
                picker.selected = 0;
            }
        }
        _ => {}
    }

    app.resume_picker = Some(picker);
}

fn handle_confirm_key(app: &mut App, key: KeyEvent) {
    let Some(mut confirm) = app.pending_confirm.take() else {
        return;
    };

    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            let _ = confirm.reply.send(true);
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
            let _ = confirm.reply.send(false);
        }
        KeyCode::Enter => {
            let _ = confirm.reply.send(confirm.selected_yes);
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
            confirm.selected_yes = !confirm.selected_yes;
            app.pending_confirm = Some(confirm);
        }
        _ => {
            app.pending_confirm = Some(confirm);
        }
    }
}

fn handle_setup_key(app: &mut App, key: KeyEvent) {
    use crate::app::SetupStep;
    use crate::config::ALL_PRESETS;

    let Some(mut wizard) = app.setup_wizard.take() else {
        return;
    };

    if key.code == KeyCode::Esc {
        return;
    }

    match wizard.step {
        SetupStep::PickProvider => match key.code {
            KeyCode::Up => {
                wizard.preset_idx = if wizard.preset_idx == 0 {
                    ALL_PRESETS.len() - 1
                } else {
                    wizard.preset_idx - 1
                };
            }
            KeyCode::Down => {
                wizard.preset_idx = (wizard.preset_idx + 1) % ALL_PRESETS.len();
            }
            KeyCode::Enter => {
                let p = wizard.preset();
                wizard.model = p.default_model().to_string();
                wizard.base_url = p.default_base_url().to_string();
                wizard.step = if p.needs_key() {
                    SetupStep::EnterKey
                } else {
                    SetupStep::EnterModel
                };
            }
            _ => {}
        },
        SetupStep::EnterKey => match key.code {
            KeyCode::Backspace => {
                wizard.api_key.pop();
            }
            KeyCode::Enter => {
                wizard.step = SetupStep::EnterModel;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                wizard.api_key.push(c);
            }
            _ => {}
        },
        SetupStep::EnterModel => match key.code {
            KeyCode::Backspace => {
                wizard.model.pop();
            }
            KeyCode::Enter => {
                if wizard.preset() == crate::config::ProviderPreset::Custom {
                    wizard.step = SetupStep::EnterBaseUrl;
                } else {
                    app.apply_setup(wizard);
                    return;
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                wizard.model.push(c);
            }
            _ => {}
        },
        SetupStep::EnterBaseUrl => match key.code {
            KeyCode::Backspace => {
                wizard.base_url.pop();
            }
            KeyCode::Enter => {
                app.apply_setup(wizard);
                return;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                wizard.base_url.push(c);
            }
            _ => {}
        },
    }

    app.setup_wizard = Some(wizard);
}
