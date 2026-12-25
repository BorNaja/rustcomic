use crate::app::{App, LayoutAreas, OptionItem, Screen, Target, ViewMode};
use crate::config;
use crate::download::{self, DownloadStatus, DownloadTask, MirrorState};
use crate::grid;
use crossterm::event::KeyCode;
use ratatui::{
    layout::{Constraint, Direction, Flex, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap,
    },
    Frame,
};
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Narrower terminals start with the list
const MIN_GRID_WIDTH: u16 = 80;
/// Borders, two title lines, and a cover of 14 lines
const CARD_HEIGHT: u16 = 18;
/// Where the values of the options start: after the marker and the label
const VALUE_COLUMN: u16 = 22;

/// Main draw function
pub fn draw(f: &mut Frame, app: &mut App) {
    let size = f.area();
    app.areas = LayoutAreas::default();

    // Main layout: header + content + footer
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header
            Constraint::Min(0),   // Content
            Constraint::Length(3), // Footer/Status
        ])
        .split(size);

    draw_header(f, app, chunks[0]);
    draw_content(f, app, chunks[1]);
    draw_footer(f, app, chunks[2]);

    draw_mirrors(f, app, size);

    // Draw help overlay if active
    if app.show_help {
        draw_help_overlay(f, size);
    }

    // Draw error popup if present
    if let Some(ref err) = app.error_message {
        draw_error_popup(f, size, err);
    }
}

fn draw_header(f: &mut Frame, app: &mut App, area: Rect) {
    let title = Line::from(vec![
        Span::styled(" rustcomic", Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
        Span::raw(concat!(" v", env!("CARGO_PKG_VERSION"))),
    ]);

    let tabs = match app.screen {
        Screen::MainMenu => 0usize,
        Screen::Search => 0usize,
        Screen::Options => 1usize,
        Screen::Results => 2usize,
        Screen::Downloads => 3usize,
    };

    let names = ["Main", "Options", "Results", "Downloads"];
    let screens = [Screen::MainMenu, Screen::Options, Screen::Results, Screen::Downloads];
    let mut left = inner(area);
    for (name, screen) in names.into_iter().zip(screens) {
        // `Tabs` puts a space on each side of a name and a divider after it
        let tab = take_left(&mut left, name.width() as u16 + 2);
        take_left(&mut left, 1);
        // Without a finished search there are no results to show
        if screen != Screen::Results || !app.results_query.is_empty() {
            app.areas.add(tab, Target::Tab(screen));
        }
    }

    let tabs_widget = Tabs::new(names)
        .block(Block::default().borders(Borders::ALL).title(title))
        .select(tabs)
        .style(Style::default().fg(Color::White))
        .highlight_style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));

    f.render_widget(tabs_widget, area);
}

fn draw_content(f: &mut Frame, app: &mut App, area: Rect) {
    match app.screen {
        Screen::MainMenu => draw_main_menu(f, app, area),
        Screen::Search => draw_search(f, app, area),
        Screen::Options => draw_options(f, app, area),
        Screen::Results => draw_results(f, app, area),
        Screen::Downloads => draw_downloads(f, app, area),
    }
}

fn draw_main_menu(f: &mut Frame, app: &mut App, area: Rect) {
    let items = vec![
        ListItem::new(if app.menu_cursor == 0 {
            Line::from(vec![
                Span::styled(" ▶ ", Style::default().fg(Color::Yellow)),
                Span::styled("Search Comics", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            ])
        } else {
            Line::from("   Search Comics")
        }),
        ListItem::new(if app.menu_cursor == 1 {
            Line::from(vec![
                Span::styled(" ▶ ", Style::default().fg(Color::Yellow)),
                Span::styled("Options", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            ])
        } else {
            Line::from("   Options")
        }),
        ListItem::new(if app.menu_cursor == 2 {
            Line::from(vec![
                Span::styled(" ▶ ", Style::default().fg(Color::Yellow)),
                Span::styled("Downloads", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                Span::raw(format!(" ({})", app.downloads.len())),
            ])
        } else {
            Line::from(format!("   Downloads ({})", app.downloads.len()))
        }),
        ListItem::new(if app.menu_cursor == 3 {
            Line::from(vec![
                Span::styled(" ▶ ", Style::default().fg(Color::Yellow)),
                Span::styled("Quit", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
            ])
        } else {
            Line::from("   Quit")
        }),
    ];

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Main Menu ")
                .border_style(Style::default().fg(Color::Magenta)),
        );

    add_rows(&mut app.areas, inner(area), 0..4, Target::Menu);
    f.render_widget(list, area);
}

fn draw_search(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Search input
            Constraint::Length(1), // Buttons
            Constraint::Min(0),   // Info
        ])
        .split(area);

    // Search input
    let search_input = Paragraph::new("> ")
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Search (Enter to search, Esc to go back) ")
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .style(Style::default().fg(Color::White));

    f.render_widget(search_input, chunks[0]);

    let mut text_area = inner(chunks[0]);
    take_left(&mut text_area, 2);
    let popup = app.has_popup();
    draw_input(f, &mut app.areas, text_area, &app.search_query, app.search_cursor, popup, Target::SearchText);

    draw_buttons(
        f,
        &mut app.areas,
        chunks[1],
        &[("[Enter] Search", KeyCode::Enter), ("[Esc] Back", KeyCode::Esc)],
    );

    // Info panel
    let info_text = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Tips:", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        Line::from("  • Type your search query and press Enter"),
        Line::from("  • Use Esc to go back to the main menu"),
        Line::from("  • Results come from getcomics.org"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Current filters:", Style::default().fg(Color::Cyan)),
        ]),
        Line::from(format!("    Date: {}", app.config.date.map_or("None".to_string(), |y| y.to_string()))),
        Line::from(format!("    Min issue: {}", app.config.min.map_or("None".to_string(), |n| n.to_string()))),
        Line::from(format!("    Max issue: {}", app.config.max.map_or("None".to_string(), |n| n.to_string()))),
    ];

    let info = Paragraph::new(info_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Info ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: false });

    f.render_widget(info, chunks[2]);
}

