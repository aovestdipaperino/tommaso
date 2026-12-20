//! Rendering the TUI with ratatui.

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, List, ListItem, Paragraph, Row, Table, Wrap};
use ratatui::Frame;

use crate::app::{App, Mode, Pane, SnapshotAction};
use crate::scan::{Kind, Safety};
use crate::units;

/// Draws one frame.
pub fn draw(f: &mut Frame, app: &App, free: Option<u64>) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(4),
            Constraint::Length(2),
        ])
        .split(f.area());

    header(f, app, free, outer[0]);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(38), Constraint::Min(30)])
        .split(outer[1]);
    categories(f, app, body[0]);
    items(f, app, body[1]);
    let selected_path = app.current().and_then(|cat| {
        cat.visible_items()
            .get(app.item_cursor)
            .map(|(item, _)| item.path.to_string_lossy().into_owned())
    });
    f.render_widget(
        path_panel(selected_path.as_deref()).scroll((app.path_scroll, 0)),
        outer[2],
    );
    footer(f, app, outer[3]);

    match &app.mode {
        Mode::Confirm { count, bytes } => modal(
            f,
            " delete? ",
            vec![
                Line::from(format!(
                    "Permanently delete {count} items ({})?",
                    units::bytes(*bytes)
                )),
                Line::from(if app.dry_run {
                    "dry-run: nothing will be touched"
                } else {
                    "this does not use the Trash"
                })
                .dim(),
                Line::from(""),
                Line::from(vec![
                    "y".bold(),
                    " yes   ".into(),
                    "any other key".bold(),
                    " cancel".into(),
                ]),
            ],
        ),
        Mode::ConfirmSnapshots(SnapshotAction::Delete(dates)) => modal(
            f,
            " tmutil ",
            vec![
                Line::from(format!(
                    "Delete {} local snapshot(s) with sudo tmutil?",
                    dates.len()
                )),
                Line::from("The TUI pauses so sudo can ask your password.").dim(),
                Line::from(""),
                Line::from(vec![
                    "y".bold(),
                    " yes   ".into(),
                    "any other key".bold(),
                    " cancel".into(),
                ]),
            ],
        ),
        Mode::ConfirmSnapshots(SnapshotAction::ThinAll) => modal(
            f,
            " tmutil ",
            vec![
                Line::from("Ask macOS to thin local snapshots (urgency 4)?"),
                Line::from("Runs: sudo tmutil thinlocalsnapshots / <free-target> 4").dim(),
                Line::from(""),
                Line::from(vec![
                    "y".bold(),
                    " yes   ".into(),
                    "any other key".bold(),
                    " cancel".into(),
                ]),
            ],
        ),
        Mode::Deleting => modal(f, " working ", vec![Line::from(app.status.clone())]),
        Mode::Browsing => {}
    }
}

fn header(f: &mut Frame, app: &App, free: Option<u64>, area: Rect) {
    let mut spans = vec![
        Span::styled(
            "tommaso",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  la scopa ficcanaso   "),
    ];
    if let Some(free) = free {
        spans.push(Span::raw(format!("free {}   ", units::bytes(free))));
    }
    spans.push(Span::raw(format!(
        "found ~{}   ",
        units::bytes(app.total_found())
    )));
    spans.push(Span::styled(
        format!("ticked {}", units::bytes(app.total_ticked())),
        Style::default().fg(Color::Green),
    ));
    if app.freed > 0 {
        spans.push(Span::raw(format!(
            "   removed ~{}",
            units::bytes(app.freed)
        )));
    }
    if app.dry_run {
        spans.push(Span::styled(
            "   DRY RUN",
            Style::default().fg(Color::Magenta).bold(),
        ));
    }
    let p = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", app.home.display())),
    );
    f.render_widget(p, area);
}

