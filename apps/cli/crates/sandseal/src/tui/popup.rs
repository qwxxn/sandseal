//! Questions an action asks before it runs: yes or no, a value, one of several, and the help.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::model::{Action, Build, ACCENT, DIM};

pub enum Popup {
    Confirm { question: String, then: Action },
    Input { prompt: String, value: String, build: Build },
    Choose { title: String, options: Vec<(String, Action)>, selected: usize },
    Help,
}

pub enum Answer {
    Waiting,
    Cancel,
    Do(Action),
}

impl Popup {
    /// The question an action asks first, if it asks one.
    pub fn of(action: Action) -> Result<Popup, Action> {
        match action {
            Action::Confirm { question, then } => Ok(Popup::Confirm { question, then: *then }),
            Action::Input { prompt, initial, build } => Ok(Popup::Input { prompt, value: initial, build }),
            Action::Choose { title, options } => Ok(Popup::Choose { title, options, selected: 0 }),
            other => Err(other),
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Answer {
        if key.code == KeyCode::Esc {
            return Answer::Cancel;
        }
        match self {
            Popup::Help => Answer::Cancel,
            Popup::Confirm { then, .. } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Answer::Do(then.clone()),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => Answer::Cancel,
                _ => Answer::Waiting,
            },
            Popup::Input { value, build, .. } => match key.code {
                KeyCode::Enter if !value.trim().is_empty() => Answer::Do(Action::Run(build(value.trim()))),
                KeyCode::Backspace => {
                    value.pop();
                    Answer::Waiting
                }
                KeyCode::Char(c) => {
                    value.push(c);
                    Answer::Waiting
                }
                _ => Answer::Waiting,
            },
            Popup::Choose { options, selected, .. } => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = selected.checked_sub(1).unwrap_or(options.len() - 1);
                    Answer::Waiting
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                    *selected = (*selected + 1) % options.len();
                    Answer::Waiting
                }
                KeyCode::Enter => Answer::Do(options[*selected].1.clone()),
                KeyCode::Char('q') => Answer::Cancel,
                _ => Answer::Waiting,
            },
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let block = |title: &str| {
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT))
                .title(Span::styled(format!(" {title} "), Style::new().add_modifier(Modifier::BOLD)))
        };
        let hint = |text: &str| Line::from(Span::styled(text.to_string(), Style::new().fg(DIM)));

        match self {
            Popup::Confirm { question, .. } => {
                let area = centered(area, 60, 5);
                frame.render_widget(Clear, area);
                let text = vec![Line::from(question.clone()), Line::default(), hint("y / Enter yes   n / Esc no")];
                frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }).block(block("Sure?")), area);
            }
            Popup::Input { prompt, value, .. } => {
                let area = centered(area, 64, 5);
                frame.render_widget(Clear, area);
                let text = vec![
                    Line::from(vec![Span::raw(value.clone()), Span::styled("▏", Style::new().fg(ACCENT))]),
                    Line::default(),
                    hint("Enter confirms   Esc cancels"),
                ];
                frame.render_widget(Paragraph::new(text).block(block(prompt)), area);
            }
            Popup::Choose { title, options, selected } => {
                let width = options.iter().map(|(l, _)| l.chars().count()).max().unwrap_or(20).max(title.len()).max(34) as u16 + 6;
                let area = centered(area, width, options.len() as u16 + 4);
                frame.render_widget(Clear, area);
                let outer = block(title);
                let inner = outer.inner(area);
                frame.render_widget(outer, area);
                let [list_area, hint_area] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                let items: Vec<ListItem> = options.iter().map(|(l, _)| ListItem::new(format!(" {l}"))).collect();
                let list = List::new(items)
                    .highlight_style(Style::new().fg(ACCENT).add_modifier(Modifier::BOLD | Modifier::REVERSED));
                let mut state = ListState::default().with_selected(Some(*selected));
                frame.render_stateful_widget(list, list_area, &mut state);
                frame.render_widget(Paragraph::new(hint(" ↑↓ choose   Enter runs   Esc back")), hint_area);
            }
            Popup::Help => {
                let area = centered(area, 62, 17);
                frame.render_widget(Clear, area);
                let key = |k: &str, what: &str| {
                    Line::from(vec![Span::styled(format!("  {k:<14}"), Style::new().fg(ACCENT)), Span::raw(what.to_string())])
                };
                let text = vec![
                    Line::from("Every action is a sandseal command; the right-hand pane"),
                    Line::from("shows which one before it runs, so you can also type it."),
                    Line::default(),
                    key("↑ ↓  j k", "move"),
                    key("← →  Tab  1-5", "switch tabs"),
                    key("Enter", "do what the right-hand pane says"),
                    key("PgUp PgDn", "scroll the right-hand pane"),
                    key("/", "filter the list, Esc clears it"),
                    key("r", "read everything again"),
                    key("?", "this help"),
                    key("q  Esc", "quit"),
                    Line::default(),
                    hint("  Any key closes this."),
                ];
                frame.render_widget(Paragraph::new(text).block(block("sandseal")), area);
            }
        }
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(4));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}
