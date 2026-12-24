use crate::app::{App, Screen};
use crate::download::{self, DownloadStatus};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, Borders, Clear, List, ListItem, Paragraph, Tabs, Wrap,
    },
    Frame,
};

/// Main draw function
pub fn draw(f: &mut Frame, app: &App) {
    let size = f.area();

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

    // Draw help overlay if active
    if app.show_help {
        draw_help_overlay(f, size);
    }

    // Draw error popup if present
    if let Some(ref err) = app.error_message {
        draw_error_popup(f, size, err);
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let title = Line::from(vec![
        Span::styled(" GetComics ", Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
        Span::styled("TUI", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw(" v0.1.0"),
    ]);

    let tabs = match app.screen {
        Screen::MainMenu => 0usize,
        Screen::Search => 0usize,
        Screen::Options => 1usize,
        Screen::Results => 2usize,
        Screen::Downloads => 3usize,
    };

    let tabs_widget = Tabs::new(vec!["Main", "Options", "Results", "Downloads"])
        .block(Block::default().borders(Borders::ALL).title(title))
        .select(tabs)
        .style(Style::default().fg(Color::White))
        .highlight_style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));

    f.render_widget(tabs_widget, area);
}

fn draw_content(f: &mut Frame, app: &App, area: Rect) {
    match app.screen {
        Screen::MainMenu => draw_main_menu(f, app, area),
        Screen::Search => draw_search(f, app, area),
        Screen::Options => draw_options(f, app, area),
        Screen::Results => draw_results(f, app, area),
        Screen::Downloads => draw_downloads(f, app, area),
    }
}

fn draw_main_menu(f: &mut Frame, app: &App, area: Rect) {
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

    f.render_widget(list, area);
}

fn draw_search(f: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Search input
            Constraint::Min(0),   // Info
        ])
        .split(area);

    // Search input
    let search_text = format!("> {}_", app.search_query);
    let search_input = Paragraph::new(search_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Search (Enter to search, Esc to go back) ")
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .style(Style::default().fg(Color::White));

    f.render_widget(search_input, chunks[0]);

    // Info panel
    let info_text = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Tips:", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        Line::from("  • Type your search query and press Enter"),
        Line::from("  • Use Esc to go back to the main menu"),
        Line::from("  • Results will show download links from getcomics.org"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Current filters:", Style::default().fg(Color::Cyan)),
        ]),
        Line::from(format!("    Date: {}", app.date_filter.map_or("None".to_string(), |y| y.to_string()))),
        Line::from(format!("    Min issue: {}", app.min_issue.map_or("None".to_string(), |n| n.to_string()))),
        Line::from(format!("    Max issue: {}", app.max_issue.map_or("None".to_string(), |n| n.to_string()))),
        Line::from(format!("    Results per page: {}", app.num_results)),
    ];

    let info = Paragraph::new(info_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Info ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: false });

    f.render_widget(info, chunks[1]);
}

fn draw_options(f: &mut Frame, app: &App, area: Rect) {
    let items = vec![
        make_option_line(
            0,
            app.options_cursor,
            "Date filter (YYYY)",
            &app.date_filter.map_or("None".to_string(), |y| y.to_string()),
            "d to cycle",
        ),
        make_option_line(
            1,
            app.options_cursor,
            "Download path",
            &app.download_path.display().to_string(),
            "",
        ),
        make_option_line(
            2,
            app.options_cursor,
            "Min issue",
            &app.min_issue.map_or("None".to_string(), |n| n.to_string()),
            "+/- to change",
        ),
        make_option_line(
            3,
            app.options_cursor,
            "Max issue",
            &app.max_issue.map_or("None".to_string(), |n| n.to_string()),
            "+/- to change",
        ),
        make_option_line(
            4,
            app.options_cursor,
            "Results per page",
            &app.num_results.to_string(),
            "+/- to change",
        ),
        make_option_line(
            5,
            app.options_cursor,
            "Verbose output",
            if app.verbose { "ON" } else { "OFF" },
            "Enter to toggle",
        ),
        make_option_line(
            6,
            app.options_cursor,
            "Use aria2c",
            if app.use_aria2c { "ON" } else { "OFF" },
            "Enter to toggle",
        ),
    ];

    let list_items: Vec<ListItem> = items
        .into_iter()
        .map(|line| ListItem::new(line))
        .collect();

    let list = List::new(list_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Options (Esc/b to go back) ")
                .border_style(Style::default().fg(Color::Green)),
        );

    f.render_widget(list, area);
}

