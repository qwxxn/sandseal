//! Drawing the app: the header with where you are, the tabs, the list and what the selected
//! item is, and the keys at the bottom.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::Frame;

use super::app::App;
use super::data::{Load, Login};
use super::model::{Marker, Row, ACCENT, DIM};
use super::tabs::{project_name, TITLES};

pub fn draw(frame: &mut Frame, app: &App) {
    let [header, tabs, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    frame.render_widget(Paragraph::new(header_line(app)), header);
    draw_tabs(frame, app, tabs);
    let [left, right] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(body);
    draw_list(frame, app, left);
    draw_detail(frame, app, right);
    frame.render_widget(Paragraph::new(footer_line(app)), footer);

    if let Some(popup) = &app.popup {
        popup.render(frame, frame.area(), app.tick);
    }
}

fn header_line(app: &App) -> Line<'static> {
    let data = &app.data;
    let dot = || Span::styled("  ·  ", Style::new().fg(DIM));
    let dir = match data.project_dir.strip_prefix(&data.home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => data.project_dir.display().to_string(),
    };
    let org = match &data.org {
        Load::Ready(r) => match &r.applied {
            Some(a) => Span::styled(format!("org {}", a.config.name), Style::new().fg(ACCENT)),
            None => Span::styled("no organization", Style::new().fg(DIM)),
        },
        Load::Pending => Span::styled("organization…", Style::new().fg(DIM)),
        Load::Failed(_) => Span::styled("organization unknown", Style::new().fg(Color::Yellow)),
    };
    let profile = match &data.active {
        Some((name, _)) => Span::styled(format!("profile {name}"), Style::new().fg(ACCENT)),
        None => Span::styled("no profile", Style::new().fg(DIM)),
    };
    let login = match data.login {
        Login::In { .. } => Span::styled("logged in", Style::new().fg(Color::Green)),
        Login::Expired => Span::styled("login expired", Style::new().fg(Color::Yellow)),
        Login::Out => Span::styled("not logged in", Style::new().fg(DIM)),
    };
    Line::from(vec![
        Span::styled(
            format!(" sandseal {} ", env!("CARGO_PKG_VERSION")),
            Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(project_name(&data.project_dir), Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(format!("  {dir}"), Style::new().fg(DIM)),
        dot(),
        org,
        dot(),
        profile,
        dot(),
        login,
    ])
}

fn draw_tabs(frame: &mut Frame, app: &App, area: Rect) {
    let titles = TITLES.iter().enumerate().map(|(i, t)| format!(" {} {t} ", i + 1));
    let tabs = Tabs::new(titles)
        .select(app.view.tab)
        .style(Style::new().fg(DIM))
        .highlight_style(Style::new().fg(ACCENT).add_modifier(Modifier::BOLD | Modifier::UNDERLINED))
        .divider(" ")
        .padding("", "");
    let [line, _] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    frame.render_widget(tabs, line);
}

fn draw_list(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().fg(DIM));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = inner.width as usize;

    let mut items = Vec::new();
    let mut selected_at = None;
    for (n, &index) in app.visible.iter().enumerate() {
        match &app.rows[index] {
            Row::Section(title) => {
                if n > 0 {
                    items.push(ListItem::new(""));
                }
                items.push(ListItem::new(Line::from(Span::styled(
                    format!(" {}", title.to_uppercase()),
                    Style::new().fg(DIM).add_modifier(Modifier::BOLD),
                ))));
            }
            Row::Item(item) => {
                let selected = index == app.selected();
                if selected {
                    selected_at = Some(items.len());
                }
                let (mark, mark_style) = match item.marker {
                    Marker::On => ("●", Style::new().fg(Color::Green)),
                    Marker::Warn => ("!", Style::new().fg(Color::Yellow)),
                    Marker::None => (" ", Style::new()),
                };
                let label_width = width.saturating_sub(item.hint.chars().count() + 5);
                let label: String = item.label.chars().take(label_width).collect();
                let pad = width.saturating_sub(label.chars().count() + item.hint.chars().count() + 4);
                let hint_style = if selected { Style::new() } else { Style::new().fg(DIM) };
                let pointer = if selected { "▸" } else { " " };
                items.push(ListItem::new(Line::from(vec![
                    Span::raw(pointer),
                    Span::styled(mark, mark_style),
                    Span::raw(format!(" {label}{}", " ".repeat(pad))),
                    Span::styled(format!("{} ", item.hint), hint_style),
                ])));
            }
        }
    }
    if app.visible.is_empty() {
        items.push(ListItem::new(Span::styled(" Nothing matches the filter.", Style::new().fg(DIM))));
    }

    let list = List::new(items).highlight_style(Style::new().bg(Color::Indexed(236)).add_modifier(Modifier::BOLD));
    let mut state = ListState::default().with_selected(selected_at);
    frame.render_stateful_widget(list, inner, &mut state);
}

fn draw_detail(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .padding(ratatui::widgets::Padding::horizontal(1));
    let lines = match app.rows.get(app.selected()) {
        Some(Row::Item(item)) if app.visible.contains(&app.selected()) => item.detail.clone(),
        _ => Vec::new(),
    };
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((app.scroll, 0)).block(block);
    frame.render_widget(paragraph, area);
}

fn footer_line(app: &App) -> Line<'static> {
    if let Some(filter) = &app.filter {
        let mut spans = vec![Span::styled(" / ", Style::new().fg(Color::Black).bg(ACCENT)), Span::raw(format!(" {filter}"))];
        if app.filtering {
            spans.push(Span::styled("▏", Style::new().fg(ACCENT)));
            spans.push(Span::styled("   Enter keeps the filter   Esc clears it", Style::new().fg(DIM)));
        } else {
            spans.push(Span::styled("   Esc clears the filter", Style::new().fg(DIM)));
        }
        return Line::from(spans);
    }
    if let Some(message) = &app.message {
        return Line::from(Span::styled(format!(" {message}"), Style::new().fg(Color::Yellow)));
    }
    let key = |k: &str, what: &str| {
        vec![Span::styled(format!(" {k} "), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)), Span::styled(format!("{what}  "), Style::new().fg(DIM))]
    };
    let mut spans = Vec::new();
    for (k, what) in [("↑↓", "choose"), ("Enter", "do it"), ("←→", "tabs"), ("/", "filter"), ("r", "reload"), ("?", "help"), ("q", "quit")] {
        spans.extend(key(k, what));
    }
    Line::from(spans)
}
