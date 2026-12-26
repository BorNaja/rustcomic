use crate::app::{ActiveTab, App, InputFocus, LayoutAreas, Modal, OptionItem, Target, ViewMode};
use crate::books::BookPicker;
use crate::comicvine::{self, MergedMetadata};
use crate::config::{self, NotifyMode, PageFormat};
use crate::download::{self, DownloadStatus, DownloadTask, MirrorState};
use crate::grid;
use crate::info::{FolderPrompt, InfoPane, MatchPicker, VineState};
use crate::ownership::Source;
use crate::peek::{self, Peek};
use crate::rsync::SyncState;
use crate::scraper::{ComicDetails, FeedSource, SourceType};
use crate::theme::Theme;
use crossterm::event::KeyCode;
use ratatui::{
    layout::{Constraint, Direction, Flex, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};
use ratatui_image::ResizeEncodeRender;
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Narrower terminals start with the list
pub const MIN_GRID_WIDTH: u16 = 80;
/// The most lines the cover of the Info pane gets
const INFO_COVER_HEIGHT: u16 = 18;
/// Widest the Info pane gets: the cover and a comfortable line of text
const INFO_WIDTH: u16 = 90;
/// The column of the cover in the Info pane
const INFO_COVER: u16 = 28;
/// Narrower terminals give the search bar a line of its own
const WIDE: u16 = 100;
/// Where the values of the options start: after the marker and the label
const VALUE_COLUMN: u16 = 22;
/// Main draw function
pub fn draw(f: &mut Frame, app: &mut App) {
    let size = f.area();
    let theme = app.theme();
    app.areas = LayoutAreas::default();
    app.covers.placeholder_color = theme.fg_muted;
    // For text without a style of its own. The background stays the terminal's.
    f.buffer_mut().set_style(size, theme.text());

    let [header, content, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(1)]).areas(size);

    draw_header(f, app, header);
    match app.active_tab {
        ActiveTab::Browse => draw_browse(f, app, content),
        ActiveTab::Downloads => draw_downloads(f, app, content),
        ActiveTab::Options => draw_options(f, app, content),
    }
    draw_footer(f, app, footer);

    // Out of `app` while drawing, so that the draw can borrow both
    let mut modal = app.active_modal.take();
    match &mut modal {
        Some(Modal::Help { scroll }) => draw_help_overlay(f, app, size, scroll),
        Some(Modal::Info(info)) => draw_info(f, app, size, info),
        Some(Modal::Mirrors { scroll }) => draw_mirrors(f, app, size, scroll),
        Some(Modal::Folder(prompt)) => {
            if let Some(info) = &mut prompt.back {
                draw_info(f, app, size, info);
            }
            draw_folder(f, app, size, prompt);
        }
        Some(Modal::Matches(picker)) => {
            draw_info(f, app, size, &mut picker.back);
            draw_matches(f, app, size, picker);
        }
        Some(Modal::Books(picker)) => draw_books(f, app, size, picker),
        Some(Modal::Peek(peek)) => draw_peek(f, app, size, peek),
        None => {}
    }
    app.active_modal = modal;

    // Draw error popup if present
    if let Some(ref err) = app.error_message {
        let popup = draw_error_popup(f, theme, size, err);
        app.areas.popups.push(popup);
    }

    // Without cell by cell images, a popup takes all the covers behind it, not
    // only those it touches, which would leave a ragged ring of empty cards
    let clear_behind = app.covers.leaves_artifacts() && !app.areas.popups.is_empty();
    for place in std::mem::take(&mut app.areas.covers) {
        let above = &app.areas.popups[place.layer..];
        if clear_behind && (place.layer == 0 || above.iter().any(|popup| popup.intersects(place.clip))) {
            continue;
        }
        app.covers.draw(f.buffer_mut(), &place, above);
    }
}

/// Name, the three tabs, and the help button on the right
fn draw_header(f: &mut Frame, app: &mut App, mut area: Rect) {
    let theme = app.theme();
    let title = Line::from(vec![
        Span::styled(" rustcomic", Style::default().fg(theme.accent_alt).add_modifier(Modifier::BOLD)),
        Span::raw(concat!(" v", env!("CARGO_PKG_VERSION"), "  ")),
    ]);
    let help = " [?] Help ";
    let help_width = (help.width() as u16).min(area.width);
    area.width -= help_width;
    let help_area = Rect { x: area.right(), width: help_width, ..area };
    f.render_widget(Paragraph::new(help).style(Style::default().fg(theme.accent)), help_area);
    app.areas.add(help_area, Target::Help);

    let title_area = take_left(&mut area, title.width() as u16);
    f.render_widget(Paragraph::new(title), title_area);
    let waiting = app
        .downloads
        .iter()
        .filter(|t| {
            use DownloadStatus::{Choosing, Downloading, Extracting, Pending};
            matches!(t.status, Pending | Choosing | Downloading | Extracting)
        })
        .count();
    for tab in ActiveTab::ALL {
        let label = match tab {
            ActiveTab::Browse => " Browse ".to_string(),
            ActiveTab::Downloads if waiting > 0 => format!(" Downloads ({waiting}) "),
            ActiveTab::Downloads => " Downloads ".to_string(),
            ActiveTab::Options => " Options ".to_string(),
        };
        let style = if tab == app.active_tab { theme.badge(theme.border_focused) } else { theme.text() };
        let at = take_left(&mut area, label.width() as u16);
        f.render_widget(Paragraph::new(label).style(style), at);
        app.areas.add(at, Target::Tab(tab));
        f.render_widget(Paragraph::new("|").style(Style::default().fg(theme.border)), take_left(&mut area, 1));
    }
}

/// The feeds and the search bar, over the results
fn draw_browse(f: &mut Frame, app: &mut App, area: Rect) {
    let wide = area.width >= WIDE;
    let [mut feeds, search, results] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(if wide { 0 } else { 1 }), Constraint::Min(0)]).areas(area);
    draw_feeds(f, app, &mut feeds);
    take_left(&mut feeds, 1);
    draw_search_bar(f, app, if wide { feeds } else { search });
    draw_results(f, app, results);
}

fn draw_search_bar(f: &mut Frame, app: &mut App, mut area: Rect) {
    let focused = matches!(app.input_focus, InputFocus::BrowseSearch);
    let term = match app.current_feed() {
        FeedSource::Search(term) => Some(term.clone()),
        _ => None,
    };
    let theme = app.theme();
    // Not reversed, which could hide the terminal's cursor
    let base = if focused { Style::default().fg(theme.highlight_fg).bg(theme.highlight_bg) } else { theme.text() };
    f.buffer_mut().set_style(area, base);

    if term.is_some() {
        let width = 5.min(area.width);
        area.width -= width;
        let clear = Rect { x: area.right(), width, ..area };
        f.render_widget(Paragraph::new(" [×]").style(base.fg(theme.error)), clear);
        app.areas.add(clear, Target::ClearSearch);
    }

    let prefix = take_left(&mut area, 3);
    let style = if focused { theme.badge(theme.accent) } else { Style::default().fg(theme.accent) };
    f.render_widget(Paragraph::new(" / ").style(style), prefix);

    if focused {
        let popup = app.has_popup();
        draw_input(f, &mut app.areas, area, &app.search_query, app.search_cursor, popup, Target::SearchText);
    } else {
        app.areas.add(prefix, Target::Key(KeyCode::Char('/')));
        match term {
            Some(term) => f.render_widget(Paragraph::new(term).style(Style::default().fg(theme.border_focused)), area),
            None => f.render_widget(Paragraph::new("Search...").style(Style::default().fg(theme.fg_muted)), area),
        }
        app.areas.add(area, Target::SearchText);
    }
}