/// A line of text with its cursor, scrolled to keep the cursor in view
fn draw_input(
    f: &mut Frame,
    areas: &mut LayoutAreas,
    area: Rect,
    text: &str,
    cursor: usize,
    popup: bool,
    target: Target,
) {
    if area.is_empty() {
        return;
    }
    let column = text[..cursor].width() as u16;
    let scroll = column.saturating_sub(area.width - 1);
    f.render_widget(Paragraph::new(text).scroll((0, scroll)), area);
    if !popup {
        f.set_cursor_position(Position::new(area.x + column - scroll, area.y));
    }
    areas.text_scroll = scroll;
    areas.add(area, target);
}

fn draw_options(f: &mut Frame, app: &mut App, area: Rect) {
    // The hint goes first when height is short
    let hint_height = match area.height {
        14.. => 4,
        9.. => 3,
        _ => 1,
    };
    let [buttons_area, list_area, hint_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(hint_height)]).areas(area);

    let item = OptionItem::ALL[app.options_cursor];
    let buttons = if app.editing.is_some() {
        vec![("[Enter] Apply", KeyCode::Enter), ("[Esc] Cancel", KeyCode::Esc)]
    } else {
        let mut buttons = vec![("[s] Save defaults", KeyCode::Char('s')), ("[r] Reset defaults", KeyCode::Char('r'))];
        match item {
            OptionItem::Date => buttons.push(("[d] Next year", KeyCode::Char('d'))),
            OptionItem::Min | OptionItem::Max => {
                buttons.extend([("[-] Less", KeyCode::Char('-')), ("[+] More", KeyCode::Char('+'))]);
            }
            _ => {}
        }
        buttons.push(("[Esc] Back", KeyCode::Esc));
        buttons
    };
    draw_buttons(f, &mut app.areas, buttons_area, &buttons);

    // The option of each row of the list; a heading has none
    let mut rows = Vec::new();
    let mut lines = Vec::new();
    for (index, item) in OptionItem::ALL.into_iter().enumerate() {
        let heading = match item {
            OptionItem::Date => Some("Search Filters"),
            OptionItem::OutputDir => Some("Downloads & Organization"),
            OptionItem::DefaultView => Some("Display"),
            _ => None,
        };
        if let Some(heading) = heading {
            let style = Style::default().fg(Color::Green).add_modifier(Modifier::BOLD);
            lines.push(ListItem::new(Line::styled(format!(" {heading}"), style)));
            rows.push(None);
        }
        lines.push(ListItem::new(option_line(app, item, index == app.options_cursor)));
        rows.push(Some(index));
    }

    let cursor_row = rows.iter().position(|r| *r == Some(app.options_cursor)).unwrap_or(0);
    app.options_state.select(Some(cursor_row));
    // Scrolling up brings the heading above the cursor along
    if app.options_state.offset() >= cursor_row {
        *app.options_state.offset_mut() = cursor_row.saturating_sub(1);
    }

    let unsaved = if app.unsaved() { "* (unsaved) " } else { "" };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Options (Esc/b to go back) {unsaved}"))
        .border_style(Style::default().fg(Color::Green));
    let inside = block.inner(list_area);
    f.render_stateful_widget(List::new(lines).block(block), list_area, &mut app.options_state);

    app.areas.viewport = list_area;
    let popup = app.has_popup();
    for (row, option) in inside.rows().zip(rows.into_iter().skip(app.options_state.offset())) {
        let Some(index) = option else { continue };
        app.areas.add(row, Target::Option(index));
        if let Some(edit) = app.editing.as_ref().filter(|_| index == app.options_cursor) {
            let mut value = row;
            take_left(&mut value, VALUE_COLUMN);
            draw_input(f, &mut app.areas, value, &edit.text, edit.cursor, popup, Target::FieldText);
        }
    }

    let hint = match app.editing.as_ref().and_then(|e| e.error.as_ref()) {
        Some(error) => Line::styled(error.clone(), Style::default().fg(Color::Red)),
        None => Line::styled(option_hint(app, item), Style::default().fg(Color::Gray)),
    };
    let mut paragraph = Paragraph::new(hint).wrap(Wrap { trim: false });
    if hint_height > 1 {
        paragraph = paragraph.block(Block::bordered().border_style(Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(paragraph, hint_area);
}

fn option_line(app: &mut App, item: OptionItem, cursor: bool) -> Line<'static> {
    let style = Style::default().fg(if cursor { Color::Yellow } else { Color::White });
    let marker = Span::styled(if cursor { " ▶ " } else { "   " }, Style::default().fg(Color::Yellow));
    let label = match item {
        OptionItem::Date => "From year",
        OptionItem::Min => "Min issue",
        OptionItem::Max => "Max issue",
        OptionItem::OutputDir => "Output directory",
        OptionItem::CleanFilenames => "Clean filenames",
        OptionItem::AutoUnzip => "Unpack .zip packs",
        OptionItem::ConvertCbr => "Convert .cbr → .cbz",
        OptionItem::GroupBySeries => "Group by series",
        OptionItem::UseLocalStaging => "Local staging",
        OptionItem::StagingDir => "Staging directory",
        OptionItem::DefaultView => "Results view",
    };
    let dim = Style::default().fg(Color::DarkGray);

    if let Some(&mut on) = item.flag(&mut app.config) {
        let check = if on { "[x] " } else { "[ ] " };
        let tool = match (item, app.extractor) {
            (OptionItem::ConvertCbr, Some(extractor)) => format!(" (using {})", extractor.name()),
            (OptionItem::ConvertCbr, None) => " (no unrar/7z/bsdtar found)".to_string(),
            _ => String::new(),
        };
        return Line::from(vec![
            marker,
            Span::styled(check, Style::default().fg(Color::Cyan)),
            Span::styled(label, style),
            Span::styled(tool, dim),
        ]);
    }

    let editing = app.editing.as_ref().is_some_and(|e| e.item == item);
    let number = |n: Option<u32>| n.map_or("None".to_string(), |n| n.to_string());
    let value = match item {
        // The input is drawn over this
        _ if editing => Span::raw(""),
        OptionItem::Date => Span::raw(number(app.config.date)),
        OptionItem::Min => Span::raw(number(app.config.min)),
        OptionItem::Max => Span::raw(number(app.config.max)),
        OptionItem::DefaultView => Span::raw(match app.config.view {
            None => "Auto",
            Some(ViewMode::List) => "List",
            Some(ViewMode::Grid) => "Grid",
            Some(ViewMode::Scroll) => "Scroll",
        }),
        _ => match item.text(&mut app.config) {
            Some(text) if !text.is_empty() => Span::raw(text.clone()),
            _ => Span::styled("(system temp)", dim),
        },
    };
    let width = usize::from(VALUE_COLUMN) - marker.width();
    let value = if value.style == dim { value } else { value.style(Style::default().fg(Color::Cyan)) };
    Line::from(vec![marker, Span::styled(format!("{label:<width$}"), style), value])
}

/// What the option under the cursor does
fn option_hint(app: &App, item: OptionItem) -> String {
    let staging = config::short(&app.config.staging_root());
    match item {
        OptionItem::Date => "Only show results from this year or later. d cycles.".into(),
        OptionItem::Min => "Only show issues with this number or higher. +/- changes.".into(),
        OptionItem::Max => "Only show issues with this number or lower. +/- changes.".into(),
        OptionItem::OutputDir => "Where comics are saved. Enter edits; ~ is expanded.".into(),
        OptionItem::CleanFilenames => "Strip scanner tags and URL encoding from file names.".into(),
        OptionItem::AutoUnzip => "Unpack .zip packs; a .zip of only images is renamed to .cbz.".into(),
        OptionItem::ConvertCbr => match app.extractor {
            Some(extractor) => format!("Repack .cbr files as .cbz using {}.", extractor.name()),
            None => "No unrar/7z/bsdtar found: only .cbr files that are zips convert.".into(),
        },
        OptionItem::GroupBySeries => "Save to <output>/<series>/ instead of <output>/<file name>/.".into(),
        OptionItem::UseLocalStaging => format!("Work in {staging}, then move to the output directory."),
        OptionItem::DefaultView => "Results open in this view; v switches. Auto: grid from 80 columns. Enter changes.".into(),
        OptionItem::StagingDir => {
            let off = if app.config.use_local_staging { "" } else { " (local staging is off)" };
            let blank = if app.config.staging_dir.trim().is_empty() { "Blank uses " } else { "Work goes into " };
            format!("{blank}{staging}{off}")
        }
    }
}

fn draw_results(f: &mut Frame, app: &mut App, area: Rect) {
    let [buttons_area, area] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    app.view_mode = app.wanted_view().unwrap_or(if f.area().width >= MIN_GRID_WIDTH {
        ViewMode::Grid
    } else {
        ViewMode::List
    });
    let mut buttons = vec![
        ("[v] List | Grid | Scroll", KeyCode::Char('v')),
        ("[p] Prev", KeyCode::Char('p')),
        ("[n] Next", KeyCode::Char('n')),
        ("[Enter] Download", KeyCode::Enter),
        ("[a] All", KeyCode::Char('a')),
        ("[Esc] Back", KeyCode::Esc),
    ];
    // Scrolling turns the pages
    if app.view_mode == ViewMode::Scroll {
        buttons.retain(|(_, key)| !matches!(key, KeyCode::Char('p' | 'n')));
    }
    draw_buttons(f, &mut app.areas, buttons_area, &buttons);
    let (column, width) = match app.view_mode {
        ViewMode::List => (5, 4),
        ViewMode::Grid => (12, 4),
        ViewMode::Scroll => (19, 6),
    };
    let active = Rect::new(buttons_area.x + column, buttons_area.y, width, 1);
    f.buffer_mut().set_style(
        active.intersection(buttons_area),
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
    );
    app.areas.viewport = area;

    if app.comics.is_empty() {
        let next = if app.view_mode == ViewMode::Scroll { "Scroll down" } else { "Press n" };
        let text = format!("No results on this page match the filters. {next} for the next page.");
        let no_results = Paragraph::new(text)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" No Results ")
                    .border_style(Style::default().fg(Color::Red)),
            );
        f.render_widget(no_results, area);
        return;
    }

    let pages = if app.first_page == app.current_page {
        format!("Page {}", app.current_page)
    } else {
        format!("Pages {}-{}", app.first_page, app.current_page)
    };
    let title = format!(" Results: {} ({pages}) - Space: select ", app.results_query);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(Color::Magenta));
    f.render_widget(block, area);

    match app.view_mode {
        ViewMode::List => draw_results_list(f, app, inner(area)),
        ViewMode::Grid | ViewMode::Scroll => draw_results_grid(f, app, inner(area)),
    }
}

