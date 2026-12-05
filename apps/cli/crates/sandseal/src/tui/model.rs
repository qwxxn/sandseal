//! What a tab shows: a list of sections and items, each item with the text the right-hand pane
//! explains it with and what Enter does.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use futures_util::future::BoxFuture;
use std::path::PathBuf;
use std::sync::Arc;

pub const ACCENT: Color = Color::Cyan;
pub const DIM: Color = Color::DarkGray;

pub enum Row {
    Section(String),
    Item(Item),
}

pub struct Item {
    pub label: String,
    /// Short status shown at the right edge of the list: `active`, `curated`, `2h`.
    pub hint: String,
    pub marker: Marker,
    pub detail: Vec<Line<'static>>,
    pub action: Option<Action>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Marker {
    None,
    /// Something running or in effect.
    On,
    /// Something to look at: a warning, a missing login.
    Warn,
}

/// What happens with an answer: the next step.
pub type Then<T> = Arc<dyn Fn(T) -> Action + Send + Sync>;

/// Work done in the app, off the drawing thread: what it says when it is done, and what comes
/// next — a question its answer raised, say.
pub type Work = Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<Outcome>> + Send + Sync>;

pub struct Outcome {
    pub lines: Vec<String>,
    pub next: Option<Action>,
}

impl Outcome {
    pub fn done(lines: Vec<String>) -> Self {
        Outcome { lines, next: None }
    }

    pub fn then(next: Action) -> Self {
        Outcome { lines: Vec::new(), next: Some(next) }
    }
}

/// A value a person typed is refused with the reason, or taken.
pub type Check = fn(&str) -> Result<(), &'static str>;

pub struct CheckItem {
    pub label: String,
    /// Shown dimmed after the label: where it comes from, why it starts unticked.
    pub note: String,
    pub on: bool,
}

/// What Enter on an item does. A command either runs in the app, its output in a pane, or —
/// when it takes the terminal, like the agent — the app steps aside for it. Questions come first
/// and are asked here; what the app does on its own is what a command does, so each item names it.
#[derive(Clone)]
pub enum Action {
    /// Leaves the app for a command that holds the terminal: the agent, a remote session.
    Run(Vec<String>),
    /// Runs a command here, its output in a pane.
    Exec(Vec<String>),
    /// Does something here: `title` while it works.
    Work { title: String, work: Work },
    /// `otherwise` is what No does; without it No goes back.
    Confirm { title: String, text: String, then: Box<Action>, otherwise: Option<Box<Action>> },
    Input { prompt: String, initial: String, check: Option<Check>, then: Then<String> },
    Choose { title: String, options: Vec<(String, Action)> },
    /// Ticks: `then` gets the ticked indices.
    Pick { title: String, about: Vec<String>, items: Arc<Vec<CheckItem>>, then: Then<Vec<usize>> },
    /// Opens the file in $EDITOR without leaving the app.
    Edit(PathBuf),
}

impl Action {
    pub fn run(args: &[&str]) -> Action {
        Action::Run(argv(args))
    }

    pub fn exec(args: &[&str]) -> Action {
        Action::Exec(argv(args))
    }

    pub fn confirm(question: impl Into<String>, then: Action) -> Action {
        Action::Confirm { title: "Sure?".into(), text: question.into(), then: Box::new(then), otherwise: None }
    }

    pub fn input(prompt: &str, initial: &str, then: impl Fn(String) -> Action + Send + Sync + 'static) -> Action {
        Action::Input { prompt: prompt.to_string(), initial: initial.to_string(), check: None, then: Arc::new(then) }
    }