fn make_option_line(idx: usize, cursor: usize, label: &str, value: &str, hint: &str) -> Line<'static> {
    let marker = if idx == cursor { "▶" } else { " " };
    let style = if idx == cursor {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::White)
    };

    Line::from(vec![
        Span::styled(format!(" {} ", marker), Style::default().fg(Color::Yellow)),
        Span::styled(format!("{:<20}", label), style),
        Span::styled(format!(" {}", value), Style::default().fg(Color::Cyan)),
        if !hint.is_empty() {
            Span::styled(format!("  ({})", hint), Style::default().fg(Color::DarkGray))
        } else {
            Span::raw("")
        },
    ])
}

fn draw_results(f: &mut Frame, app: &App, area: Rect) {
    if app.is_loading {
        let loading = Paragraph::new("Searching getcomics.org...")
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Loading... ")
                    .border_style(Style::default().fg(Color::Yellow)),
            )
            .style(Style::default().fg(Color::Yellow));
        f.render_widget(loading, area);
        return;
    }

    if app.comics.is_empty() {
        let no_results = Paragraph::new("No results found. Try a different search query.")
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" No Results ")
                    .border_style(Style::default().fg(Color::Red)),
            );
        f.render_widget(no_results, area);
        return;
    }

    let items: Vec<ListItem> = app
        .comics
        .iter()
        .enumerate()
        .map(|(i, comic)| {
            let selected = app.selected_indices.contains(&i);
            let cursor = i == app.results_cursor;

            let marker = if cursor && selected {
                "▶●"
            } else if cursor {
                "▶ "
            } else if selected {
                " ●"
            } else {
                "  "
            };

            let source_color = match comic.source_type {
                crate::scraper::SourceType::Direct => Color::Green,
                crate::scraper::SourceType::Mediafire => Color::Yellow,
                crate::scraper::SourceType::Unknown => Color::DarkGray,
            };

            let text_style = if cursor {
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };

            // Truncate title to fit
            let max_title_len = area.width.saturating_sub(30) as usize;
            let title = if comic.title.len() > max_title_len {
                format!("{}...", &comic.title[..max_title_len.saturating_sub(3)])
            } else {
                comic.title.clone()
            };

            ListItem::new(Line::from(vec![
                Span::styled(format!("{} ", marker), Style::default().fg(Color::Yellow)),
                Span::styled(format!("{:<3}", i + 1), Style::default().fg(Color::DarkGray)),
                Span::styled(title, text_style),
                Span::raw("  "),
                Span::styled(
                    format!("[{}]", comic.source_type),
                    Style::default().fg(source_color),
                ),
            ]))
        })
        .collect();

    let title = format!(
        " Results: {} (Page {}) - Space:select  a:all  Enter:download  n:next  p:prev  Esc:back ",
        app.search_query, app.current_page
    );

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(Color::Magenta)),
        );

    f.render_widget(list, area);
}