/// The list has no covers: it is the compact view
fn draw_results_list(f: &mut Frame, app: &mut App, area: Rect) {
    let items: Vec<ListItem> = app
        .comics
        .iter()
        .enumerate()
        .map(|(i, comic)| {
            let selected = app.selected_indices.contains(&i);
            let cursor = app.results_state.selected() == Some(i);

            let marker = match (cursor, selected) {
                (true, true) => "▶●",
                (true, false) => "▶○",
                (false, true) => " ●",
                (false, false) => " ○",
            };

            let text_style = if cursor {
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };

            // Truncate title to fit
            let max_title_len = area.width.saturating_sub(8) as usize;
            let title = truncate_to_width(&comic.title, max_title_len);

            ListItem::new(Line::from(vec![
                Span::styled(format!("{} ", marker), Style::default().fg(Color::Yellow)),
                Span::styled(format!("{:<3}", i + 1), Style::default().fg(Color::DarkGray)),
                Span::styled(title, text_style),
            ]))
        })
        .collect();

    f.render_stateful_widget(List::new(items), area, &mut app.results_state);

    let visible = visible_rows(area, &app.results_state, app.comics.len());
    add_rows(&mut app.areas, area, visible.clone(), Target::Result);
    let marks = Rect { width: area.width.min(3), ..area };
    add_rows(&mut app.areas, marks, visible, Target::ResultMark);
}