/// A line of text with its cursor, scrolled to keep the cursor in view
fn draw_input(f: &mut Frame, areas: &mut LayoutAreas, area: Rect, text: &str, cursor: usize, popup: bool, target: Target) {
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
    let [list_area, hint_area] = Layout::vertical([Constraint::Min(0), Constraint::Length(hint_height)]).areas(area);

    let theme = app.theme();
    let item = OptionItem::ALL[app.options_cursor];
    // The option of each row of the list; a heading has none
    let mut rows = Vec::new();
    let mut lines = Vec::new();
    for (index, item) in OptionItem::ALL.into_iter().enumerate() {
        let heading = match item {
            OptionItem::Date => Some("Search Filters"),
            OptionItem::OutputDir => Some("Downloads & Organization"),
            OptionItem::DefaultView => Some("Display"),
            OptionItem::ComicVine => Some("Experimental"),
            OptionItem::KomgaUrl => Some("Komga"),
            OptionItem::RsyncDestination => Some("Rsync"),
            OptionItem::Notifications => Some("Notifications"),
            _ => None,
        };
        if let Some(heading) = heading {
            let style = Style::default().fg(theme.heading).add_modifier(Modifier::BOLD);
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
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Options {unsaved}"))
        .border_style(Style::default().fg(theme.heading));
    if let Some(notice) = &app.notice {
        block = block.title_bottom(Line::styled(format!(" ✓ {notice} "), Style::default().fg(theme.success)));
    }
    let inside = block.inner(list_area);
    f.render_stateful_widget(List::new(lines).block(block), list_area, &mut app.options_state);

    app.areas.viewport = list_area;
    let popup = app.has_popup();
    for (row, option) in inside.rows().zip(rows.into_iter().skip(app.options_state.offset())) {
        let Some(index) = option else { continue };
        app.areas.add(row, Target::Option(index));
        if let (InputFocus::OptionEdit(edit), true) = (&app.input_focus, index == app.options_cursor) {
            let mut value = row;
            take_left(&mut value, VALUE_COLUMN);
            draw_input(f, &mut app.areas, value, &edit.text, edit.cursor, popup, Target::FieldText);
        }
    }

    let hint = match app.editing().and_then(|e| e.error.as_ref()) {
        Some(error) => Line::styled(error.clone(), Style::default().fg(theme.error)),
        None => Line::styled(option_hint(app, item), theme.text()),
    };
    let mut paragraph = Paragraph::new(hint).wrap(Wrap { trim: false });
    if hint_height > 1 {
        paragraph = paragraph.block(Block::bordered().border_style(Style::default().fg(theme.border)));
    }
    f.render_widget(paragraph, hint_area);
}

fn option_line(app: &mut App, item: OptionItem, cursor: bool) -> Line<'static> {
    let theme = app.theme();
    let style = Style::default().fg(if cursor { theme.border_focused } else { theme.fg });
    let marker = Span::styled(if cursor { " ▶ " } else { "   " }, Style::default().fg(theme.border_focused));
    let label = match item {
        OptionItem::Date => "From year",
        OptionItem::Min => "Min issue",
        OptionItem::Max => "Max issue",
        OptionItem::OutputDir => "Output directory",
        OptionItem::CleanFilenames => "Clean filenames",
        OptionItem::AutoUnzip => "Unpack .zip packs",
        OptionItem::ConvertCbr => "Convert .cbr → .cbz",
        OptionItem::GroupBySeries => "Group by series",
        OptionItem::SeriesFolders => "Organize into series folders",
        OptionItem::UseLocalStaging => "Local staging",
        OptionItem::StagingDir => "Staging directory",
        OptionItem::ParallelDownloads => "Parallel downloads",
        OptionItem::VerifyArchives => "Verify archives",
        OptionItem::StripJunk => "Strip junk files",
        OptionItem::OptimizeImages => "Optimize images",
        OptionItem::OptimizeFormat => "Page format",
        OptionItem::MaxDimension => "Max page dimension",
        OptionItem::Quality => "Page quality",
        OptionItem::DefaultView => "Results view",
        OptionItem::GridResults => "Grid results",
        OptionItem::ListResults => "List results",
        OptionItem::MaxColumns => "Max grid columns",
        OptionItem::Theme => "Theme",
        OptionItem::ComicVine => "ComicVine metadata",
        OptionItem::ComicVineKey => "ComicVine API key",
        OptionItem::EmbedComicInfo => "Embed ComicInfo.xml",
        OptionItem::KomgaUrl => "Server URL",
        OptionItem::KomgaKey => "Komga API key",
        OptionItem::RsyncDestination => "Destination",
        OptionItem::RsyncAutoSync => "Sync after download",
        OptionItem::RsyncDeleteLocal => "Delete local after sync",
        OptionItem::RsyncExtraArgs => "Extra arguments",
        OptionItem::Notifications => "Notifications",
        OptionItem::NotifyMode => "Notify",
        OptionItem::NotifyTerminal => "Notify via terminal",
    };
    let dim = Style::default().fg(theme.fg_muted);

    if let Some(&mut on) = item.flag(&mut app.config) {
        let check = if on { "[x] " } else { "[ ] " };
        let tool = match (item, app.extractor) {
            (OptionItem::ConvertCbr, Some(extractor)) => format!(" (using {})", extractor.name()),
            (OptionItem::ConvertCbr, None) => " (no unrar/7z/bsdtar found)".to_string(),
            (OptionItem::SeriesFolders, _) if !app.config.comicvine_enabled => " (ComicVine is off)".to_string(),
            (OptionItem::SeriesFolders, _) => " (ComicVine)".to_string(),
            (OptionItem::GroupBySeries, _) if app.config.organize_series_folders => " (fallback)".to_string(),
            _ => String::new(),
        };
        return Line::from(vec![
            marker,
            Span::styled(check, Style::default().fg(theme.accent)),
            Span::styled(label, style),
            Span::styled(tool, dim),
        ]);
    }

    let editing = app.editing().is_some_and(|e| e.item == item);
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
        OptionItem::GridResults => Span::raw(app.config.page_size(ViewMode::Grid).to_string()),
        OptionItem::ListResults => Span::raw(app.config.page_size(ViewMode::List).to_string()),
        OptionItem::MaxColumns => Span::raw(app.config.grid_columns().to_string()),
        OptionItem::Theme => Span::raw(app.config.theme.clone()),
        OptionItem::ParallelDownloads => Span::raw(app.config.concurrent_downloads().to_string()),
        OptionItem::NotifyMode => Span::raw(match app.config.notify_mode {
            NotifyMode::QueueComplete => "When the queue is done",
            NotifyMode::PerDownload => "After each download",
        }),
        OptionItem::OptimizeFormat => Span::raw(match app.config.optimize_format {
            PageFormat::Jpeg => "JPEG",
            PageFormat::Webp => "WebP",
        }),
        OptionItem::MaxDimension => Span::raw(format!("{} px", app.config.max_dimension())),
        OptionItem::Quality => Span::raw(app.config.quality().to_string()),
        OptionItem::ComicVineKey => match app.config.comicvine_api_key.as_str() {
            "" if app.config.comicvine_key().is_empty() => Span::styled("(none)", dim),
            "" => Span::styled("(from COMICVINE_API_KEY)", dim),
            key => Span::raw(mask(key)),
        },
        OptionItem::KomgaUrl => match app.config.komga_url.as_deref() {
            Some(url) => Span::raw(url.to_string()),
            None => Span::styled("(off)", dim),
        },
        OptionItem::KomgaKey => match app.config.komga_api_key.as_deref() {
            Some(key) => Span::raw(mask(key)),
            None => Span::styled("(none)", dim),
        },
        _ => match item.text(&mut app.config) {
            Some(text) if !text.is_empty() => Span::raw(text.clone()),
            _ => Span::styled(
                match item {
                    OptionItem::RsyncDestination => "(off)",
                    OptionItem::RsyncExtraArgs => "(none)",
                    _ => "(default)",
                },
                dim,
            ),
        },
    };
    let width = usize::from(VALUE_COLUMN) - marker.width();
    let value = if value.style == dim { value } else { value.style(Style::default().fg(theme.accent)) };
    Line::from(vec![marker, Span::styled(format!("{label:<width$}"), style), value])
}

/// A key with only its last four characters, or none of a short one
fn mask(key: &str) -> String {
    let count = key.chars().count();
    let last: String = key.chars().skip(if count > 4 { count - 4 } else { count }).collect();
    format!("••••{last}")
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
        OptionItem::GroupBySeries => "Save to <output>/<series>/, not /<file name>/. A series folder replaces it.".into(),
        OptionItem::SeriesFolders => "Save to <output>/<Title (Year)>/, named by ComicVine. No double nesting.".into(),
        OptionItem::UseLocalStaging => format!("Work in {staging}, then move to the output directory."),
        OptionItem::ParallelDownloads => {
            "How many comics download at once, 1 to 5. rsync stays one at a time. +/- changes.".into()
        }
        OptionItem::VerifyArchives => "Decode every .cbz page; check .cbr and .cb7 are whole. A bad one fails, unsynced.".into(),
        OptionItem::StripJunk => "Remove __MACOSX, Thumbs.db, .DS_Store, desktop.ini and empty files from .cbz.".into(),
        OptionItem::OptimizeImages => "Resize and re-encode the pages of downloaded .cbz files. Lossy; off by default.".into(),
        OptionItem::OptimizeFormat => "JPEG suits older readers; WebP is smaller, and slower to make. Enter changes.".into(),
        OptionItem::MaxDimension => "Longer pages are scaled down to this, never up. +/- changes.".into(),
        OptionItem::Quality => "Encoding quality, 50 to 98. +/- changes.".into(),
        OptionItem::DefaultView => "Results open in this view; v switches. Auto: grid from 80 columns. Enter changes.".into(),
        OptionItem::GridResults => "Results per grid page, and per batch of the scroll view. +/- changes.".into(),
        OptionItem::ListResults => "Results per list page. +/- changes.".into(),
        OptionItem::MaxColumns => "The grid gets no more columns than this. +/- changes.".into(),
        OptionItem::Theme => "Colors, shown at once. ←/→ changes. newsprint suits light terminals.".into(),
        OptionItem::ComicVine => "Look comics up on ComicVine in the Info pane (i). Needs an API key.".into(),
        OptionItem::ComicVineKey => "Enter edits. Blank uses COMICVINE_API_KEY. Saved in the config file.".into(),
        OptionItem::EmbedComicInfo => {
            let off = if app.config.comicvine_enabled { "" } else { " (ComicVine is off)" };
            format!("Add ComicInfo.xml to downloaded .cbz files that have none{off}.")
        }
        OptionItem::KomgaUrl => "Mark comics in this Komga library as owned, e.g. http://nas:25600. Empty is off.".into(),
        OptionItem::KomgaKey => "Enter edits. From Komga's account settings. Saved in the config file.".into(),
        OptionItem::RsyncDestination => "host:path or a directory to push downloads to. Empty is off.".into(),
        OptionItem::RsyncAutoSync => {
            let off = if app.config.rsync_destination.is_empty() { " (no destination)" } else { "" };
            format!("Sync each download as it completes{off}.")
        }
        OptionItem::RsyncDeleteLocal => "Remove the local files, and emptied folders, once they are synced.".into(),
        OptionItem::RsyncExtraArgs => "More rsync arguments, quoted as for a shell, e.g. -e \"ssh -p 2222\".".into(),
        OptionItem::Notifications => "Say when downloads are done, after their automatic sync if it is on.".into(),
        OptionItem::NotifyMode => "One summary for the whole queue, or one notification per download. Enter changes.".into(),
        OptionItem::NotifyTerminal => "Use the terminal's bell and OSC 9, e.g. over SSH. Also used if the desktop fails.".into(),
        OptionItem::StagingDir => {
            let off = if app.config.use_local_staging { "" } else { " (local staging is off)" };
            let blank = if app.config.staging_dir.trim().is_empty() { "Blank uses " } else { "Work goes into " };
            format!("{blank}{staging}{off}")
        }
    }
}

/// What is loading or was last loaded, for the bottom border
fn status_line(app: &App) -> Line<'static> {
    let theme = app.theme();
    if app.status_message.is_empty() {
        let note = app.komga_note.as_ref().map(|n| Line::styled(format!(" ⚠ {n} "), Style::default().fg(theme.warning)));
        return note.unwrap_or_default();
    }
    let (mark, color) = if app.is_loading { ("⏳", theme.warning) } else { ("ℹ", theme.accent) };
    Line::styled(format!(" {mark} {} ", app.status_message), Style::default().fg(color))
}

/// The search filters that are set, to explain a short page
fn filters(app: &App) -> String {
    let (date, min, max) = app.filters;
    let set = [("from ", date), ("min #", min), ("max #", max)];
    let set: Vec<String> = set.iter().filter_map(|(name, value)| value.map(|v| format!("{name}{v}"))).collect();
    if set.is_empty() {
        String::new()
    } else {
        format!(" [{}]", set.join(", "))
    }
}