fn draw_downloads(f: &mut Frame, app: &App, area: Rect) {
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
            Constraint::Min(0),
            Constraint::Length(3),
        ])
        .split(area);

    let items: Vec<ListItem> = app
        .downloads
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let cursor = i == app.downloads_cursor;
            let marker = if cursor { "▶" } else { " " };

            let status_style = match task.status {
                DownloadStatus::Pending => Style::default().fg(Color::DarkGray),
                DownloadStatus::Downloading => Style::default().fg(Color::Cyan),
                DownloadStatus::Completed => Style::default().fg(Color::Green),
                DownloadStatus::Failed => Style::default().fg(Color::Red),
                DownloadStatus::Cancelled => Style::default().fg(Color::Yellow),
            };

            let progress = if task.total_bytes > 0 {
                format!("{:.1}%", task.progress_percent())
            } else {
                String::new()
            };

            let size_info = if task.total_bytes > 0 {
                format!(
                    " {}/{}",
                    download::format_bytes(task.bytes_downloaded),
                    download::format_bytes(task.total_bytes)
                )
            } else {
                String::new()
            };

            let max_title_len = area.width.saturating_sub(40) as usize;
            let title = if task.title.len() > max_title_len {
                format!("{}...", &task.title[..max_title_len.saturating_sub(3)])
            } else {
                task.title.clone()
            };

            // Source type indicator
            let source_indicator = if task.is_mediafire() {
                Span::styled(" [MF] ", Style::default().fg(Color::Yellow))
            } else {
                Span::raw("")
            };

            let error_info = if let Some(ref err) = task.error {
                if task.is_mediafire() && task.status == DownloadStatus::Completed {
                    // For Mediafire, show as info not error
                    Span::styled(format!(" - {}", err), Style::default().fg(Color::Yellow))
                } else {
                    Span::styled(format!(" - {}", err), Style::default().fg(Color::Red))
                }
            } else {
                Span::raw("")
            };

            ListItem::new(Line::from(vec![
                Span::styled(format!(" {} ", marker), Style::default().fg(Color::Yellow)),
                source_indicator,
                Span::styled(title, Style::default().fg(Color::White)),
                Span::raw("  "),
                Span::styled(format!("[{}]", task.status), status_style),
                Span::styled(progress, Style::default().fg(Color::Cyan)),
                Span::styled(size_info, Style::default().fg(Color::DarkGray)),
                error_info,
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Downloads (c:cancel  d:clear  v:view URL  Esc:back) ")
                .border_style(Style::default().fg(Color::Cyan)),
        );

    f.render_widget(list, chunks[0]);

    // Summary bar
    let completed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Completed).count();
    let failed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Failed).count();
    let active = app.downloads.iter().filter(|t| t.status == DownloadStatus::Downloading).count();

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
        Span::styled("Failed: ", Style::default().fg(Color::White)),
        Span::styled(format!("{}", failed), Style::default().fg(Color::Red)),
    ]))
    .block(Block::default().borders(Borders::ALL).title(" Summary "));

    f.render_widget(summary, chunks[1]);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let status = if app.is_loading {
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
    let popup_area = centered_rect(60, 70, area);
    f.render_widget(Clear, popup_area);

    let help_text = vec![
        Line::from(""),
        Line::from(vec![Span::styled("  Keyboard Shortcuts", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))]),
        Line::from(""),
        Line::from("  Navigation:"),
        Line::from("    ↑/k, ↓/j    Move cursor up/down"),
        Line::from("    Enter        Confirm/Select"),
        Line::from("    Esc          Go back"),
        Line::from("    Ctrl+C       Quit application"),
        Line::from("    ?            Toggle this help"),
        Line::from(""),
        Line::from("  Results Screen:"),
        Line::from("    Space        Toggle selection"),
        Line::from("    a            Select all"),
        Line::from("    n            Next page"),
        Line::from("    p            Previous page"),
        Line::from("    Enter        Download selected"),
        Line::from(""),
        Line::from("  Downloads Screen:"),
        Line::from("    c            Cancel selected download"),
        Line::from("    d            Clear completed/failed"),
        Line::from("    v            View download URL"),
        Line::from(""),
        Line::from("  Options Screen:"),
        Line::from("    d            Cycle date filter"),
        Line::from("    +/-          Increment/decrement value"),
        Line::from("    Enter/Space  Toggle boolean option"),
        Line::from(""),
        Line::from(vec![Span::styled("  Press ? or Esc to close", Style::default().fg(Color::DarkGray))]),
    ];

    let help = Paragraph::new(help_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Help ")
                .border_style(Style::default().fg(Color::Yellow))
                .style(Style::default().bg(Color::Black)),
        )
        .wrap(Wrap { trim: false });

    f.render_widget(help, popup_area);
}

fn draw_error_popup(f: &mut Frame, area: Rect, error: &str) {
    let popup_area = centered_rect(50, 20, area);
    f.render_widget(Clear, popup_area);

    let error_text = Paragraph::new(vec![
        Line::from(""),
        Line::from(vec![Span::styled("  ⚠ Error", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))]),
        Line::from(""),
        Line::from(format!("  {}", error)),
        Line::from(""),
        Line::from(vec![Span::styled("  Press any key to dismiss", Style::default().fg(Color::DarkGray))]),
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