fn draw_results_grid(f: &mut Frame, app: &mut App, area: Rect) {
    if area.is_empty() {
        return;
    }
    let columns = grid::columns(area.width);
    let card_height = CARD_HEIGHT.min(area.height);
    let visible_rows = usize::from(area.height / card_height);
    let cursor = app.results_state.selected().unwrap_or(0);
    let rows = app.comics.len().div_ceil(columns);
    app.grid_columns = columns;
    app.grid_scroll_row = grid::scroll(app.grid_scroll_row, cursor / columns, rows, visible_rows);

    let card_width = area.width / columns as u16;
    let first = app.grid_scroll_row * columns;
    let visible = first..app.comics.len().min(first + visible_rows * columns);
    let on_screen: Vec<&str> = app.comics[visible.clone()].iter().filter_map(|c| c.thumbnail_url.as_deref()).collect();
    app.covers.trim(&on_screen);
    for (position, index) in visible.enumerate() {
        let card = Rect {
            x: area.x + (position % columns) as u16 * card_width,
            y: area.y + (position / columns) as u16 * card_height,
            width: card_width,
            height: card_height,
        };
        draw_card(f, app, card, index, index == cursor);
    }
}

fn draw_card(f: &mut Frame, app: &mut App, area: Rect, index: usize, cursor: bool) {
    let comic = &app.comics[index];
    let selected = app.selected_indices.contains(&index);
    let (border, text) = if cursor {
        (Style::default().fg(Color::Yellow), Style::default().fg(Color::White).add_modifier(Modifier::BOLD))
    } else {
        (Style::default().fg(Color::DarkGray), Style::default().fg(Color::White))
    };
    let mark = if selected { " ● " } else { " ○ " };
    let block = Block::bordered()
        .title(Line::from(vec![
            Span::styled(mark, Style::default().fg(Color::Yellow)),
            Span::styled(format!("{} ", index + 1), border),
        ]))
        .border_style(border);
    f.render_widget(block, area);

    app.areas.add(area, Target::Result(index));
    let mark_area = Rect::new(area.x + 1, area.y, mark.width() as u16, 1);
    app.areas.add(mark_area.intersection(area), Target::ResultMark(index));

    let [cover, title] = Layout::vertical([Constraint::Min(0), Constraint::Length(2)]).areas(inner(area));
    let lines = two_lines(&comic.title, title.width.into()).map(Line::from);
    f.render_widget(Paragraph::new(lines.to_vec()).centered().style(text), title);

    // A popup drawn over an image would leave holes in it, or be hidden by it
    if !app.has_popup() && !cover.is_empty() {
        let url = app.comics[index].thumbnail_url.as_deref();
        app.covers.draw(f, cover, url);
    }
}