fn draw_results(f: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.theme();
    app.view_mode = app.wanted_view().unwrap_or(if f.area().width >= MIN_GRID_WIDTH { ViewMode::Grid } else { ViewMode::List });
    app.areas.viewport = area;

    if app.comics.is_empty() && (app.is_loading || app.status_message.is_empty()) {
        let text = if app.is_loading { "Loading..." } else { "Nothing loaded. Press 1-6 for a feed, or / to search." };
        let block = Block::bordered().title_bottom(status_line(app)).border_style(Style::default().fg(theme.border));
        f.render_widget(Paragraph::new(text).block(block), area);
        return;
    }
    if app.comics.is_empty() {
        let next = if app.view_mode == ViewMode::Scroll { "Scroll down" } else { "Press n" };
        let text = if filters(app).is_empty() {
            app.status_message.clone()
        } else {
            format!("No results on this page match the filters{}. {next} for the next page.", filters(app))
        };
        let no_results = Paragraph::new(text)
            .block(Block::default().borders(Borders::ALL).title(" No Results ").border_style(Style::default().fg(theme.error)))
            .wrap(Wrap { trim: false });
        f.render_widget(no_results, area);
        return;
    }

    let pages = if app.first_page == app.current_page {
        format!("Page {}", app.current_page)
    } else {
        format!("Pages {}-{}", app.first_page, app.current_page)
    };
    let mut title = vec![Span::raw(format!(" Results: {} ({pages}){} ", app.active_feed.label(), filters(app)))];
    // First, so that a narrow terminal does not cut it off
    if !app.selected_indices.is_empty() {
        title.insert(0, Span::styled(format!(" {} selected ", app.selected_indices.len()), theme.badge(theme.success)));
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .title(Line::from(title))
        .title_bottom(status_line(app))
        .border_style(Style::default().fg(theme.accent_alt));
    f.render_widget(block, area);

    match app.view_mode {
        ViewMode::List => draw_results_list(f, app, inner(area)),
        ViewMode::Grid | ViewMode::Scroll => draw_results_grid(f, app, inner(area)),
    }
}

/// The clickable strip of feeds; takes its width off `area`
fn draw_feeds(f: &mut Frame, app: &mut App, area: &mut Rect) {
    let theme = app.theme();
    let active = theme.badge(theme.border_focused);
    for (index, feed) in FeedSource::TABS.iter().enumerate() {
        let label = format!(" {} ", feed.label());
        let tab = take_left(area, label.width() as u16);
        let style = if app.current_feed() == feed { active } else { theme.text() };
        f.render_widget(Paragraph::new(label).style(style), tab);
        app.areas.add(tab, Target::Feed(index));
        let bar = take_left(area, 1);
        f.render_widget(Paragraph::new("|").style(Style::default().fg(theme.border)), bar);
    }
}

/// The badge of an owned comic; neither color is that of the selection
fn owned_badge(theme: Theme, source: Source) -> Span<'static> {
    match source {
        Source::Komga => Span::styled("[Komga]", Style::default().fg(theme.accent)),
        Source::Local => Span::styled("[Local]", Style::default().fg(theme.accent_alt)),
    }
}

/// The list has no covers: it is the compact view
fn draw_results_list(f: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.theme();
    // Only the rows that will be seen are looked up
    let cursor = app.results_state.selected().unwrap_or(0);
    let height = usize::from(area.height.max(1));
    let first = app.results_state.offset().min(cursor).max((cursor + 1).saturating_sub(height));
    let mut badges = vec![None; app.comics.len()];
    for index in first..app.comics.len().min(first + height) {
        let comic = app.comics[index].clone();
        badges[index] = app.owned(&comic.title, &comic.page_url);
    }
    let items: Vec<ListItem> = app
        .comics
        .iter()
        .enumerate()
        .map(|(i, comic)| {
            let selected = app.selected_indices.contains(&i);
            let cursor = app.results_state.selected() == Some(i);

            let marker = if cursor { "▶" } else { " " };
            let (check, check_style) =
                if selected { ("[✓]", theme.badge(theme.success)) } else { ("[ ]", Style::default().fg(theme.fg_muted)) };
            let text_style = match (cursor, selected) {
                (_, true) => Style::default().fg(theme.highlight_fg).add_modifier(Modifier::BOLD),
                (true, false) => theme.text().add_modifier(Modifier::BOLD),
                (false, false) => theme.text(),
            };
            let number = if selected { theme.highlight_fg } else { theme.fg_muted };

            // Truncate title to fit
            let badge_width = if badges[i].is_some() { 8 } else { 0 };
            let max_title_len = area.width.saturating_sub(10 + badge_width) as usize;
            let title = truncate_to_width(&comic.title, max_title_len);

            let mut row = Line::from(vec![
                Span::styled(marker, Style::default().fg(theme.border_focused)),
                Span::styled(check, check_style),
                Span::styled(format!(" {:<3} ", i + 1), Style::default().fg(number)),
                Span::styled(title, text_style),
            ]);
            if let Some(owned) = &badges[i] {
                row.spans.extend([Span::raw(" "), owned_badge(theme, owned.source)]);
            }
            let row = ListItem::new(row);
            if selected {
                row.style(theme.highlight())
            } else {
                row
            }
        })
        .collect();

    f.render_stateful_widget(List::new(items), area, &mut app.results_state);

    let visible = visible_rows(area, &app.results_state, app.comics.len());
    add_rows(&mut app.areas, area, visible.clone(), Target::Result);
    // The cursor and the checkbox
    let marks = Rect { width: area.width.min(4), ..area };
    add_rows(&mut app.areas, marks, visible, Target::ResultMark);
}

fn draw_results_grid(f: &mut Frame, app: &mut App, area: Rect) {
    if area.is_empty() {
        return;
    }
    let columns = grid::columns(area.width, app.config.grid_columns());
    let card_width = area.width / columns as u16;
    let card_height = card_height(card_width, app.covers.picker.font_size()).min(area.height);
    let visible_rows = usize::from(area.height / card_height);
    let cursor = app.results_state.selected().unwrap_or(0);
    let rows = app.comics.len().div_ceil(columns);
    app.grid_columns = columns;
    app.grid_scroll_row = grid::scroll(app.grid_scroll_row, cursor / columns, rows, visible_rows);

    // What does not divide evenly goes to both sides
    let margin = (area.width - card_width * columns as u16) / 2;
    let first = app.grid_scroll_row * columns;
    let visible = first..app.comics.len().min(first + visible_rows * columns);
    // The next row peeks into the room left under the whole ones
    let peek = if area.height > visible_rows as u16 * card_height { columns } else { 0 };
    let visible = visible.start..app.comics.len().min(visible.end + peek);
    let on_screen: Vec<&str> = app.comics[visible.clone()].iter().filter_map(|c| c.thumbnail_url.as_deref()).collect();
    app.covers.trim(&on_screen);
    for (position, index) in visible.enumerate() {
        let card = Rect {
            x: area.x + margin + (position % columns) as u16 * card_width,
            y: area.y + (position / columns) as u16 * card_height,
            width: card_width,
            height: card_height,
        };
        draw_card(f, app, card, area, index, index == cursor);
    }
}

/// Borders, two title lines, and a cover as wide as the card at the usual 2:3
fn card_height(width: u16, (font_width, font_height): (u16, u16)) -> u16 {
    let cover = u32::from(width.saturating_sub(2)) * u32::from(font_width) * 3 / (2 * u32::from(font_height.max(1)));
    u16::try_from(cover.max(1) + 4).unwrap_or(u16::MAX)
}

/// A card, cut off at the bottom of `bounds` if it reaches past it
fn draw_card(f: &mut Frame, app: &mut App, card: Rect, bounds: Rect, index: usize, cursor: bool) {
    let theme = app.theme();
    let area = card.intersection(bounds);
    let owned = app.owned(&app.comics[index].title.clone(), &app.comics[index].page_url.clone());
    let comic = &app.comics[index];
    let selected = app.selected_indices.contains(&index);
    // The color says where the cursor is, the double line what is selected
    let border = Style::default().fg(match (cursor, selected) {
        (true, _) => theme.border_focused,
        (false, true) => theme.success,
        (false, false) => theme.border,
    });
    let text = match (cursor, selected) {
        (true, _) => theme.text().add_modifier(Modifier::BOLD),
        (false, true) => Style::default().fg(theme.success).add_modifier(Modifier::BOLD),
        (false, false) => theme.text(),
    };
    let (mark, mark_style, lines) = if selected {
        (" ✓ SELECTED ", theme.badge(theme.success), BorderType::Double)
    } else {
        (" [ ] ", Style::default().fg(theme.fg_muted), BorderType::Plain)
    };
    let borders = if area.height < card.height { Borders::ALL - Borders::BOTTOM } else { Borders::ALL };
    let block = Block::new()
        .borders(borders)
        .title(Line::from(vec![Span::styled(mark, mark_style), Span::styled(format!(" {} ", index + 1), border)]))
        .border_type(lines)
        .border_style(border);
    let block = match owned {
        Some(owned) => block.title_bottom(Line::from(owned_badge(theme, owned.source)).right_aligned()),
        None => block,
    };
    f.render_widget(block, area);

    app.areas.add(area, Target::Result(index));
    let mark_area = Rect::new(area.x + 1, area.y, mark.width() as u16, 1);
    app.areas.add(mark_area.intersection(area), Target::ResultMark(index));

    // Laid out as a whole card, then cut
    let [cover, title] = Layout::vertical([Constraint::Min(0), Constraint::Length(2)]).areas(inner(card));
    let lines = two_lines(&comic.title, title.width.into()).map(Line::from);
    f.render_widget(Paragraph::new(lines.to_vec()).centered().style(text), title.intersection(bounds));

    let clip = cover.intersection(bounds);
    if !clip.is_empty() {
        app.areas.cover(cover, clip, app.comics[index].thumbnail_url.clone());
    }
}

