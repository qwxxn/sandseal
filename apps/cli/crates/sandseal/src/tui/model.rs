//! What a tab shows: a list of sections and items, each item with the text the right-hand pane
//! explains it with and what Enter does.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::path::PathBuf;
use std::rc::Rc;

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

/// Builds a command from the value a person typed.
pub type Build = Rc<dyn Fn(&str) -> Vec<String>>;

/// What Enter on an item does. Everything ends in a command line the CLI runs, so the app
/// cannot do anything the commands do not, and it teaches them: each is shown before it runs.
#[derive(Clone)]
pub enum Action {
    Run(Vec<String>),
    Confirm { question: String, then: Box<Action> },
    /// Asks for one value; the closure builds the command from it.
    Input { prompt: String, initial: String, build: Build },
    Choose { title: String, options: Vec<(String, Action)> },
    /// Opens the file in $EDITOR without leaving the app.
    Edit(PathBuf),
}

impl Action {
    pub fn run(args: &[&str]) -> Action {
        Action::Run(argv(args))
    }

    pub fn confirm(question: impl Into<String>, then: Action) -> Action {
        Action::Confirm { question: question.into(), then: Box::new(then) }
    }

    pub fn input(prompt: &str, initial: &str, build: impl Fn(&str) -> Vec<String> + 'static) -> Action {
        Action::Input { prompt: prompt.to_string(), initial: initial.to_string(), build: Rc::new(build) }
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

    /// What Enter runs.
    pub fn runs(mut self, argv: &[String]) -> Self {
        self.0.push(Line::from(vec![
            Span::styled("Enter runs  ", Style::new().fg(DIM)),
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

/// An item whose Enter runs one command, with the command shown under its explanation.
pub fn command(label: impl Into<String>, hint: impl Into<String>, detail: Detail, args: &[&str]) -> Row {
    let argv = argv(args);
    item(label, hint, detail.runs(&argv), Some(Action::Run(argv)))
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