fn draw_downloads(f: &mut Frame, app: &mut App, area: Rect) {
    if app.downloads.is_empty() {
        let no_downloads = Paragraph::new("No active downloads.\n\nGo to Search to find and download comics.")
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Downloads ")
                    .border_style(Style::default().fg(Color::Cyan)),
            )
            .wrap(Wrap { trim: false });
        f.render_widget(no_downloads, area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Buttons
            Constraint::Min(0),
            Constraint::Length(3),
        ])
        .split(area);

    draw_buttons(
        f,
        &mut app.areas,
        chunks[0],
        &[
            ("[c] Cancel", KeyCode::Char('c')),
            ("[d] Clear finished", KeyCode::Char('d')),
            ("[v] Show URL", KeyCode::Char('v')),
            ("[Esc] Back", KeyCode::Esc),
        ],
    );

    let items: Vec<ListItem> = app
        .downloads
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let cursor = app.downloads_state.selected() == Some(i);
            let marker = if cursor { "▶" } else { " " };

            let status_style = match task.status {
                DownloadStatus::Pending => Style::default().fg(Color::DarkGray),
                DownloadStatus::Downloading | DownloadStatus::Extracting => Style::default().fg(Color::Cyan),
                DownloadStatus::Completed => Style::default().fg(Color::Green),
                DownloadStatus::LinksSaved => Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                DownloadStatus::Failed => Style::default().fg(Color::Red),
                DownloadStatus::Cancelled => Style::default().fg(Color::Yellow),
            };

            let status = match (task.active_mirror(), task.saved.as_ref().and_then(|s| s.files)) {
                (Some(mirror), _) if task.status == DownloadStatus::Downloading => format!("[{} ({mirror})]", task.status),
                (_, Some(1)) => format!("[{} (1 file)]", task.status),
                (_, Some(files)) => format!("[{} ({files} files)]", task.status),
                _ => format!("[{}]", task.status),
            };
            let folder = task.saved.as_ref().map_or(String::new(), |s| format!(" {}", s.folder.display()));

            let progress = if task.total_bytes > 0 {
                format!(" {:.1}%", task.progress_percent())
            } else {
                String::new()
            };

            let size_info = if task.total_bytes > 0 {
                format!(
                    " {}/{}",
                    download::format_bytes(task.bytes_downloaded),
                    download::format_bytes(task.total_bytes)
                )
            } else if task.bytes_downloaded > 0 {
                format!(" {}", download::format_bytes(task.bytes_downloaded))
            } else {
                String::new()
            };

            // Borders, marker and gap; the title makes room for the status and progress
            let used = 7 + status.width() + progress.width() + size_info.width() + folder.width();
            let max_title_len = usize::from(area.width).saturating_sub(used).max(12);
            let title = truncate_to_width(&task.title, max_title_len);

            let error_info = if let Some(ref err) = task.error {
                // Only a failed download is an error; the rest is information
                let color = if task.status == DownloadStatus::Failed { Color::Red } else { Color::Yellow };
                Span::styled(format!(" - {}", err), Style::default().fg(color))
            } else {
                Span::raw("")
            };

            ListItem::new(Line::from(vec![
                Span::styled(format!(" {} ", marker), Style::default().fg(Color::Yellow)),
                Span::styled(title, Style::default().fg(Color::White)),
                Span::raw("  "),
                Span::styled(status, status_style),
                Span::styled(progress, Style::default().fg(Color::Cyan)),
                Span::styled(size_info, Style::default().fg(Color::DarkGray)),
                Span::styled(folder, Style::default().fg(Color::Gray)),
                error_info,
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Downloads ")
                .border_style(Style::default().fg(Color::Cyan)),
        );

    f.render_stateful_widget(list, chunks[1], &mut app.downloads_state);

    app.areas.viewport = chunks[1];
    let rows = inner(chunks[1]);
    let visible = visible_rows(rows, &app.downloads_state, app.downloads.len());
    add_rows(&mut app.areas, rows, visible, Target::Download);

    // Summary bar
    let completed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Completed).count();
    let links = app.downloads.iter().filter(|t| t.status == DownloadStatus::LinksSaved).count();
    let failed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Failed).count();
    let active = app
        .downloads
        .iter()
        .filter(|t| matches!(t.status, DownloadStatus::Downloading | DownloadStatus::Extracting))
        .count();

    let summary = Paragraph::new(Line::from(vec![
        Span::styled(" Total: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", app.downloads.len()), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled("Active: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", active), Style::default().fg(Color::Cyan)),
        Span::raw("  "),
        Span::styled("Done: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", completed), Style::default().fg(Color::Green)),
        Span::raw("  "),
        Span::styled("Links: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", links), Style::default().fg(Color::Magenta)),
        Span::raw("  "),
        Span::styled("Failed: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", failed), Style::default().fg(Color::Red)),
    ]))
    .block(Block::default().borders(Borders::ALL).title(" Summary "));

    f.render_widget(summary, chunks[2]);
}