fn draw_downloads(f: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.theme();
    if app.downloads.is_empty() {
        let no_downloads = Paragraph::new("No active downloads.\n\nFind comics in Browse and press Enter to download them.")
            .block(Block::default().borders(Borders::ALL).title(" Downloads ").border_style(Style::default().fg(theme.accent)))
            .wrap(Wrap { trim: false });
        f.render_widget(no_downloads, area);
        return;
    }

    let chunks =
        Layout::default().direction(Direction::Vertical).constraints([Constraint::Min(0), Constraint::Length(3)]).split(area);

    let items: Vec<ListItem> = app
        .downloads
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let cursor = app.downloads_state.selected() == Some(i);
            let marker = if cursor { "▶" } else { " " };

            let status_style = match task.status {
                DownloadStatus::Pending => Style::default().fg(theme.fg_muted),
                DownloadStatus::Downloading | DownloadStatus::Extracting => Style::default().fg(theme.accent),
                DownloadStatus::Completed => Style::default().fg(theme.success),
                DownloadStatus::Choosing => Style::default().fg(theme.warning).add_modifier(Modifier::BOLD),
                DownloadStatus::LinksSaved => Style::default().fg(theme.accent_alt).add_modifier(Modifier::BOLD),
                DownloadStatus::Failed => Style::default().fg(theme.error),
                DownloadStatus::Cancelled => Style::default().fg(theme.warning),
            };

            let status = match (task.active_mirror(), task.saved.as_ref().and_then(|s| s.files)) {
                (Some(mirror), _) if task.status == DownloadStatus::Downloading => format!("[{} ({mirror})]", task.status),
                (_, Some(1)) => format!("[{} (1 file)]", task.status),
                (_, Some(files)) => format!("[{} ({files} files)]", task.status),
                _ => format!("[{}]", task.status),
            };
            let (sync, sync_color) = match &task.sync {
                SyncState::None => (String::new(), theme.fg_muted),
                SyncState::Queued => (" [Sync queued]".into(), theme.fg_muted),
                SyncState::Syncing => (" [Syncing...]".into(), theme.accent),
                SyncState::Synced => (" [Synced]".into(), theme.success),
                SyncState::Failed(why) => (format!(" [Sync failed: {why}]"), theme.error),
            };
            let folder = task.saved.as_ref().map_or(String::new(), |s| format!(" {}", s.folder.display()));

            let progress = if task.total_bytes > 0 { format!(" {:.1}%", task.progress_percent()) } else { String::new() };

            let size_info = if task.total_bytes > 0 {
                format!(" {}/{}", download::format_bytes(task.bytes_downloaded), download::format_bytes(task.total_bytes))
            } else if task.bytes_downloaded > 0 {
                format!(" {}", download::format_bytes(task.bytes_downloaded))
            } else {
                String::new()
            };

            // Borders, marker and gap; the title makes room for the status and progress
            let used = 7 + status.width() + sync.width() + progress.width() + size_info.width() + folder.width();
            let max_title_len = usize::from(area.width).saturating_sub(used).max(12);
            let title = truncate_to_width(&task.title, max_title_len);

            let error_info = if let Some(ref err) = task.error {
                // Only a failed download is an error; the rest is information
                let color = if task.status == DownloadStatus::Failed { theme.error } else { theme.warning };
                let hint = if task.status == DownloadStatus::Choosing { ", Enter to choose" } else { "" };
                Span::styled(format!(" - {err}{hint}"), Style::default().fg(color))
            } else {
                Span::raw("")
            };

            ListItem::new(Line::from(vec![
                Span::styled(format!(" {} ", marker), Style::default().fg(theme.border_focused)),
                Span::styled(title, theme.text()),
                Span::raw("  "),
                Span::styled(status, status_style),
                Span::styled(sync, Style::default().fg(sync_color)),
                Span::styled(progress, Style::default().fg(theme.accent)),
                Span::styled(size_info, Style::default().fg(theme.fg_muted)),
                Span::styled(folder, Style::default().fg(theme.fg_muted)),
                error_info,
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Downloads ").border_style(Style::default().fg(theme.accent)));

    f.render_stateful_widget(list, chunks[0], &mut app.downloads_state);

    app.areas.viewport = chunks[0];
    let rows = inner(chunks[0]);
    let visible = visible_rows(rows, &app.downloads_state, app.downloads.len());
    add_rows(&mut app.areas, rows, visible, Target::Download);

    // Summary bar
    let completed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Completed).count();
    let links = app.downloads.iter().filter(|t| t.status == DownloadStatus::LinksSaved).count();
    let failed = app.downloads.iter().filter(|t| t.status == DownloadStatus::Failed).count();
    let active =
        app.downloads.iter().filter(|t| matches!(t.status, DownloadStatus::Downloading | DownloadStatus::Extracting)).count();

    let summary = Paragraph::new(Line::from(vec![
        Span::styled(" Total: ", theme.text()),
        Span::styled(format!("{}", app.downloads.len()), theme.text().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled("Active: ", theme.text()),
        Span::styled(format!("{}", active), Style::default().fg(theme.accent)),
        Span::raw("  "),
        Span::styled("Done: ", theme.text()),
        Span::styled(format!("{}", completed), Style::default().fg(theme.success)),
        Span::raw("  "),
        Span::styled("Links: ", theme.text()),
        Span::styled(format!("{}", links), Style::default().fg(theme.accent_alt)),
        Span::raw("  "),
        Span::styled("Failed: ", theme.text()),
        Span::styled(format!("{}", failed), Style::default().fg(theme.error)),
    ]))
    .block(Block::default().borders(Borders::ALL).title(" Summary ").border_style(Style::default().fg(theme.border)));

    f.render_widget(summary, chunks[1]);
}

/// Cover and details of one comic, over everything else
fn draw_info(f: &mut Frame, app: &mut App, area: Rect, info: &mut InfoPane) {
    let theme = app.theme();
    let owned = app.owned(&info.comic.title, &info.comic.page_url);
    let details = app.details.get(&info.comic.page_url);
    let url = info.comic.thumbnail_url.clone().or_else(|| details.and_then(|d| d.cover_url.clone()));
    let width = INFO_WIDTH.min(area.width);
    // Inside the borders, and beside the cover when there is room for one
    let inner_width = width.saturating_sub(2);
    let has_cover = inner_width >= 60 && url.is_some();
    let text_width = inner_width - if has_cover { INFO_COVER + 1 } else { 0 };
    let vine_on = app.vine_client().is_some();
    let vine = app.vine_states.get(&info.comic.page_url).filter(|_| vine_on);
    let chosen = app.vine.chosen(&comicvine::parse_title(&info.comic.title)).is_some();
    let mut lines = info_lines(theme, info, details, vine, chosen, text_width.into());
    if let Some(owned) = owned {
        let badge = owned_badge(theme, owned.source);
        let why = wrap(&format!("Owned {}: {}", badge.content, owned.reason), text_width.into());
        // Under the title
        let at = wrap(details.map_or(&info.comic.title, |d| &d.title), text_width.into()).len();
        lines.splice(at..at, why.into_iter().map(|line| Line::styled(line, badge.style)));
    }
    if app.config.comicvine_enabled && !vine_on {
        let why = "ComicVine is on but has no API key (Options, or COMICVINE_API_KEY)";
        lines.extend(wrap(why, text_width.into()).into_iter().map(Line::from));
    }
    // As tall as the cover or the text, between the borders and over the buttons
    let content = (lines.len().min(u16::MAX.into()) as u16).max(if has_cover { INFO_COVER_HEIGHT } else { 0 });
    // Two borders, a gap, and the buttons
    let height = content.saturating_add(4).min(area.height);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);

    let overflows = lines.len() > usize::from(height.saturating_sub(4));
    let block = Block::bordered()
        .title(if overflows { " Info (↑↓ scroll) " } else { " Info " })
        .border_style(Style::default().fg(theme.accent))
        .style(theme.text());
    let inside = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [mut body, _, footer] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(1)]).areas(inside);
    let cover = has_cover.then(|| {
        let cover = take_left(&mut body, INFO_COVER);
        take_left(&mut body, 1);
        Rect { height: cover.height.min(INFO_COVER_HEIGHT), ..cover }
    });

    let scroll = info.scroll.min((lines.len() as u16).saturating_sub(body.height));
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), body);

    let mut buttons = vec![
        ("[Enter] Download", KeyCode::Enter),
        ("[D] Download to folder", KeyCode::Char('D')),
        ("[m] Match volume", KeyCode::Char('m')),
        ("[Esc] Close", KeyCode::Esc),
    ];
    if !vine_on {
        buttons.remove(2);
    }
    draw_buttons(f, theme, &mut app.areas, footer, &buttons);
    info.scroll = scroll;
    if let Some(cover) = cover {
        app.areas.cover(cover, cover, url);
    }
}

/// The ComicVine volumes the comic may be of
fn draw_matches(f: &mut Frame, app: &mut App, area: Rect, picker: &MatchPicker) {
    let theme = app.theme();
    let comic = &picker.back.comic;
    let chosen = app.vine.chosen(&comicvine::parse_title(&comic.title));
    let state = app.vine_states.get(&comic.page_url);
    let width = 76.min(area.width);
    let inner_width = usize::from(width.saturating_sub(2));
    let mut rows = Vec::new();
    let mut note = None;
    match state {
        Some(state) if state.loading => note = Some("⏳ Asking ComicVine...".to_string()),
        Some(state) => {
            note = state.note.clone();
            for (index, found) in state.matches.iter().enumerate() {
                // The first is the one in use
                let mark = match (index, &chosen) {
                    (0, Some(_)) => "saved",
                    (0, None) => "auto",
                    _ => "",
                };
                let year = found.start_year.map_or("?".into(), |y| y.to_string());
                let publisher = found.publisher.as_deref().unwrap_or("?");
                let issues = match found.issue_count {
                    0 => "?".into(),
                    count => count.to_string(),
                };
                let cursor = if index == picker.cursor { "▶" } else { " " };
                let text = format!("{cursor} {mark:<5} {} ({year}) · {publisher} · {issues} issues", found.name);
                rows.push(wrap(&text, inner_width));
            }
        }
        None => {}
    }
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        let style = if index == picker.cursor { theme.highlight() } else { theme.text() };
        starts.push((lines.len(), row.len()));
        lines.extend(row.into_iter().map(|line| Line::styled(line, style)));
    }
    if let Some(note) = note {
        lines.extend(wrap(&note, inner_width).into_iter().map(|l| Line::styled(l, Style::default().fg(theme.warning))));
    }

    // Two borders, a gap, and the buttons
    let height = (lines.len() as u16).saturating_add(4).min(area.height);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);
    let block = Block::bordered().title(" Match volume ").border_style(Style::default().fg(theme.accent)).style(theme.text());
    let inside = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [body, _, footer] = Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(1)]).areas(inside);

    let scroll = scroll_to_cursor(&mut app.areas, body, &starts, picker.cursor, Target::Match);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), body);

    let mut buttons = vec![("[Enter] Use", KeyCode::Enter), ("[x] Auto-match", KeyCode::Char('x')), ("[Esc] Back", KeyCode::Esc)];
    if chosen.is_none() {
        buttons.remove(1);
    }
    draw_buttons(f, theme, &mut app.areas, footer, &buttons);
}