fn categories(f: &mut Frame, app: &App, area: Rect) {
    let focused = app.pane == Pane::Categories;
    let mut rows: Vec<ListItem> = app
        .categories
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let size = if c.kind == Kind::Snapshots {
                format!("{} snaps", c.items.len())
            } else {
                units::bytes(c.total())
            };
            let ticked = if c.ticked() > 0 { "•" } else { " " };
            let line = Line::from(vec![
                Span::styled(ticked, Style::default().fg(Color::Green)),
                Span::raw(format!(" {:<23}", c.kind.title())),
                Span::styled(format!("{size:>9}"), Style::default().fg(Color::Cyan)),
            ]);
            let mut item = ListItem::new(line);
            if i == app.cat_cursor {
                item = item.style(cursor_style(focused));
            }
            item
        })
        .collect();
    if let Some(k) = app.scanning {
        rows.push(ListItem::new(
            Line::from(format!("  scanning {}…", k.title())).dim(),
        ));
    }
    let list = List::new(rows).block(pane_block(" sweeps ", focused));
    let mut state = ratatui::widgets::ListState::default().with_selected(Some(app.cat_cursor));
    f.render_stateful_widget(list, area, &mut state);
}

fn items(f: &mut Frame, app: &App, area: Rect) {
    let focused = app.pane == Pane::Items;
    let Some(cat) = app.current() else {
        f.render_widget(
            Paragraph::new("waiting for the first sweep…").block(pane_block(" items ", focused)),
            area,
        );
        return;
    };
    let block = pane_block(format!(" {} ", cat.kind.title()), focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);
    f.render_widget(Paragraph::new(cat.kind.blurb()).dim(), parts[0]);

    let home = app.home.to_string_lossy().into_owned();
    let visible_items = cat.visible_items();
    let visible = parts[1].height.saturating_sub(1) as usize;
    let start = app
        .item_cursor
        .saturating_sub(visible.saturating_sub(1))
        .min(visible_items.len());
    let rows = visible_items
        .iter()
        .enumerate()
        .skip(start)
        .take(visible.max(1))
        .map(|(i, (it, depth))| {
            let path = it.path.to_string_lossy();
            let path = if *depth == 0 {
                path.strip_prefix(home.as_str())
                    .map_or_else(|| path.to_string(), |p| format!("~{p}"))
            } else {
                it.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let marker = if it.is_dir {
                if it.expanded {
                    "−"
                } else {
                    "+"
                }
            } else {
                " "
            };
            let path = format!("{}{marker} {path}", "  ".repeat(*depth));
            let size = it.bytes.map_or_else(|| "?".to_owned(), units::bytes);
            let age = it.modified.map_or_else(String::new, units::age);
            let safety_style = match it.safety {
                Safety::Safe => Style::default().fg(Color::Green),
                Safety::Review => Style::default().fg(Color::Yellow),
                Safety::Sudo => Style::default().fg(Color::Red),
            };
            let mut row = Row::new(vec![
                Cell::from(if it.ticked {
                    "[x]"
                } else if it.has_selection() {
                    "[-]"
                } else {
                    "[ ]"
                }),
                Cell::from(size).style(Style::default().fg(Color::Cyan)),
                Cell::from(age),
                Cell::from(it.safety.label()).style(safety_style),
                Cell::from(path),
                Cell::from(it.note.clone()).dim(),
            ]);
            if i == app.item_cursor {
                row = row.style(cursor_style(focused));
            }
            row
        });
    let table = Table::new(
        rows,
        [
            Constraint::Length(3),
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Fill(3),
            Constraint::Fill(2),
        ],
    )
    .header(
        Row::new(["", "size", "age", "", "path", "note"])
            .style(Style::default().add_modifier(Modifier::UNDERLINED)),
    );
    f.render_widget(table, parts[1]);
}

fn path_panel(path: Option<&str>) -> Paragraph<'_> {
    Paragraph::new(path.unwrap_or("No item selected"))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" full path — [/] scroll "),
        )
}