/// Every mirror of the selected download, with its URL and what became of it
fn draw_mirrors(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(scroll) = app.mirrors_scroll else { return };
    let Some(task) = app.downloads.get(app.downloads_state.selected().unwrap_or(0)) else { return };
    let popup = centered_rect(100, 80, area);
    let lines = mirror_lines(task, popup.width.max(1).into());

    let visible = popup.height.saturating_sub(2);
    let scroll = scroll.min((lines.len() as u16).saturating_sub(visible));
    app.mirrors_scroll = Some(scroll);

    // No side borders, so that selecting a wrapped URL picks up nothing else
    let block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .title(" Mirrors (↑↓ scroll, other keys close) ")
        .border_style(Style::default().fg(Color::Yellow))
        .style(Style::default().bg(Color::Black));
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)).block(block), popup);
}

/// Cut into lines here, so that the number of lines to scroll through is known
fn mirror_lines(task: &DownloadTask, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut push = |text: &str, color: Color| {
        let chars: Vec<char> = text.chars().collect();
        for part in chars.chunks(width) {
            lines.push(Line::styled(part.iter().collect::<String>(), Style::default().fg(color)));
        }
    };
    push(&task.title, Color::White);
    push("Page:", Color::DarkGray);
    push(&task.url, Color::White);
    if let Some(path) = &task.links_file {
        push("Links saved to:", Color::Magenta);
        push(&path.display().to_string(), Color::White);
    }
    if let Some(saved) = &task.saved {
        push("Saved to:", Color::Green);
        push(&saved.folder.display().to_string(), Color::White);
    }
    if let (DownloadStatus::Failed, Some(error)) = (&task.status, &task.error) {
        push(error, Color::Red);
    }
    for (mirror, state) in &task.mirrors {
        let (outcome, color) = match state {
            MirrorState::Untried => ("not tried".to_string(), Color::DarkGray),
            MirrorState::Trying if task.status == DownloadStatus::Downloading => ("downloading".to_string(), Color::Cyan),
            MirrorState::Trying if task.status == DownloadStatus::Extracting => ("extracting".to_string(), Color::Cyan),
            MirrorState::Trying => ("stopped".to_string(), Color::Yellow),
            MirrorState::Succeeded => ("succeeded".to_string(), Color::Green),
            MirrorState::Failed(reason) => (format!("failed: {reason}"), Color::Red),
            MirrorState::External => ("external, open in a browser".to_string(), Color::Magenta),
        };
        push(&format!("{} - {outcome}", mirror.label), color);
        push(&mirror.url, Color::White);
    }
    lines
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let notice = app.notice.as_ref().filter(|_| app.screen == Screen::Options);
    let status = if let Some(notice) = notice {
        Line::styled(format!(" ✓ {notice}"), Style::default().fg(Color::Green))
    } else if app.is_loading {
        Line::from(vec![
            Span::styled(" ⏳ ", Style::default().fg(Color::Yellow)),
            Span::styled(&app.status_message, Style::default().fg(Color::Yellow)),
        ])
    } else if !app.status_message.is_empty() {
        Line::from(vec![
            Span::styled(" ℹ ", Style::default().fg(Color::Cyan)),
            Span::styled(&app.status_message, Style::default().fg(Color::White)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" ? ", Style::default().fg(Color::DarkGray)),
            Span::styled("help", Style::default().fg(Color::DarkGray)),
            Span::raw("  "),
            Span::styled(" ↑↓ ", Style::default().fg(Color::DarkGray)),
            Span::styled("navigate", Style::default().fg(Color::DarkGray)),
            Span::raw("  "),
            Span::styled(" Enter ", Style::default().fg(Color::DarkGray)),
            Span::styled("select", Style::default().fg(Color::DarkGray)),
            Span::raw("  "),
            Span::styled(" Esc ", Style::default().fg(Color::DarkGray)),
            Span::styled("back", Style::default().fg(Color::DarkGray)),
            Span::raw("  "),
            Span::styled(" Ctrl+C ", Style::default().fg(Color::DarkGray)),
            Span::styled("quit", Style::default().fg(Color::DarkGray)),
        ])
    };

    let footer = Paragraph::new(status)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Status ")
                .border_style(Style::default().fg(Color::DarkGray)),
        );

    f.render_widget(footer, area);
}