/// The checklist of the books on one page
fn draw_books(f: &mut Frame, app: &mut App, area: Rect, picker: &BookPicker) {
    let theme = app.theme();
    let width = 90.min(area.width);
    let inner_width = usize::from(width.saturating_sub(2));
    let mut lines = vec![Line::styled(truncate_to_width(&picker.title, inner_width), theme.text().add_modifier(Modifier::BOLD))];
    let mut starts = Vec::new();
    let mut heading = "";
    for (index, group) in picker.groups.iter().enumerate() {
        if group.heading != heading {
            heading = &group.heading;
            let style = Style::default().fg(theme.heading).add_modifier(Modifier::BOLD);
            lines.push(Line::styled(truncate_to_width(heading, inner_width), style));
        }
        let (marker, style) = if index == picker.cursor { ("▶", theme.highlight()) } else { (" ", theme.text()) };
        let tick = if picker.ticked[index] { "[✓]" } else { "[ ]" };
        let row = wrap(&group.name(), inner_width.saturating_sub(6));
        starts.push((lines.len(), row.len()));
        for (n, text) in row.into_iter().enumerate() {
            let lead = if n == 0 { format!("{marker} {tick} ") } else { " ".repeat(6) };
            lines.push(Line::styled(lead + &text, style));
        }
    }

    // Two borders, a gap, and the buttons
    let height = (lines.len() as u16).saturating_add(4).min(area.height);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);
    let ticked = picker.ticked.iter().filter(|t| **t).count();
    let title = format!(" Choose books ({ticked} of {} ticked) ", picker.groups.len());
    let block = Block::bordered().title(title).border_style(Style::default().fg(theme.accent)).style(theme.text());
    let inside = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [body, _, footer] = Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(1)]).areas(inside);
    let scroll = scroll_to_cursor(&mut app.areas, body, &starts, picker.cursor, Target::Book);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), body);
    let buttons = [
        ("[Enter] Download", KeyCode::Enter),
        ("[Space] Tick", KeyCode::Char(' ')),
        ("[a] All", KeyCode::Char('a')),
        ("[Esc] Cancel", KeyCode::Esc),
    ];
    draw_buttons(f, theme, &mut app.areas, footer, &buttons);
}

/// How far to scroll `body` to show the item at `cursor`, each item given by its first
/// line and how many it has. Makes those on screen clickable.
fn scroll_to_cursor(
    areas: &mut LayoutAreas,
    body: Rect,
    items: &[(usize, usize)],
    cursor: usize,
    target: fn(usize) -> Target,
) -> u16 {
    let end = items.get(cursor).map_or(0, |(start, len)| start + len);
    let scroll = end.saturating_sub(body.height.into());
    for (index, &(start, len)) in items.iter().enumerate() {
        for line in (start..start + len).filter(|l| (scroll..scroll + usize::from(body.height)).contains(l)) {
            areas.add(Rect::new(body.x, body.y + (line - scroll) as u16, body.width, 1), target(index));
        }
    }
    scroll as u16
}

/// The folder for the next download
fn draw_folder(f: &mut Frame, app: &mut App, area: Rect, prompt: &FolderPrompt) {
    let theme = app.theme();
    let width = 70.min(area.width);
    let height = 5.min(area.height);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);

    let title = match prompt.comics.len() {
        1 => " Download to folder ".to_string(),
        count => format!(" Download {count} comics to folder "),
    };
    let block = Block::bordered().title(title).border_style(Style::default().fg(theme.accent)).style(theme.text());
    let inside = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [input, error, buttons] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1)]).areas(inside);

    let covered = app.error_message.is_some();
    draw_input(f, &mut app.areas, input, &prompt.text, prompt.cursor, covered, Target::FolderText);
    if let Some(why) = &prompt.error {
        f.render_widget(Paragraph::new(why.as_str()).style(Style::default().fg(theme.error)), error);
    }
    draw_buttons(f, theme, &mut app.areas, buttons, &[("[Enter] Download", KeyCode::Enter), ("[Esc] Cancel", KeyCode::Esc)]);
}

/// Cut into lines here, so that the number of lines to scroll through is known
fn info_lines(
    theme: Theme,
    info: &InfoPane,
    details: Option<&ComicDetails>,
    vine: Option<&VineState>,
    chosen: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut push = |text: &str, style: Style| {
        lines.extend(wrap(text, width).into_iter().map(|line| Line::styled(line, style)));
    };
    let plain = theme.text();
    let dim = Style::default().fg(theme.fg_muted);
    let head = Style::default().fg(theme.heading).add_modifier(Modifier::BOLD);

    let title = details.map_or(&info.comic.title, |d| &d.title);
    push(title, plain.add_modifier(Modifier::BOLD));
    let Some(details) = details else {
        match &info.error {
            Some(error) => push(&format!("Cannot load details: {error}"), Style::default().fg(theme.error)),
            None => push("⏳ Loading details...", Style::default().fg(theme.warning)),
        }
        return lines;
    };
    if let Some(vine) = vine {
        let note = Style::default().fg(theme.warning);
        if vine.loading {
            push("⏳ Asking ComicVine...", note);
        } else if let Some(why) = &vine.note {
            push(&format!("{why}. Showing GetComics only; m tries again."), note);
        }
        if let (Some(meta), Some(found)) = (&vine.meta, vine.matches.first()) {
            push("", plain);
            push("GetComics + ComicVine [Experimental]", head);
            let how = if chosen { "chosen by you".to_string() } else { format!("{:?} confidence", found.confidence()) };
            let year = found.start_year.map(|y| format!(" ({y})")).unwrap_or_default();
            push(&format!("Match: {}{year} - {how}", found.name), note);
            for (name, value) in vine_fields(meta) {
                push(&format!("{name}: {value}"), plain);
            }
        }
        push("", plain);
    }
    for (name, value) in
        [("Year", &details.year), ("Size", &details.file_size), ("Language", &details.language), ("Format", &details.format)]
    {
        if let Some(value) = value {
            push(&format!("{name}: {value}"), plain);
        }
    }
    let summary = vine.and_then(|v| v.meta.as_ref()).map(|m| m.summary.as_str()).filter(|s| !s.is_empty());
    let (source, synopsis) = match summary {
        Some(summary) => ("ComicVine", summary),
        None => ("GetComics", details.synopsis.as_str()),
    };
    if !synopsis.is_empty() {
        push("", plain);
        push(&format!("Synopsis ({source})"), head);
        push(synopsis, plain);
    }
    if !details.contained_issues.is_empty() {
        push("", plain);
        push(&format!("Contains ({})", details.contained_issues.len()), head);
        for issue in &details.contained_issues {
            push(&format!("• {issue}"), plain);
        }
    }
    push("", plain);
    push("Downloads", head);
    if details.groups.is_empty() {
        push("No download links found", dim);
    }
    let mut heading = "";
    for group in &details.groups {
        let mirrors: Vec<String> = group
            .mirrors
            .iter()
            .map(|m| match m.source_type {
                SourceType::Direct => m.label.clone(),
                SourceType::External => format!("{} (browser)", m.label),
            })
            .collect();
        let mirrors = mirrors.join(", ");
        if details.groups.len() == 1 {
            push(&mirrors, plain);
            break;
        }
        if group.heading != heading {
            heading = &group.heading;
            push(heading, dim);
        }
        push(&format!("• {}: {mirrors}", group.name()), plain);
    }
    lines
}

/// The ComicVine facts that are there, as shown
fn vine_fields(meta: &MergedMetadata) -> Vec<(&'static str, String)> {
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    let mut fields = vec![
        ("Series", meta.series.clone()),
        ("Title", text(&meta.title)),
        ("Issue", text(&meta.number)),
        ("Publisher", text(&meta.publisher)),
        ("Date", text(&meta.date)),
        ("Writer", meta.writers.join(", ")),
        ("Artist", meta.pencillers.join(", ")),
        ("Cover", meta.cover_artists.join(", ")),
        ("Characters", meta.characters.join(", ")),
        ("Story arcs", meta.story_arcs.join(", ")),
        ("Web", meta.url.clone()),
    ];
    fields.retain(|(_, value)| !value.is_empty());
    fields
}

/// `text` in lines of at most `width` columns, broken between words where possible.
/// An empty line in the text stays one.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            for c in word.chars() {
                if line.width() + c.width().unwrap_or(0) > width {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    lines
}

/// Every mirror of the selected download, with its URL and what became of it
fn draw_mirrors(f: &mut Frame, app: &mut App, area: Rect, scroll: &mut u16) {
    let Some(task) = app.downloads.get(app.downloads_state.selected().unwrap_or(0)) else { return };
    let theme = app.theme();
    let popup = centered_rect(100, 80, area);
    let lines = mirror_lines(theme, task, popup.width.max(1).into());

    let visible = popup.height.saturating_sub(2);
    *scroll = (*scroll).min((lines.len() as u16).saturating_sub(visible));

    // No side borders, so that selecting a wrapped URL picks up nothing else
    let block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .title(format!("{MIRRORS_TITLE}[Esc] Close "))
        .border_style(Style::default().fg(theme.border_focused))
        .style(theme.text());
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);
    let mut close = Rect { height: popup.height.min(1), ..popup };
    take_left(&mut close, MIRRORS_TITLE.width() as u16);
    close.width = close.width.min(11);
    app.areas.add(close, Target::Key(KeyCode::Esc));
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(lines).scroll((*scroll, 0)).block(block), popup);
}