    pub fn work<F, Fut>(title: impl Into<String>, work: F) -> Action
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = anyhow::Result<Outcome>> + Send + 'static,
    {
        Action::Work { title: title.into(), work: Arc::new(move || Box::pin(work())) }
    }
}

pub fn argv(args: &[&str]) -> Vec<String> {
    std::iter::once("sandseal").chain(args.iter().copied()).map(str::to_string).collect()
}

/// The command line as a person would type it.
pub fn shown(argv: &[String]) -> String {
    argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:~@".contains(c)) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// Builds the right-hand pane.
#[derive(Default)]
pub struct Detail(Vec<Line<'static>>);

impl Detail {
    pub fn new(title: impl Into<String>) -> Self {
        let mut d = Detail::default();
        d.0.push(Line::from(Span::styled(title.into(), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))));
        d.0.push(Line::default());
        d
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        for line in text.into().lines() {
            self.0.push(Line::from(line.to_string()));
        }
        self.0.push(Line::default());
        self
    }

    pub fn field(mut self, name: &str, value: impl Into<String>) -> Self {
        self.0.push(Line::from(vec![
            Span::styled(format!("{name:<14}"), Style::new().fg(DIM)),
            Span::raw(value.into()),
        ]));
        self
    }

    pub fn warn(mut self, text: impl Into<String>) -> Self {
        self.0.push(Line::from(Span::styled(text.into(), Style::new().fg(Color::Yellow))));
        self.0.push(Line::default());
        self
    }

    pub fn gap(mut self) -> Self {
        self.0.push(Line::default());
        self
    }

    pub fn heading(mut self, text: impl Into<String>) -> Self {
        self.0.push(Line::from(Span::styled(text.into(), Style::new().add_modifier(Modifier::BOLD))));
        self
    }

    /// Verbatim text: file contents, scripts.
    pub fn code(mut self, text: &str) -> Self {
        for line in text.lines() {
            self.0.push(Line::from(Span::styled(format!("  {line}"), Style::new().fg(Color::Gray))));
        }
        self.0.push(Line::default());
        self
    }

    /// Settings, their environment values masked — the screen may be shared or recorded.
    pub fn json(self, value: &Value) -> Self {
        let text = serde_json::to_string_pretty(&masked(value)).unwrap_or_default();
        self.code(&text)
    }

    /// What Enter runs, here.
    pub fn runs(self, argv: &[String]) -> Self {
        self.enter("Enter runs  ", argv)
    }

    /// What Enter leaves the app for.
    pub fn hands_off(self, argv: &[String]) -> Self {
        self.enter("Enter leaves the app for  ", argv)
    }

    /// The command a flow of questions ends in — the same as typing it.
    pub fn same_as(self, args: &[&str]) -> Self {
        self.enter("Same as  ", &argv(args))
    }

    fn enter(mut self, what: &str, argv: &[String]) -> Self {
        self.0.push(Line::from(vec![
            Span::styled(what.to_string(), Style::new().fg(DIM)),
            Span::styled(format!("$ {}", shown(argv)), Style::new().fg(Color::Green)),
        ]));
        self.0.push(Line::default());
        self
    }

    pub fn build(self) -> Vec<Line<'static>> {
        self.0
    }
}

/// `${NAME}` says where a value comes from, not what it is, so it stays.
fn masked(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(Value::Object(env)) = value.get_mut("environment") {
        for v in env.values_mut() {
            if let Value::String(s) = v
                && !(s.starts_with("${") && s.ends_with('}'))
            {
                *s = crate::config::items::mask(s);
            }
        }
    }
    value
}

pub fn item(label: impl Into<String>, hint: impl Into<String>, detail: Detail, action: Option<Action>) -> Row {
    Row::Item(Item { label: label.into(), hint: hint.into(), marker: Marker::None, detail: detail.build(), action })
}

/// An item whose Enter runs one command in the app, the command shown under its explanation.
pub fn command(label: impl Into<String>, hint: impl Into<String>, detail: Detail, args: &[&str]) -> Row {
    let argv = argv(args);
    item(label, hint, detail.runs(&argv), Some(Action::Exec(argv)))
}

/// An item whose Enter leaves the app for a command that takes the terminal.
pub fn handoff(label: impl Into<String>, hint: impl Into<String>, detail: Detail, args: &[&str]) -> Row {
    let argv = argv(args);
    item(label, hint, detail.hands_off(&argv), Some(Action::Run(argv)))
}

pub fn marked(row: Row, marker: Marker) -> Row {
    match row {
        Row::Item(mut i) => {
            i.marker = marker;
            Row::Item(i)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_environment_values_but_not_references() {
        let shown = masked(&serde_json::json!({ "environment": { "TOKEN": "sk_live_123456", "PAT": "${PAT}" } }));
        assert_eq!(shown, serde_json::json!({ "environment": { "TOKEN": "sk_l…", "PAT": "${PAT}" } }));
    }

    #[test]
    fn shows_commands_as_typed() {
        let line = shown(&argv(&["template", "apply", "acme/node", "--path", "."]));
        assert_eq!(line, "sandseal template apply acme/node --path .");
        assert_eq!(shown(&argv(&["chat", "-p", "it's on"])), r"sandseal chat -p 'it'\''s on'");
    }
}