fn draw_help_overlay(f: &mut Frame, area: Rect) {
    let help_text = vec![
        Line::from(""),
        Line::from(vec![Span::styled("  Keyboard Shortcuts", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))]),
        Line::from(""),
        Line::from("  Mouse:"),
        Line::from("    Click        Select an item or press a button"),
        Line::from("    Double-click Toggle a result (or click its ○)"),
        Line::from("    Wheel        Scroll lists"),
        Line::from(""),
        Line::from("  Navigation:"),
        Line::from("    ↑/k, ↓/j    Move cursor up/down"),
        Line::from("    Enter        Confirm/Select"),
        Line::from("    Esc          Go back"),
        Line::from("    Ctrl+C       Quit application"),
        Line::from("    ?            Toggle this help"),
        Line::from(""),
        Line::from("  Results Screen:"),
        Line::from("    v            Switch between list, grid and scroll"),
        Line::from("    ←/h, →/l     Move cursor left/right (grid, scroll)"),
        Line::from("    Space        Toggle selection"),
        Line::from("    a            Select all"),
        Line::from("    n            Next page"),
        Line::from("    p            Previous page"),
        Line::from("    Enter        Download selected"),
        Line::from(""),
        Line::from("  Downloads Screen:"),
        Line::from("    c            Cancel selected download"),
        Line::from("    d            Clear completed/failed"),
        Line::from("    v            View mirrors and URLs"),
        Line::from(""),
        Line::from("  Options Screen:"),
        Line::from("    Space/Enter  Toggle or edit the option"),
        Line::from("    d, +/-       Change a search filter"),
        Line::from("    s            Save as defaults"),
        Line::from("    r            Reset to built-in defaults"),
        Line::from("    Enter/Esc    Apply or cancel an edit"),
    ];

    let [popup_area] = Layout::vertical([Constraint::Length(help_text.len() as u16 + 2)])
        .flex(Flex::Center)
        .areas(centered_rect(60, 100, area));
    f.render_widget(Clear, popup_area);

    let help = Paragraph::new(help_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Help (?, Esc or click to close) ")
                .border_style(Style::default().fg(Color::Yellow))
                .style(Style::default().bg(Color::Black)),
        )
        .wrap(Wrap { trim: false });

    f.render_widget(help, popup_area);
}

fn draw_error_popup(f: &mut Frame, area: Rect, error: &str) {
    let popup_area = centered_rect(60, 40, area);
    f.render_widget(Clear, popup_area);

    let error_text = Paragraph::new(vec![
        Line::from(""),
        Line::from(vec![Span::styled("  ⚠ Error", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))]),
        Line::from(""),
        Line::from(format!("  {}", error)),
        Line::from(""),
        Line::from(vec![Span::styled("  Press any key or click to dismiss", Style::default().fg(Color::DarkGray))]),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Error ")
            .border_style(Style::default().fg(Color::Red))
            .style(Style::default().bg(Color::Black)),
    )
    .wrap(Wrap { trim: false });

    f.render_widget(error_text, popup_area);
}