fn footer(f: &mut Frame, app: &App, area: Rect) {
    let keys = Line::from(vec![
        key("j/k"),
        " move  ".into(),
        key("tab"),
        " pane  ".into(),
        key("space"),
        " tick  ".into(),
        key("+"),
        " expand/collapse  ".into(),
        key("a/n"),
        " tick all safe / none  ".into(),
        key("d"),
        " delete ticked  ".into(),
        key("t"),
        " thin snapshots  ".into(),
        key("r"),
        " rescan  ".into(),
        key("q"),
        " quit".into(),
    ]);
    let status = Line::from(app.status.clone()).style(Style::default().fg(Color::Gray));
    f.render_widget(Paragraph::new(vec![keys, status]), area);
}

fn key(k: &str) -> Span<'static> {
    Span::styled(k.to_owned(), Style::default().fg(Color::Yellow).bold())
}

fn cursor_style(focused: bool) -> Style {
    if focused {
        Style::default().bg(Color::Blue).fg(Color::White)
    } else {
        Style::default().bg(Color::DarkGray)
    }
}

fn pane_block<'a>(title: impl Into<String>, focused: bool) -> Block<'a> {
    let b = Block::default().borders(Borders::ALL).title(title.into());
    if focused {
        b.border_style(Style::default().fg(Color::Yellow))
    } else {
        b
    }
}

fn modal(f: &mut Frame, title: &str, lines: Vec<Line>) {
    let area = f.area();
    let w = area.width.min(70);
    let h = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    f.render_widget(Clear, rect);
    let p = Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .alignment(Alignment::Left)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(Color::Yellow)),
        );
    f.render_widget(p, rect);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{buffer::Buffer, widgets::Widget};

    #[test]
    fn selected_category_is_visible_in_small_terminal() {
        let home = tempfile::tempdir().unwrap();
        let mut app = App::new(home.path().to_path_buf(), true);
        app.categories = Kind::ALL
            .into_iter()
            .map(|kind| crate::scan::Category {
                kind,
                items: Vec::new(),
                errors: 0,
            })
            .collect();
        app.cat_cursor = Kind::ALL.len() - 1;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| draw(frame, &app, None)).unwrap();
        let buffer = terminal.backend().buffer();
        let left: String = (0..24)
            .flat_map(|y| (0..38).map(move |x| (x, y)))
            .map(|pos| buffer[pos].symbol())
            .collect();
        assert!(left.contains("Time Machine"));
    }

    #[test]
    fn long_path_can_scroll_to_end() {
        let path = format!("/{}END", "x".repeat(100));
        let area = Rect::new(0, 0, 26, 4);
        let mut buffer = Buffer::empty(area);
        path_panel(Some(&path))
            .scroll((3, 0))
            .render(area, &mut buffer);
        let text: String = (1..3)
            .flat_map(|y| (1..25).map(move |x| (x, y)))
            .map(|pos| buffer[pos].symbol())
            .collect();
        assert!(text.contains("END"));
    }

    #[test]
    fn full_path_wraps_without_abbreviation() {
        let path = "/Users/enzo/Code/project/long-filename.txt";
        let area = Rect::new(0, 0, 26, 4);
        let mut buffer = Buffer::empty(area);
        path_panel(Some(path)).render(area, &mut buffer);
        let rendered: String = (1..3)
            .flat_map(|y| (1..25).map(move |x| (x, y)))
            .map(|pos| buffer[pos].symbol())
            .collect();
        assert_eq!(rendered.trim_end(), path);
    }

    #[test]
    fn full_path_handles_no_selection() {
        let area = Rect::new(0, 0, 26, 4);
        let mut buffer = Buffer::empty(area);
        path_panel(None).render(area, &mut buffer);
        let rendered: String = (1..25).map(|x| buffer[(x, 1)].symbol()).collect();
        assert_eq!(rendered.trim_end(), "No item selected");
    }
}