/// The page of Page Peek, over everything else: what it is, then the image or
/// why there is none
fn draw_peek(f: &mut Frame, app: &mut App, area: Rect, peek: &mut Peek) {
    let theme = app.theme();
    app.areas.targets.clear();
    app.areas.popup = area;
    app.areas.popups.push(area);
    let block = Block::bordered()
        .title(format!(" Page Peek: {} ", truncate_to_width(&peek.title, usize::from(area.width).saturating_sub(16))))
        .border_style(Style::default().fg(theme.border_focused))
        .style(theme.text());
    let inside = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(0), Constraint::Length(1)]).areas(inside);
    peek.fit(body);

    let many = peek.files.len() > 1;
    let file = peek.files[peek.file].file_name().unwrap_or_default().to_string_lossy().into_owned();
    let of = if many { format!("  (file {}/{})", peek.file + 1, peek.files.len()) } else { String::new() };
    let file = truncate_to_width(&file, usize::from(header.width).saturating_sub(of.width()));
    let shown = peek.cache.get_mut(&peek.page);
    let mut facts = String::new();
    if let Some(page) = peek.pages.get(peek.page) {
        facts = format!("Page {} / {}", peek.page + 1, peek.pages.len());
        if let Some(info) = shown.as_ref().and_then(|s| s.info) {
            let format = format!("{:?}", info.format).to_uppercase();
            facts += &format!(" · {}×{} · {format}", info.width, info.height);
        }
        facts += &format!(" · {} · {}", download::format_bytes(page.size), page.name);
    }
    let lines = vec![Line::styled(format!("{file}{of}"), theme.text()), Line::from(facts)];
    f.render_widget(Paragraph::new(lines).style(Style::default().fg(theme.fg_muted)), header);

    let packed = peek.pages.get(peek.page).map_or(0, |p| p.compressed);
    let (message, color) = match shown {
        _ if peek.error.is_some() => (peek.error.clone().unwrap_or_default(), theme.error),
        None => ("Loading...".to_string(), theme.fg_muted),
        Some(shown) => match (&shown.error, &mut shown.image) {
            (Some(why), _) => (format!("This page cannot be shown: {why}"), theme.error),
            // An error popup would leave holes in the image
            (None, Some(_)) if app.error_message.is_some() => (String::new(), theme.fg),
            (None, Some(image)) => {
                let size = image.size_for(peek::RESIZE, body);
                // ratatui-image moves the cursor wrongly after a Kitty image one column wide
                if size.width >= 2 {
                    let [middle] = Layout::horizontal([Constraint::Length(size.width)]).flex(Flex::Center).areas(body);
                    image.render(Rect { height: size.height, ..middle }, f.buffer_mut());
                }
                (String::new(), theme.fg)
            }
            (None, None) => (
                format!(
                    "The page decodes, but this terminal has no image protocol (Kitty, Sixel or iTerm2) to show it. {} in the archive.",
                    download::format_bytes(packed)
                ),
                theme.warning,
            ),
        },
    };
    let message = Paragraph::new(message).wrap(Wrap { trim: true }).centered().style(Style::default().fg(color));
    f.render_widget(message, body);

    let mut buttons = vec![
        ("[h] ◀", KeyCode::Char('h')),
        ("[l] ▶", KeyCode::Char('l')),
        ("[g] First", KeyCode::Char('g')),
        ("[G] Last", KeyCode::Char('G')),
        ("[Esc] Close", KeyCode::Esc),
    ];
    if many {
        buttons.extend([("[[] File ◀", KeyCode::Char('[')), ("[]] File ▶", KeyCode::Char(']'))]);
    }
    draw_buttons(f, theme, &mut app.areas, footer, &buttons);
}

const MIRRORS_TITLE: &str = " Mirrors (↑↓ scroll) ";

/// Cut into lines here, so that the number of lines to scroll through is known
fn mirror_lines(theme: Theme, task: &DownloadTask, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut push = |text: &str, color: Color| {
        let chars: Vec<char> = text.chars().collect();
        for part in chars.chunks(width) {
            lines.push(Line::styled(part.iter().collect::<String>(), Style::default().fg(color)));
        }
    };
    push(&task.title, theme.fg);
    push("Page:", theme.fg_muted);
    push(&task.url, theme.fg);
    if let Some(path) = &task.links_file {
        push("Links saved to:", theme.accent_alt);
        push(&path.display().to_string(), theme.fg);
    }
    if let Some(saved) = &task.saved {
        push("Saved to:", theme.success);
        push(&saved.folder.display().to_string(), theme.fg);
    }
    if let (DownloadStatus::Failed, Some(error)) = (&task.status, &task.error) {
        push(error, theme.error);
    }
    // Which of them it will be is not chosen yet
    for group in task.groups.iter().filter(|_| task.status == DownloadStatus::Choosing) {
        push(&group.name(), theme.heading);
        for mirror in &group.mirrors {
            push(&mirror.label, theme.fg_muted);
            push(&mirror.url, theme.fg);
        }
    }
    for (mirror, state) in &task.mirrors {
        let (outcome, color) = match state {
            MirrorState::Untried => ("not tried".to_string(), theme.fg_muted),
            MirrorState::Trying if task.status == DownloadStatus::Downloading => ("downloading".to_string(), theme.accent),
            MirrorState::Trying if task.status == DownloadStatus::Extracting => ("processing".to_string(), theme.accent),
            MirrorState::Trying => ("stopped".to_string(), theme.warning),
            MirrorState::Succeeded => ("succeeded".to_string(), theme.success),
            MirrorState::Failed(reason) => (format!("failed: {reason}"), theme.error),
            MirrorState::External => ("external, open in a browser".to_string(), theme.accent_alt),
        };
        push(&format!("{} - {outcome}", mirror.label), color);
        push(&mirror.url, theme.fg);
    }
    lines
}

/// The shortcuts of what is on screen, as buttons. Most important first:
/// those that do not fit are left out.
fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.theme();
    let esc = KeyCode::Esc;
    let buttons: Vec<(&str, KeyCode)> = match (&app.input_focus, app.active_tab) {
        (InputFocus::BrowseSearch, _) => vec![("[Enter] Search", KeyCode::Enter), ("[Esc] Cancel", esc)],
        (InputFocus::OptionEdit(_), _) => vec![("[Enter] Apply", KeyCode::Enter), ("[Esc] Cancel", esc)],
        (InputFocus::Normal, ActiveTab::Browse) => {
            // The view is not known before the results are drawn, just above
            let view = match app.view_mode {
                ViewMode::List => "[v] List",
                ViewMode::Grid => "[v] Grid",
                ViewMode::Scroll => "[v] Scroll",
            };
            let mut buttons = vec![
                ("[Enter] Download", KeyCode::Enter),
                ("[Space] Select", KeyCode::Char(' ')),
                ("[i] Info", KeyCode::Char('i')),
                (view, KeyCode::Char('v')),
                ("[p] Prev", KeyCode::Char('p')),
                ("[n] Next", KeyCode::Char('n')),
                ("[a] All", KeyCode::Char('a')),
                ("[D] Folder", KeyCode::Char('D')),
                ("[q] Quit", KeyCode::Char('q')),
            ];
            // Scrolling turns the pages
            if app.view_mode == ViewMode::Scroll {
                buttons.retain(|(_, key)| !matches!(key, KeyCode::Char('p' | 'n')));
            }
            if app.is_searching() {
                buttons.insert(0, ("[Esc] Back", esc));
            }
            buttons
        }
        (InputFocus::Normal, ActiveTab::Downloads) => {
            let mut buttons = vec![
                ("[c] Cancel", KeyCode::Char('c')),
                ("[d] Clear", KeyCode::Char('d')),
                ("[p] Peek", KeyCode::Char('p')),
                ("[v] Mirrors", KeyCode::Char('v')),
                ("[s] Sync", KeyCode::Char('s')),
                ("[Esc] Browse", esc),
                ("[S] All", KeyCode::Char('S')),
                ("[q] Quit", KeyCode::Char('q')),
            ];
            let task = app.downloads_state.selected().and_then(|i| app.downloads.get(i));
            if task.is_some_and(|t| t.status == DownloadStatus::Choosing) {
                buttons.insert(0, ("[Enter] Choose books", KeyCode::Enter));
            }
            buttons
        }
        (InputFocus::Normal, ActiveTab::Options) => {
            let mut buttons =
                vec![("[Space] Change", KeyCode::Char(' ')), ("[s] Save", KeyCode::Char('s')), ("[r] Reset", KeyCode::Char('r'))];
            match OptionItem::ALL[app.options_cursor] {
                OptionItem::Date => buttons.push(("[d] Next year", KeyCode::Char('d'))),
                OptionItem::Min
                | OptionItem::Max
                | OptionItem::GridResults
                | OptionItem::ListResults
                | OptionItem::MaxColumns
                | OptionItem::ParallelDownloads => {
                    buttons.extend([("[-] Less", KeyCode::Char('-')), ("[+] More", KeyCode::Char('+'))]);
                }
                OptionItem::Theme => buttons.extend([("[←] Previous", KeyCode::Left), ("[→] Next", KeyCode::Right)]),
                _ => {}
            }
            buttons.extend([("[Esc] Browse", esc), ("[q] Quit", KeyCode::Char('q'))]);
            buttons
        }
    };
    draw_buttons(f, theme, &mut app.areas, area, &buttons);
}

type HelpGroup = (&'static str, &'static [(&'static str, &'static str)]);