/// Draw a row of buttons that act like keys. One that does not fit is left out.
fn draw_buttons(f: &mut Frame, areas: &mut LayoutAreas, mut area: Rect, buttons: &[(&str, KeyCode)]) {
    for &(label, key) in buttons {
        let width = label.width() as u16 + 2;
        if width > area.width {
            return;
        }
        let button = take_left(&mut area, width);
        take_left(&mut area, 1);
        let style = Style::default().fg(Color::White).bg(Color::DarkGray);
        f.render_widget(Paragraph::new(format!(" {label} ")).style(style), button);
        areas.add(button, Target::Key(key));
    }
}

/// The area inside a border
fn inner(area: Rect) -> Rect {
    Block::bordered().inner(area)
}

/// Cut `width` columns, or what is left, off the left side of `area`
fn take_left(area: &mut Rect, width: u16) -> Rect {
    let width = width.min(area.width);
    let left = Rect { width, ..*area };
    area.x += width;
    area.width -= width;
    left
}

/// The items of a list of `len` that were just drawn into `rows`
fn visible_rows(rows: Rect, state: &ListState, len: usize) -> Range<usize> {
    state.offset()..len.min(state.offset() + usize::from(rows.height))
}

/// Make each one-line item drawn from the top of `rows` clickable
fn add_rows(areas: &mut LayoutAreas, rows: Rect, items: Range<usize>, target: fn(usize) -> Target) {
    for (row, item) in rows.rows().zip(items) {
        areas.add(row, target(item));
    }
}

/// Shorten `text` to at most `max` terminal columns, ending in "..." when cut
fn truncate_to_width(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_string();
    }
    let dots = &"..."[..max.min(3)];
    let mut used = dots.len();
    let mut out = String::new();
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > max {
            break;
        }
        out.push(c);
    }
    out + dots
}

/// Split `text` into two lines of at most `max` columns, between words if possible
fn two_lines(text: &str, max: usize) -> [String; 2] {
    if text.width() <= max {
        return [text.to_string(), String::new()];
    }
    let mut used = 0;
    let fits = text
        .char_indices()
        .find(|(_, c)| {
            used += c.width().unwrap_or(0);
            used > max
        })
        .map_or(text.len(), |(i, _)| i);
    // A space right after the part that fits is a good place too
    let split = if text[fits..].starts_with(' ') {
        fits
    } else {
        text[..fits].rfind(' ').filter(|&i| i > 0).unwrap_or(fits)
    };
    [text[..split].to_string(), truncate_to_width(text[split..].trim_start(), max)]
}

/// Helper to create a centered rectangle
fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::ComicResult;
    use clap::Parser;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn truncates_by_display_width() {
        assert_eq!(truncate_to_width("Batman – Faces", 14), "Batman – Faces");
        assert_eq!(truncate_to_width("Batman – Faces", 11), "Batman –...");
        assert_eq!(truncate_to_width("漫画漫画", 6), "漫...");
        for max in 0..14 {
            assert!(truncate_to_width("Batman – Faces", max).width() <= max);
        }
    }

    #[test]
    fn splits_titles_into_two_lines() {
        let split = |text, max| two_lines(text, max).join("|");
        assert_eq!(split("Batman", 6), "Batman|");
        assert_eq!(split("Batman Faces", 6), "Batman|Faces");
        assert_eq!(split("Batman – Faces (TPB)", 10), "Batman –|Faces (...");
        assert_eq!(split("漫画漫画漫画漫画", 5), "漫画|漫...");
        for max in 0..14 {
            assert!(two_lines("Bat – 漫画 Faces", max).iter().all(|line| line.width() <= max));
        }
    }

    fn screen(app: &mut App, width: u16) -> String {
        screen_of(app, width, 24)
    }

    fn screen_of(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn results_draw_at_any_width_and_scroll() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.screen = Screen::Results;
        app.comics = (0..30)
            .map(|i| ComicResult { title: format!("T{i} – Long – Title – Here"), page_url: String::new(), thumbnail_url: None })
            .collect();
        for view in [ViewMode::List, ViewMode::Grid, ViewMode::Scroll] {
            app.view_choice = Some(view);
            app.results_state.select(Some(0));
            for width in 1..120 {
                for height in [1, 5, 8, 9, 10, 12, 24, 60] {
                    screen_of(&mut app, width, height);
                }
            }
            assert!(!screen(&mut app, 100).contains("T25"));
            app.results_state.select(Some(25));
            assert!(screen(&mut app, 100).contains("T25"));
        }
    }
}
