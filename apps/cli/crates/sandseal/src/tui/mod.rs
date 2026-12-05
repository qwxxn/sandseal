//! `sandseal` with no arguments at a terminal: an app with tabs — the sandboxes, the settings
//! that apply to the project, templates, the organization, the account — each item explained
//! in the right-hand pane before anything happens.
//!
//! Every action ends in a command line, shown before it runs and dispatched by `main` like a
//! typed one, so the app cannot do what the commands do not, and teaches them.

mod app;
mod data;
mod model;
mod popup;
mod flows;
mod tabs;
mod ui;
mod work;

use anyhow::{Context, Result};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::terminal::{Clear, ClearType};
use ratatui::DefaultTerminal;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

pub use app::View;
pub use model::shown;

use app::{App, Flow};
use data::{Data, Update};

/// A person at a terminal on both ends — prompts would hang a script or a pipe.
pub fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Opens the app over `project_dir` and returns the command the user chose, or None to quit.
pub async fn run(project_dir: &Path, view: &mut View) -> Result<Option<Vec<String>>> {
    let home = dirs::home_dir().context("cannot determine home directory")?;
    let (tx, mut rx) = unbounded_channel();
    let data = Data::read(project_dir, &home);
    data::fetch(&tx, project_dir, data.logged_in());

    let mut app = App::new(data, view, tx.clone());
    let mut terminal = open()?;
    let result = event_loop(&mut terminal, &mut app, &tx, &mut rx);
    ratatui::restore();
    result
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    tx: &UnboundedSender<Update>,
    rx: &mut UnboundedReceiver<Update>,
) -> Result<Option<Vec<String>>> {
    loop {
        let mut changed = false;
        let mut flows = Vec::new();
        while let Ok(update) = rx.try_recv() {
            match update {
                Update::Work(event) => flows.push(app.work_event(event)),
                other => {
                    app.data.apply(other);
                    changed = true;
                }
            }
        }
        if changed {
            app.rebuild();
        }
        for flow in flows {
            if let Some(done) = follow(flow, terminal, app, tx)? {
                return Ok(done);
            }
        }
        app.tick = app.tick.wrapping_add(1);
        terminal.draw(|frame| ui::draw(frame, app))?;

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let Event::Key(key) = event::read()? else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let flow = app.key(key);
        if let Some(done) = follow(flow, terminal, app, tx)? {
            return Ok(done);
        }
    }
}

/// Some(answer) ends the app: None to quit, a command to leave it for.
fn follow(
    flow: Flow,
    terminal: &mut DefaultTerminal,
    app: &mut App,
    tx: &UnboundedSender<Update>,
) -> Result<Option<Option<Vec<String>>>> {
    match flow {
        Flow::Stay => {}
        Flow::Quit => return Ok(Some(None)),
        Flow::Run(argv) => return Ok(Some(Some(argv))),
        Flow::Edit(path) => {
            ratatui::restore();
            app.message = Some(edit(&path));
            *terminal = open()?;
            reload(app, tx);
        }
        Flow::Reload => reload(app, tx),
    }
    Ok(None)
}

/// A terminal drawn on from scratch: a new one assumes a blank screen and leaves what a
/// command printed wherever the app draws a blank.
fn open() -> Result<DefaultTerminal> {
    let terminal = ratatui::try_init().context("cannot open the terminal")?;
    // `Terminal::clear` would ask the terminal where its cursor is, which not every one answers.
    ratatui::crossterm::execute!(std::io::stdout(), Clear(ClearType::All))?;
    Ok(terminal)
}

/// Reads everything again. What came from Docker and the server stays on screen until the
/// new answer replaces it.
fn reload(app: &mut App, tx: &UnboundedSender<Update>) {
    let fresh = Data::read(&app.data.project_dir, &app.data.home);
    let old = std::mem::replace(&mut app.data, fresh);
    let fresh = &mut app.data;
    fresh.apply(Update::Running(old.running, old.abandoned));
    fresh.apply(Update::Templates(old.templates));
    fresh.apply(Update::Orgs(old.orgs));
    fresh.apply(Update::Org(Box::new(old.org)));
    data::fetch(tx, &fresh.project_dir, fresh.logged_in());
    app.rebuild();
}

/// Opens a file in the user's editor, creating it first, and says how it went.
fn edit(path: &Path) -> String {
    let json = path.extension().is_some_and(|e| e == "json");
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let seed = if json { format!("{{\n  \"$schema\": \"{}\"\n}}\n", crate::config::profile::SCHEMA_URL) } else { String::new() };
        if let Err(err) = std::fs::write(path, seed) {
            return format!("Cannot create {}: {err}", path.display());
        }
    }

    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".to_string());
    match std::process::Command::new(&editor).arg(path).status() {
        Ok(status) if status.success() => {}
        Ok(status) => return format!("{editor} exited with {status}"),
        Err(err) => return format!("Cannot open {editor} ({err}) — set $EDITOR"),
    }
    if json && let Err(err) = crate::config::validate::validate_settings(path) {
        return format!("{} is not valid: {err:#}", path.display());
    }
    format!("Saved {}", path.display())
}

/// After a command: Enter goes back to the app, q quits.
pub fn back_to_app() -> Result<bool> {
    print!("\n  Enter: back to sandseal   q: quit  ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim() != "q")
}

/// Commands that hold the terminal or replace the binary: the app does not come back after
/// them. A started sandbox also owns the Ctrl+C handler, which can be set once per process.
pub fn ends_app(command: &crate::cli::Command) -> bool {
    use crate::cli::Command;
    matches!(
        command,
        Command::Start(_) | Command::Connect(_) | Command::Chat(_) | Command::Update(_) | Command::ClipboardShare(crate::cli::ClipboardShareArgs { command: None })
    )
}