const HELP: [HelpGroup; 9] = [
    (
        "Everywhere",
        &[
            ("Tab/Shift+Tab", "Next / previous tab"),
            ("Esc", "Close popup, stop typing, leave search,"),
            ("", "or go back to Browse, in that order"),
            ("?", "Show or close this help"),
            ("q", "Quit"),
            ("Ctrl+C", "Quit, also while typing"),
        ],
    ),
    (
        "Typing",
        &[
            ("←/→", "Move; with Ctrl, or Alt+B/F, by word"),
            ("Ctrl+A/E", "Start / end of line, as Home / End"),
            ("Ctrl+W", "Delete word back, as Ctrl/Alt+Backspace"),
            ("Alt+D", "Delete word forward, as Ctrl+Delete"),
            ("Ctrl+U/K", "Delete to start / end of line"),
        ],
    ),
    (
        "Browse",
        &[
            ("↑/k ↓/j", "Move up / down"),
            ("←/h →/l", "Move left / right"),
            ("/", "Type a search; Enter runs it"),
            ("1 - 5", "Latest, Marvel, DC, Image, Indie"),
            ("[ ]", "Previous / next feed"),
            ("n / p", "Next / previous page (list, grid)"),
            ("v", "List, grid or scroll view"),
            ("Space", "Select a result"),
            ("a", "Select all or none"),
            ("Enter", "Download"),
            ("D", "Download to a folder"),
            ("i", "Info: ↑↓ scroll, Enter/D download"),
            ("R", "Reload the Komga library"),
            ("m", "Match volume (Info, ComicVine on)"),
            ("x/Backspace", "Back to auto-match (in the matches)"),
        ],
    ),
    (
        "Downloads",
        &[
            ("↑/k ↓/j", "Move up / down"),
            ("Enter", "Choose books, if the page has several"),
            ("c", "Cancel a download"),
            ("d", "Clear finished"),
            ("p", "Page Peek at a finished .cbz"),
            ("v", "Mirrors and URLs"),
            ("s", "Sync with rsync, or retry"),
            ("S", "Sync all not yet synced"),
        ],
    ),
    (
        "Choose Books",
        &[
            ("↑/k ↓/j", "Move up / down"),
            ("Space", "Tick a book"),
            ("a", "Tick all or none"),
            ("Enter", "Download the ticked, or this one"),
            ("Esc", "Cancel; Enter in Downloads asks again"),
        ],
    ),
    ("Mirror Popup", &[("↑/k ↓/j", "Scroll"), ("v / Esc", "Close")]),
    (
        "Page Peek",
        &[
            ("h/← l/→", "Previous / next page (or wheel)"),
            ("g/Home G/End", "First / last page"),
            ("[ ]", "Previous / next .cbz file"),
            ("p / q / Esc", "Close"),
        ],
    ),
    (
        "Options",
        &[
            ("↑/k ↓/j", "Move up / down"),
            ("Space/Enter", "Toggle or edit the option"),
            ("d  +/-", "Change a filter or number"),
            ("←/→", "Change the theme"),
            ("s", "Save as defaults"),
            ("r", "Reset to built-in defaults"),
            ("Enter/Esc", "Apply or cancel an edit"),
        ],
    ),
    (
        "Mouse Controls",
        &[
            ("Click", "Select, or press a button or tab"),
            ("Click [×]", "Leave the search"),
            ("Double-click", "Toggle a result (or click its [ ])"),
            ("Middle-click", "Info on a result"),
            ("Wheel", "Scroll lists and popups"),
            ("Outside", "Click outside a popup to close it"),
        ],
    ),
];

/// The shortcuts, those of the current tab first
fn draw_help_overlay(f: &mut Frame, app: &mut App, area: Rect, scroll: &mut u16) {
    let theme = app.theme();
    let current = match app.active_tab {
        ActiveTab::Browse => 2,
        ActiveTab::Downloads => 3,
        ActiveTab::Options => 7,
    };
    let mut order: Vec<usize> = (0..HELP.len()).collect();
    order.sort_by_key(|&i| i != current);
    let mut lines = Vec::new();
    for index in order {
        let (name, keys) = HELP[index];
        let (color, mark) = if index == current { (theme.border_focused, "▶ ") } else { (theme.heading, "  ") };
        lines.push(Line::styled(format!("{mark}{name}"), Style::default().fg(color).add_modifier(Modifier::BOLD)));
        for (key, what) in keys {
            lines.push(Line::from(vec![
                Span::styled(format!("    {key:<14}"), Style::default().fg(theme.accent)),
                Span::raw(*what),
            ]));
        }
        lines.push(Line::from(""));
    }

    let width = 64.min(area.width);
    // Borders and the close button
    let height = (lines.len() as u16 + 3).min(area.height);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    app.areas.targets.clear();
    app.areas.popup = popup;
    app.areas.popups.push(popup);

    let block =
        Block::bordered().title(" Help (↑↓ scroll) ").border_style(Style::default().fg(theme.border_focused)).style(theme.text());
    let inside = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [body, footer] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inside);
    *scroll = (*scroll).min((lines.len() as u16).saturating_sub(body.height));
    f.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), body);
    draw_buttons(f, theme, &mut app.areas, footer, &[("[Esc / ?] Close", KeyCode::Esc)]);
}

