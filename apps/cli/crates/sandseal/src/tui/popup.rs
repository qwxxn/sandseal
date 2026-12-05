//! Questions an action asks before it runs — yes or no, a value, one of several, which of a
//! list — the output of what runs in the app, and the help.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use std::sync::Arc;
use tokio::sync::oneshot;

use super::model::{Action, Check, CheckItem, Then, ACCENT, DIM};

pub enum Popup {
    Confirm { title: String, text: String, then: Action, otherwise: Option<Action>, scroll: u16 },
    Input { prompt: String, value: String, check: Option<Check>, then: Then<String>, error: Option<&'static str> },
    Choose { title: String, options: Vec<(String, Action)>, selected: usize },
    Pick { title: String, about: Vec<String>, items: Arc<Vec<CheckItem>>, on: Vec<bool>, at: usize, then: Then<Vec<usize>> },
    Log(Log),
    Help,
}

pub struct Log {
    pub title: String,
    pub lines: Vec<String>,
    pub state: LogState,
    /// Lines from the bottom the view is scrolled up; 0 follows the output.
    pub back: usize,
    /// Stops what runs.
    pub stop: Option<oneshot::Sender<()>>,
}

#[derive(PartialEq)]
pub enum LogState {
    Running,
    Done,
    Failed,
}

pub enum Answer {
    Waiting,
    Cancel,
    Do(Action),
    /// The output was read: back to the list, which reads everything again.
    Closed,
}

const SPINNER: [&str; 4] = ["⠋", "⠙", "⠸", "⠴"];

impl Popup {
    /// The question an action asks first, if it asks one.
    pub fn of(action: Action) -> Result<Popup, Action> {
        match action {
            Action::Confirm { title, text, then, otherwise } => {
                Ok(Popup::Confirm { title, text, then: *then, otherwise: otherwise.map(|o| *o), scroll: 0 })
            }
            Action::Input { prompt, initial, check, then } => Ok(Popup::Input { prompt, value: initial, check, then, error: None }),
            Action::Choose { title, options } => Ok(Popup::Choose { title, options, selected: 0 }),
            Action::Pick { title, about, items, then } => {
                let on = items.iter().map(|i| i.on).collect();
                Ok(Popup::Pick { title, about, items, on, at: 0, then })
            }
            other => Err(other),
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Answer {
        if let Popup::Log(log) = self {
            return log.key(key);
        }
        if key.code == KeyCode::Esc {
            return Answer::Cancel;
        }
        match self {
            Popup::Help => Answer::Cancel,
            Popup::Log(_) => Answer::Waiting,
            Popup::Confirm { then, otherwise, scroll, .. } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Answer::Do(then.clone()),
                KeyCode::Char('n') | KeyCode::Char('N') => match otherwise {
                    Some(o) => Answer::Do(o.clone()),
                    None => Answer::Cancel,
                },
                KeyCode::Char('q') => Answer::Cancel,
                KeyCode::Down | KeyCode::Char('j') => {
                    *scroll = scroll.saturating_add(1);
                    Answer::Waiting
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *scroll = scroll.saturating_sub(1);
                    Answer::Waiting
                }
                KeyCode::PageDown => {
                    *scroll = scroll.saturating_add(10);
                    Answer::Waiting
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(10);
                    Answer::Waiting
                }
                _ => Answer::Waiting,
            },
            Popup::Input { value, check, then, error, .. } => match key.code {
                KeyCode::Enter => {
                    let typed = value.trim();
                    let verdict = match check {
                        Some(check) => check(typed),
                        None if typed.is_empty() => Err("type something, or Esc"),
                        None => Ok(()),
                    };
                    match verdict {
                        Ok(()) => Answer::Do(then(typed.to_string())),
                        Err(why) => {
                            *error = Some(why);
                            Answer::Waiting
                        }
                    }
                }
                KeyCode::Backspace => {
                    value.pop();
                    *error = None;
                    Answer::Waiting
                }
                KeyCode::Char(c) => {
                    value.push(c);
                    *error = None;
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
            Popup::Pick { items, on, at, then, .. } => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *at = at.checked_sub(1).unwrap_or(items.len().saturating_sub(1));
                    Answer::Waiting
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *at = (*at + 1) % items.len().max(1);
                    Answer::Waiting
                }
                KeyCode::PageUp => {
                    *at = at.saturating_sub(10);
                    Answer::Waiting
                }
                KeyCode::PageDown => {
                    *at = (*at + 10).min(items.len().saturating_sub(1));
                    Answer::Waiting
                }
                KeyCode::Char(' ') => {
                    if let Some(v) = on.get_mut(*at) {
                        *v = !*v;
                    }
                    Answer::Waiting
                }
                KeyCode::Char('a') => {
                    let all = on.iter().all(|v| *v);
                    on.iter_mut().for_each(|v| *v = !all);
                    Answer::Waiting
                }
                KeyCode::Enter if on.iter().any(|v| *v) => {
                    Answer::Do(then(on.iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect()))
                }
                KeyCode::Char('q') => Answer::Cancel,
                _ => Answer::Waiting,
            },
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, tick: usize) {
        let block = |title: &str| {
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT))
                .title(Span::styled(format!(" {title} "), Style::new().add_modifier(Modifier::BOLD)))
        };
        let hint = |text: &str| Line::from(Span::styled(text.to_string(), Style::new().fg(DIM)));

        match self {
            Popup::Confirm { title, text, otherwise, scroll, .. } => {
                let lines: Vec<Line> = text.lines().map(|l| Line::from(l.to_string())).collect();
                let height = (lines.len() as u16 + 4).min(area.height.saturating_sub(2));
                let width = text.lines().map(|l| l.chars().count()).max().unwrap_or(40).clamp(56, 100) as u16 + 4;
                let area = centered(area, width, height);
                frame.render_widget(Clear, area);
                let outer = block(title);
                let inner = outer.inner(area);
                frame.render_widget(outer, area);
                let [body, keys] = Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).areas(inner);
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((*scroll, 0)), body);
                let no = if otherwise.is_some() { "n no" } else { "n / Esc no" };
                let esc = if otherwise.is_some() { "   Esc back" } else { "" };
                frame.render_widget(Paragraph::new(vec![Line::default(), hint(&format!("y / Enter yes   {no}{esc}   ↑↓ scroll"))]), keys);
            }
            Popup::Input { prompt, value, error, .. } => {
                let area = centered(area, 64, 6);
                frame.render_widget(Clear, area);
                let status = match error {
                    Some(why) => Line::from(Span::styled(why.to_string(), Style::new().fg(Color::Yellow))),
                    None => Line::default(),
                };
                let text = vec![
                    Line::from(vec![Span::raw(value.clone()), Span::styled("▏", Style::new().fg(ACCENT))]),
                    status,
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
            Popup::Pick { title, about, items, on, at, .. } => {
                let width = area.width.saturating_sub(8).min(110);
                let about_rows: usize = about.iter().map(|l| l.chars().count().max(1).div_ceil(width.saturating_sub(2).max(1) as usize) + 1).sum();
                let height = (items.len() + about_rows + 5) as u16;
                let area = centered(area, width, height.clamp(10, area.height.saturating_sub(4)));
                frame.render_widget(Clear, area);
                let outer = block(title);
                let inner = outer.inner(area);
                frame.render_widget(outer, area);
                let about_height = if about.is_empty() { 0 } else { about_rows as u16 };
                let [about_area, list_area, hint_area] =
                    Layout::vertical([Constraint::Length(about_height), Constraint::Min(1), Constraint::Length(2)]).areas(inner);
                let about_lines: Vec<Line> = about.iter().map(|l| Line::from(Span::styled(l.clone(), Style::new().fg(DIM)))).collect();
                frame.render_widget(Paragraph::new(about_lines).wrap(Wrap { trim: false }), about_area);

                let rows: Vec<ListItem> = items
                    .iter()
                    .zip(on)
                    .map(|(item, on)| {
                        let (mark, style) = if *on { ("[x]", Style::new().fg(Color::Green)) } else { ("[ ]", Style::new().fg(DIM)) };
                        let mut spans = vec![Span::styled(format!(" {mark} "), style), Span::raw(item.label.clone())];
                        if !item.note.is_empty() {
                            spans.push(Span::styled(format!("  {}", item.note), Style::new().fg(DIM)));
                        }
                        ListItem::new(Line::from(spans))
                    })
                    .collect();
                let list = List::new(rows).highlight_style(Style::new().bg(Color::Indexed(236)).add_modifier(Modifier::BOLD));
                let mut state = ListState::default().with_selected(Some(*at));
                frame.render_stateful_widget(list, list_area, &mut state);
                let count = on.iter().filter(|v| **v).count();
                let enter = if count == 0 { "tick something first" } else { "Enter goes on" };
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::default(),
                        hint(&format!(" {count} of {} ticked   Space ticks   a all/none   {enter}   Esc back", items.len())),
                    ]),
                    hint_area,
                );
            }
            Popup::Log(log) => log.render(frame, area, tick, &hint),
            Popup::Help => {
                let area = centered(area, 64, 18);
                frame.render_widget(Clear, area);
                let key = |k: &str, what: &str| {
                    Line::from(vec![Span::styled(format!("  {k:<14}"), Style::new().fg(ACCENT)), Span::raw(what.to_string())])
                };
                let text = vec![
                    Line::from("Every action is a sandseal command, named in the right-hand"),
                    Line::from("pane. It runs here and shows its output; only what takes the"),
                    Line::from("terminal — the agent, a remote session — leaves the app."),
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

impl Log {
    pub fn new(title: String, stop: Option<oneshot::Sender<()>>) -> Self {
        Log { title, lines: Vec::new(), state: LogState::Running, back: 0, stop }
    }

    fn key(&mut self, key: KeyEvent) -> Answer {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.back = self.back.saturating_add(1),
            KeyCode::Down | KeyCode::Char('j') => self.back = self.back.saturating_sub(1),
            KeyCode::PageUp => self.back = self.back.saturating_add(10),
            KeyCode::PageDown => self.back = self.back.saturating_sub(10),
            KeyCode::End | KeyCode::Char('G') => self.back = 0,
            KeyCode::Esc | KeyCode::Char('x') if self.state == LogState::Running => {
                // Stopped once; what it prints as it stops still comes.
                if let Some(stop) = self.stop.take() {
                    let _ = stop.send(());
                    self.lines.push("— stopping —".into());
                }
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') if self.state != LogState::Running => return Answer::Closed,
            _ => {}
        }
        Answer::Waiting
    }

    fn render(
        &self,
        frame: &mut Frame,
        area: Rect,
        tick: usize,
        hint: &dyn Fn(&str) -> Line<'static>,
    ) {
        // As tall as the output, up to the screen: a one-line answer is not a full page.
        let width = area.width.saturating_sub(6);
        let wrapped: usize = self.lines.iter().map(|l| l.chars().count().max(1).div_ceil(width.saturating_sub(4).max(1) as usize)).sum();
        let height = (wrapped as u16 + 4).clamp(8, area.height.saturating_sub(2));
        let area = centered(area, width, height);
        frame.render_widget(Clear, area);
        let (status, style) = match self.state {
            LogState::Running => (format!("{} {}", SPINNER[tick % SPINNER.len()], self.title), Style::new().fg(ACCENT)),
            LogState::Done => (format!("✓ {}", self.title), Style::new().fg(Color::Green)),
            LogState::Failed => (format!("✗ {}", self.title), Style::new().fg(Color::Red)),
        };
        let outer = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(style)
            .title(Span::styled(format!(" {status} "), style.add_modifier(Modifier::BOLD)));
        let inner = outer.inner(area);
        frame.render_widget(outer, area);
        let [body, keys] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

        // Wrapped by hand, so following the output knows how many rows it takes.
        let width = body.width.saturating_sub(1).max(1) as usize;
        let mut rows: Vec<String> = Vec::new();
        for line in &self.lines {
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                rows.push(String::new());
            }
            for chunk in chars.chunks(width) {
                rows.push(format!(" {}", chunk.iter().collect::<String>()));
            }
        }
        let height = body.height as usize;
        let end = rows.len().saturating_sub(self.back.min(rows.len().saturating_sub(height)));
        let start = end.saturating_sub(height);
        let shown: Vec<Line> = rows[start..end].iter().map(|r| Line::from(r.clone())).collect();
        frame.render_widget(Paragraph::new(shown), body);

        let keys_text = match self.state {
            LogState::Running if self.stop.is_some() => " ↑↓ scroll   Esc stops it",
            LogState::Running => " ↑↓ scroll",
            _ => " ↑↓ scroll   Enter / Esc back",
        };
        frame.render_widget(Paragraph::new(hint(keys_text)), keys);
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
