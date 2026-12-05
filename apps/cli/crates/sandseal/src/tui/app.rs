//! The app's state and what each key does to it.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;
use tokio::sync::mpsc::UnboundedSender;

use super::data::{Data, Update};
use super::model::{shown, Action, Row};
use super::popup::{Answer, Log, LogState, Popup};
use super::tabs::{self, TITLES};
use super::work::{self, Event};

/// Where the user was, kept while a command runs so the app reopens there.
#[derive(Default)]
pub struct View {
    pub tab: usize,
    selected: [usize; TITLES.len()],
}

pub enum Flow {
    Stay,
    Quit,
    Run(Vec<String>),
    Edit(PathBuf),
    Reload,
}

pub struct App<'a> {
    pub data: Data,
    pub view: &'a mut View,
    pub rows: Vec<Row>,
    /// Indices into `rows` the filter lets through.
    pub visible: Vec<usize>,
    pub filter: Option<String>,
    /// The filter is being typed.
    pub filtering: bool,
    pub popup: Option<Popup>,
    pub scroll: u16,
    pub message: Option<String>,
    /// Counts redraws, for the spinner.
    pub tick: usize,
    tx: UnboundedSender<Update>,
}

impl<'a> App<'a> {
    pub fn new(data: Data, view: &'a mut View, tx: UnboundedSender<Update>) -> Self {
        let mut app = App {
            data,
            view,
            rows: Vec::new(),
            visible: Vec::new(),
            filter: None,
            filtering: false,
            popup: None,
            scroll: 0,
            message: None,
            tick: 0,
            tx,
        };
        app.rebuild();
        app
    }

    pub fn selected(&self) -> usize {
        self.view.selected[self.view.tab]
    }

    /// The rows again, after the data or the tab changed.
    pub fn rebuild(&mut self) {
        self.rows = tabs::rows(self.view.tab, &self.data);
        self.refilter();
    }

    fn refilter(&mut self) {
        let query = self.filter.as_deref().unwrap_or("").to_lowercase();
        let matches = |row: &Row| match row {
            Row::Item(i) => query.is_empty() || format!("{} {}", i.label, i.hint).to_lowercase().contains(&query),
            Row::Section(_) => false,
        };

        self.visible.clear();
        let mut section = None;
        for (index, row) in self.rows.iter().enumerate() {
            match row {
                Row::Section(_) => section = Some(index),
                item if matches(item) => {
                    if let Some(s) = section.take() {
                        self.visible.push(s);
                    }
                    self.visible.push(index);
                }
                _ => {}
            }
        }

        let current = self.selected();
        if !self.selectable(current) {
            let first = self.visible.iter().copied().find(|&i| self.selectable(i)).unwrap_or(0);
            self.view.selected[self.view.tab] = first;
        }
    }

    fn selectable(&self, index: usize) -> bool {
        matches!(self.rows.get(index), Some(Row::Item(_))) && self.visible.contains(&index)
    }

    fn step(&mut self, delta: isize) {
        let items: Vec<usize> = self.visible.iter().copied().filter(|&i| self.selectable(i)).collect();
        let Some(at) = items.iter().position(|&i| i == self.selected()) else { return };
        let next = (at as isize + delta).clamp(0, items.len() as isize - 1) as usize;
        if items[next] != self.selected() {
            self.view.selected[self.view.tab] = items[next];
            self.scroll = 0;
        }
    }

    fn switch(&mut self, tab: usize) {
        self.view.tab = tab % TITLES.len();
        self.filter = None;
        self.filtering = false;
        self.scroll = 0;
        self.rebuild();
    }

    /// An action runs, or asks its question first.
    fn perform(&mut self, action: Action) -> Flow {
        match Popup::of(action) {
            Ok(popup) => {
                self.popup = Some(popup);
                Flow::Stay
            }
            Err(Action::Run(argv)) => Flow::Run(argv),
            Err(Action::Edit(path)) => Flow::Edit(path),
            Err(Action::Exec(argv)) => {
                let stop = work::exec(argv.clone(), self.tx.clone());
                self.popup = Some(Popup::Log(Log::new(format!("$ {}", shown(&argv)), Some(stop))));
                Flow::Stay
            }
            Err(Action::Work { title, work }) => {
                work::work(work, self.tx.clone());
                self.popup = Some(Popup::Log(Log::new(title, None)));
                Flow::Stay
            }
            Err(_) => Flow::Stay,
        }
    }

    /// What runs in the app reports in.
    pub fn work_event(&mut self, event: Event) -> Flow {
        let Some(Popup::Log(log)) = &mut self.popup else { return Flow::Stay };
        match event {
            Event::Line(line) => log.lines.push(line),
            Event::Done { ok, next } => {
                log.state = if ok { LogState::Done } else { LogState::Failed };
                log.stop = None;
                if let Some(next) = next {
                    // A question the work raised replaces its pane; a line it had to say stays
                    // at the bottom.
                    self.message = log.lines.last().cloned();
                    self.popup = None;
                    return self.perform(next);
                }
            }
        }
        Flow::Stay
    }

    pub fn key(&mut self, key: KeyEvent) -> Flow {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Flow::Quit;
        }
        self.message = None;

        if let Some(popup) = &mut self.popup {
            return match popup.key(key) {
                Answer::Waiting => Flow::Stay,
                Answer::Cancel => {
                    self.popup = None;
                    Flow::Stay
                }
                Answer::Closed => {
                    self.popup = None;
                    Flow::Reload
                }
                Answer::Do(action) => {
                    self.popup = None;
                    self.perform(action)
                }
            };
        }

        if self.filtering {
            let filter = self.filter.get_or_insert_with(String::new);
            match key.code {
                KeyCode::Esc => {
                    self.filter = None;
                    self.filtering = false;
                }
                KeyCode::Enter => {
                    self.filtering = false;
                    if filter.is_empty() {
                        self.filter = None;
                    }
                }
                KeyCode::Backspace => {
                    filter.pop();
                }
                KeyCode::Char(c) => filter.push(c),
                KeyCode::Up => self.step(-1),
                KeyCode::Down => self.step(1),
                _ => {}
            }
            self.refilter();
            return Flow::Stay;
        }

        match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Esc if self.filter.is_some() => {
                self.filter = None;
                self.refilter();
            }
            KeyCode::Esc => return Flow::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Home | KeyCode::Char('g') => self.step(-(self.rows.len() as isize)),
            KeyCode::End | KeyCode::Char('G') => self.step(self.rows.len() as isize),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => self.switch(self.view.tab + TITLES.len() - 1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.switch(self.view.tab + 1),
            KeyCode::Char(c @ '1'..='9') => {
                let tab = c as usize - '1' as usize;
                if tab < TITLES.len() {
                    self.switch(tab);
                }
            }
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Char('/') => {
                self.filtering = true;
                self.filter.get_or_insert_with(String::new);
            }
            KeyCode::Char('r') => return Flow::Reload,
            KeyCode::Char('?') => self.popup = Some(Popup::Help),
            KeyCode::Enter => {
                let action = match self.rows.get(self.selected()) {
                    Some(Row::Item(item)) => item.action.clone(),
                    _ => None,
                };
                if let Some(action) = action {
                    return self.perform(action);
                }
            }
            _ => {}
        }
        Flow::Stay
    }
}