fn draw_error_popup(f: &mut Frame, theme: Theme, area: Rect, error: &str) -> Rect {
    let popup_area = centered_rect(60, 40, area);
    f.render_widget(Clear, popup_area);

    let error_text = Paragraph::new(vec![
        Line::from(""),
        Line::from(vec![Span::styled("  ⚠ Error", Style::default().fg(theme.error).add_modifier(Modifier::BOLD))]),
        Line::from(""),
        Line::from(format!("  {}", error)),
        Line::from(""),
        Line::from(vec![Span::styled("  Press any key or click to dismiss", Style::default().fg(theme.fg_muted))]),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Error ")
            .border_style(Style::default().fg(theme.error))
            .style(theme.text()),
    )
    .wrap(Wrap { trim: false });

    f.render_widget(error_text, popup_area);
    popup_area
}

/// Draw a row of buttons that act like keys. One that does not fit is left out.
fn draw_buttons(f: &mut Frame, theme: Theme, areas: &mut LayoutAreas, mut area: Rect, buttons: &[(&str, KeyCode)]) {
    for &(label, key) in buttons {
        let width = label.width() as u16 + 2;
        if width > area.width {
            return;
        }
        let button = take_left(&mut area, width);
        take_left(&mut area, 1);
        f.render_widget(Paragraph::new(format!(" {label} ")).style(theme.highlight()), button);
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
    let split = if text[fits..].starts_with(' ') { fits } else { text[..fits].rfind(' ').filter(|&i| i > 0).unwrap_or(fits) };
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
    fn api_key_is_masked() {
        assert_eq!(mask("abcdefgh"), "••••efgh");
        assert_eq!(mask("abcd"), "••••");
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.active_tab = ActiveTab::Options;
        app.config.comicvine_api_key = "secretkey1234".into();
        app.options_cursor = OptionItem::ALL.len() - 1;
        let shown = screen_of(&mut app, 100, 40);
        assert!(shown.contains("••••1234") && !shown.contains("secretkey"), "{shown}");
    }

    #[test]
    fn help_leads_with_this_screen_scrolls_and_closes() {
        use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.active_tab = ActiveTab::Options;
        let key = |app: &mut App, code| app.handle_key(KeyEvent::from(code));
        let mouse = |app: &mut App, kind, column, row| {
            let event = MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE };
            app.handle_mouse(event, std::time::Instant::now())
        };

        let open = |app: &App| matches!(app.active_modal, Some(Modal::Help { .. }));
        let scrolled = |app: &App| match app.active_modal {
            Some(Modal::Help { scroll }) => scroll,
            _ => panic!("help is closed"),
        };

        key(&mut app, KeyCode::Char('?'));
        let top = screen_of(&mut app, 80, 20);
        assert!(top.contains("▶ Options") && !top.contains("Mouse Controls"), "{top}");
        for _ in 0..100 {
            key(&mut app, KeyCode::Char('j'));
        }
        assert!(screen_of(&mut app, 80, 20).contains("Mouse Controls"));
        let end = scrolled(&app);
        assert!(end < 100);
        mouse(&mut app, MouseEventKind::ScrollUp, 40, 10);
        assert_eq!(scrolled(&app), end - 1);

        // A click inside keeps it open; outside and on the button close it
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 40, 10);
        assert!(open(&app));
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 0, 0);
        assert!(!open(&app));
        key(&mut app, KeyCode::Char('?'));
        screen_of(&mut app, 80, 20);
        let (button, _) = app.areas.targets[0];
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), button.x, button.y);
        assert!(!open(&app) && app.active_tab == ActiveTab::Options);
        key(&mut app, KeyCode::Char('?'));
        key(&mut app, KeyCode::Char('?'));
        assert!(!open(&app));
        for (width, height) in [(1, 1), (10, 4), (200, 60)] {
            app.active_modal = Some(Modal::Help { scroll: 0 });
            screen_of(&mut app, width, height);
        }
    }

    #[test]
    fn help_hides_only_the_covers_under_it() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.view_choice = Some(ViewMode::Grid);
        app.comics = (0..30)
            .map(|i| ComicResult {
                title: format!("T{i}"),
                page_url: String::new(),
                thumbnail_url: None,
                ..ComicResult::default()
            })
            .collect();
        let covers = |app: &mut App| screen_of(app, 200, 40).matches("[No Cover]").count();
        let all = covers(&mut app);
        app.active_modal = Some(Modal::Help { scroll: 0 });
        let beside = covers(&mut app);
        assert!(beside > 0 && beside < all, "{beside} of {all}");
    }

    #[test]
    fn everything_fits_80x24() {
        let mut app = App::new(crate::Args::parse_from(["x", "-q", "saga"]), None).unwrap();
        app.comics =
            vec![ComicResult { title: "Saga".into(), page_url: String::new(), thumbnail_url: None, ..ComicResult::default() }];
        // The overflow row and its covers stay above the footer
        app.comics = vec![app.comics[0].clone(); 30];
        let rows = |app: &mut App| {
            let shown: Vec<char> = screen_of(app, 80, 24).chars().collect();
            shown.chunks(80).map(|row| row.iter().collect::<String>()).collect::<Vec<_>>()
        };
        let shown = rows(&mut app);
        for part in ["rustcomic", "Browse", "Downloads", "Options", "[?] Help"] {
            assert!(shown[0].contains(part), "header lacks {part}: {}", shown[0]);
        }
        assert!(shown[1].contains("Latest") && shown[1].contains("Indie"), "{}", shown[1]);
        assert!(shown[2].contains("/ saga") && shown[2].contains("[×]"), "{}", shown[2]);
        // Whole buttons only
        for tab in ActiveTab::ALL {
            app.active_tab = tab;
            let last = rows(&mut app).pop().unwrap();
            assert!(last.contains("[Esc]"), "{last}");
            assert_eq!(last.matches('[').count(), last.matches(']').count(), "{last}");
            for (area, _) in &app.areas.targets {
                assert!(area.right() <= 80 && area.bottom() <= 24, "{area:?}");
            }
        }
    }

    #[test]
    fn the_next_row_fills_the_room_left_over() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.view_choice = Some(ViewMode::Scroll);
        app.comics = (0..30)
            .map(|i| ComicResult {
                title: format!("T{i}"),
                page_url: String::new(),
                thumbnail_url: None,
                ..ComicResult::default()
            })
            .collect();
        // At 80 columns a card is 26 by 22
        for (height, shown) in [(24, 3), (29, 6), (40, 6), (51, 9)] {
            screen_of(&mut app, 80, height);
            let results: Vec<Rect> =
                app.areas.targets.iter().filter(|(_, t)| matches!(t, Target::Result(_))).map(|(area, _)| *area).collect();
            assert_eq!(results.len(), shown, "height {height}");
            // Down to the border of the results, and not over it or the footer
            let bottom = app.areas.viewport.bottom() - 1;
            assert_eq!(results.iter().map(|a| a.bottom()).max(), Some(bottom));
        }
    }

    #[test]
    fn card_height_follows_width_and_font() {
        assert_eq!(card_height(26, (10, 20)), 22);
        assert_eq!(card_height(40, (10, 20)), 32);
        // Taller cells need fewer lines
        assert_eq!(card_height(26, (8, 24)), 16);
        assert_eq!(card_height(1, (10, 0)), 5);
    }

    #[test]
    fn info_cover_keeps_clear_of_the_buttons() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.view_choice = Some(ViewMode::Grid);
        let comic = ComicResult { title: "Saga".into(), page_url: "u".into(), thumbnail_url: None, ..ComicResult::default() };
        app.comics = vec![comic.clone(); 12];
        let cover = Some("http://127.0.0.1:1/cover".to_string());
        app.details.insert("u".into(), ComicDetails { title: "Saga".into(), cover_url: cover, ..ComicDetails::default() });
        app.active_modal = Some(Modal::Info(InfoPane { comic, scroll: 0, error: None }));
        for (width, height) in [(80, 24), (80, 14), (121, 40), (242, 60)] {
            // Placements only: fetching needs a runtime
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|f| {
                    app.areas = LayoutAreas::default();
                    let Some(Modal::Info(mut info)) = app.active_modal.take() else { unreachable!() };
                    draw_info(f, &mut app, f.area(), &mut info);
                    app.active_modal = Some(Modal::Info(info));
                })
                .unwrap();
            let [cover] = &app.areas.covers[..] else { panic!("one cover at {width}x{height}") };
            let popup = app.areas.popup;
            let buttons = app.areas.targets.iter().map(|(area, _)| *area).collect::<Vec<_>>();
            assert!(!buttons.is_empty() && buttons.iter().all(|b| b.y == popup.bottom() - 2));
            // A blank row between
            assert!(cover.clip.bottom() < popup.bottom() - 2, "{cover:?} in {popup}");
            assert_eq!((cover.layer, cover.area), (1, cover.clip));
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
    fn selected_results_stand_out_in_every_view() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.comics = (0..3)
            .map(|i| ComicResult {
                title: format!("T{i}"),
                page_url: String::new(),
                thumbnail_url: None,
                ..ComicResult::default()
            })
            .collect();
        // Cursor and selected, selected only, neither
        app.selected_indices = vec![0, 1];
        app.config.theme = "nord".into();
        let theme = app.theme();
        let draw_at = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
            terminal.draw(|f| draw(f, app)).unwrap();
            terminal.backend().buffer().clone()
        };

        app.view_choice = Some(ViewMode::List);
        let shown = draw_at(&mut app);
        let area = inner(app.areas.viewport);
        let row = |y: u16| (area.x..area.right()).map(|x| shown[(x, area.y + y)].symbol()).collect::<String>();
        assert!(row(0).starts_with("▶[✓]") && row(1).starts_with(" [✓]") && row(2).starts_with(" [ ]"));
        let cell = |x: u16, y: u16| &shown[(area.x + x, area.y + y)];
        assert_eq!((cell(2, 0).fg, cell(2, 1).fg), (theme.success, theme.success));
        // The whole row is tinted
        assert_eq!((cell(60, 0).bg, cell(60, 1).bg, cell(60, 2).bg), (theme.highlight_bg, theme.highlight_bg, Color::Reset));
        let title = |y| cell(9, y).fg;
        assert_eq!((title(0), title(1), title(2)), (theme.highlight_fg, theme.highlight_fg, theme.fg));

        for view in [ViewMode::Grid, ViewMode::Scroll] {
            app.view_choice = Some(view);
            app.results_state.select(Some(0));
            let shown = draw_at(&mut app);
            let corner = |app: &App, index| {
                let (card, _) = app.areas.targets.iter().find(|(_, t)| *t == Target::Result(index)).unwrap();
                let cell = &shown[(card.x, card.y)];
                (cell.symbol().to_string(), cell.fg)
            };
            assert_eq!(corner(&app, 0), ("╔".into(), theme.border_focused));
            assert_eq!(corner(&app, 1), ("╔".into(), theme.success));
            assert_eq!(corner(&app, 2), ("┌".into(), theme.border));
            let text: String = shown.content().iter().map(|c| c.symbol()).collect();
            assert_eq!(text.matches("✓ SELECTED").count(), 2);

            // A focused card without a selection keeps its single line
            app.results_state.select(Some(2));
            let shown = draw_at(&mut app);
            let (card, _) = app.areas.targets.iter().find(|(_, t)| *t == Target::Result(2)).unwrap();
            assert_eq!((shown[(card.x, card.y)].symbol(), shown[(card.x, card.y)].fg), ("┌", theme.border_focused));
        }

        for width in [40, 120] {
            assert!(screen(&mut app, width).contains(" 2 selected "), "{width}");
        }
        app.selected_indices.clear();
        assert!(!screen(&mut app, 120).contains("selected"));
    }

    /// Whatever is behind the terminal shows through the screen and the popups
    #[test]
    fn the_checklist_scrolls_and_its_rows_are_clicked() {
        use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.active_tab = ActiveTab::Downloads;
        let mut task = DownloadTask::new(1, "Usagi Yojimbo".into(), "u".into());
        task.status = DownloadStatus::Choosing;
        task.groups = (1..=28)
            .map(|n| crate::scraper::DownloadGroup {
                heading: if n < 10 { "Saga Collections" } else { "Trade Paperbacks" }.into(),
                title: format!("Vol. {n}"),
                size: Some("898 MB".into()),
                mirrors: Vec::new(),
            })
            .collect();
        app.downloads = vec![task];
        assert!(screen_of(&mut app, 80, 24).contains("[Enter] Choose books"));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        let top = screen_of(&mut app, 80, 24);
        for shown in ["Choose books (0 of 28 ticked)", "Saga Collections", "▶ [ ] Vol. 1 (898 MB", "[a] All", "[Esc] Cancel"] {
            assert!(top.contains(shown), "{shown} is not in {top}");
        }
        let (row, _) = *app.areas.targets.iter().find(|(_, t)| *t == Target::Book(2)).unwrap();
        let click = MouseEventKind::Down(MouseButton::Left);
        app.handle_mouse(
            MouseEvent { kind: click, column: row.x, row: row.y, modifiers: KeyModifiers::NONE },
            std::time::Instant::now(),
        );
        assert!(screen_of(&mut app, 80, 24).contains("▶ [✓] Vol. 3 "));
        for _ in 0..40 {
            app.handle_key(KeyEvent::from(KeyCode::Down));
        }
        let end = screen_of(&mut app, 80, 24);
        assert!(end.contains("▶ [ ] Vol. 28 ") && end.contains("(1 of 28 ticked)"), "{end}");
        for (width, height) in [(1, 1), (10, 4), (200, 60)] {
            screen_of(&mut app, width, height);
        }
    }

    #[test]
    fn no_theme_paints_the_background() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        let comic = ComicResult { title: "T".into(), page_url: "u".into(), thumbnail_url: None, ..ComicResult::default() };
        app.comics = vec![comic.clone(); 3];
        app.selected_indices = vec![1];
        let mut task = DownloadTask::new(1, "T".into(), "u".into());
        task.status = DownloadStatus::Failed;
        let mut asking = DownloadTask::new(2, "Saga".into(), "u".into());
        asking.status = DownloadStatus::Choosing;
        let group = |heading: &str, title: &str| crate::scraper::DownloadGroup {
            heading: heading.into(),
            title: title.into(),
            size: Some("9 MB".into()),
            mirrors: Vec::new(),
        };
        asking.groups = vec![group("", "Saga #1 – 50"), group("TPBs", "Saga Vol. 1")];
        app.downloads = vec![task, asking.clone()];
        let info = || InfoPane { comic: comic.clone(), scroll: 0, error: Some("e".into()) };
        let books = || {
            let mut picker = BookPicker::new(&asking);
            picker.ticked[1] = true;
            picker
        };
        let popups: [&dyn Fn() -> Option<Modal>; 5] = [
            &|| None,
            &|| Some(Modal::Help { scroll: 0 }),
            &|| Some(Modal::Mirrors { scroll: 0 }),
            &|| Some(Modal::Info(info())),
            &|| Some(Modal::Books(books())),
        ];
        for name in config::THEMES {
            app.config.theme = name.into();
            let theme = app.theme();
            for (tab, view) in [
                (ActiveTab::Browse, ViewMode::List),
                (ActiveTab::Browse, ViewMode::Grid),
                (ActiveTab::Downloads, ViewMode::List),
                (ActiveTab::Options, ViewMode::List),
            ] {
                app.active_tab = tab;
                app.view_choice = Some(view);
                for (popup, error) in popups.iter().map(|p| (p, None)).chain([(&popups[0], Some("e".to_string()))]) {
                    app.active_modal = popup();
                    app.error_message = error;
                    let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
                    terminal.draw(|f| draw(f, &mut app)).unwrap();
                    let shown = terminal.backend().buffer();
                    let raised = |bg: Color| bg != Color::Reset;
                    assert!(shown.content().iter().all(|c| !raised(c.bg) || c.bg == theme.highlight_bg), "{name}");
                    // Highlights are single rows and labels, never an area
                    let share = shown.content().iter().filter(|c| raised(c.bg)).count();
                    assert!(share < shown.content().len() / 8, "{name}: {share}");
                    for popup in &app.areas.popups {
                        assert_eq!(shown[(popup.right() - 2, popup.y + 1)].bg, Color::Reset, "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn results_draw_at_any_width_and_scroll() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.comics = (0..30)
            .map(|i| ComicResult {
                title: format!("T{i} – Long – Title – Here"),
                page_url: String::new(),
                thumbnail_url: None,
                ..ComicResult::default()
            })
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
