# rustcomic

A terminal UI for searching and downloading comics from [getcomics.org](https://getcomics.org/), rewritten in Rust from the original [Python version](https://github.com/UlucKaymak/getcomics-downloader).

## Features

- Search getcomics.org and page through the results
- Browse results as a cover grid, a list, or one scrollable grid of all pages
- Keyboard and mouse control
- Background download queue, one download at a time, with progress and cancel
- Falls back to the next mirror when one fails, and saves links that need a browser to a text file
- Saves each comic in a folder for it or its series, with cleaned file names
- Unpacks `.zip` packs and can repack `.cbr` files as `.cbz`
- Search filters and download settings can be saved as defaults

Interrupted downloads are not resumed: the partial file is removed.

## Installation

Requires Rust 1.89 or newer. See [INSTALL.md](INSTALL.md) for distro-specific commands to install Rust and the build tools.

```bash
git clone https://github.com/BorNaja/RustComic
cd RustComic
./install.sh
```

`install.sh` builds the release binary, copies it to `~/.local/bin/rustcomic` and adds a menu entry. `uninstall.sh` removes both and keeps your comics, settings and cache. `update.sh` clones the newest code from GitHub and copies it over the folder; it lists what differs, asks first and saves the old folder as `RustComic-backup-<time>.tar.gz` beside it.

## Usage

### Interactive mode

```bash
rustcomic
```

Opens the terminal UI.

### Starting with a search

```bash
# Start with a search for Batman comics
rustcomic --query "batman"

# Only comics from 2023 or later
rustcomic --query "spider-man" --date 2023

# Only issues 5 to 10
rustcomic --query "xmen" --min 5 --max 10

# Specify download directory
rustcomic --query "xmen" --output ~/Comics
```

### CLI options

| Option | Short | Description |
|--------|-------|-------------|
| `--query` | `-q` | Search for this on startup |
| `--date` | `-d` | Only show comics from this year (YYYY) or later |
| `--output` | `-o` | Download directory (default: the saved one, or `~/Downloads/Comics`) |
| `--min` | | Only show issues with this number or higher |
| `--max` | | Only show issues with this number or lower |

The filters read the year and issue number from the title, such as `Batman #16 (2026)`, and apply to each results page. A title without the number a filter needs is hidden. Changed filters apply to the next search or page.

### Options screen

| Option | Default | Effect |
|--------|---------|--------|
| From year | None | Only show comics from this year or later (`d` cycles) |
| Min issue, Max issue | None | Only show issues in this range (`+`/`-`) |
| Output directory | `~/Downloads/Comics` | Where comics are saved |
| Clean filenames | on | Remove scanner and release tags such as `(Digital) (Zone-Empire)`, and leftover URL encoding |
| Unpack .zip packs | on | Unpack `.zip` packs; a `.zip` of page images is renamed to `.cbz`. Off keeps the `.zip` |
| Convert .cbr → .cbz | off | Repack `.cbr` files, using `unrar`, `7z` or `bsdtar` (the first found at startup) |
| Group by series | off | Save to `<output>/<series>/`, the series taken from the title, instead of `<output>/<file name>/` |
| Local staging | on | Download, unpack and convert in the staging directory, then move to the output directory. Off works in the output directory |
| Staging directory | empty | Blank uses `$XDG_CACHE_HOME/rustcomic/staging`, or `~/.cache/rustcomic/staging` |
| Results view | Auto | The view that results open in: Auto, List, Grid or Scroll. Auto is the grid from 80 columns, else the list |

| Key or mouse | Action |
|--------------|--------|
| `↑`/`k`, `↓`/`j`, wheel | Move between options |
| `Space`, `Enter`, click | Flip a checkbox |
| `Enter`, click | Edit a directory |
| `←`, `→`, `Home`, `End`, `Backspace`, click | Move and delete while editing |
| `Enter` / `Esc` | Apply or cancel the edit. A click elsewhere applies it, if it is valid |
| `s` | Save the current settings as defaults |
| `r` | Restore the built-in defaults; the file changes only on the next save |
| `Esc` / `b` | Go back |

`~` and `~/...` are expanded in directories. `(unsaved)` shows while the settings differ from the saved ones. A change applies to downloads queued after it; queued and running downloads keep their settings.

The default staging directory is on disk, as many Linux systems hold `/tmp` in memory. Only if no cache or home directory can be found is `rustcomic-staging` in the system temp directory used. A killed run can leave `rustcomic-*` folders in the staging directory, and the cache is not cleared on reboot, so delete them by hand. A download that could not be moved is kept there too; the error names it.

### Saved defaults

Settings are saved to `$XDG_CONFIG_HOME/rustcomic/config.toml`, or `~/.config/rustcomic/config.toml`. Precedence, highest first:

1. Flags given on the command line
2. The config file
3. Built-in defaults

A broken file is reported and ignored. Saving over it keeps a copy as `config.toml.bak`.

### Mirrors and fallback

A comic page usually offers several download buttons. The app collects all of them and tries the direct ones one at a time:

1. `Main Server` / `Download Now`
2. Other direct mirrors: `Mirror`, GetComics links and Pixeldrain

The next mirror is tried after an HTTP error, a web page instead of a comic (such as a Cloudflare check), an empty or cut-off file, or a network timeout (15 seconds to connect, 60 seconds without data). The partial file of a failed attempt is removed. Cancelling stops at once, and no further mirror is tried.

Pixeldrain file links (`pixeldrain.com/u/<id>`) are downloaded through Pixeldrain's API, also when a GetComics link redirects there.

Mediafire, Mega, Terabox, Pixeldrain albums (`/l/<id>`) and other hosts need a browser. If no direct mirror works, their links are saved to `<Title>_links.txt` in the download folder, together with why each direct mirror failed, and the download shows as `Saved Links`. A Pixeldrain file that could not be downloaded is listed there too. Without any such link, the download shows as `Failed`.

Press `v` on a download to see every mirror, its URL and what happened to it.

### Where downloads go

| Download | Result in the download folder |
|----------|-------------------------------|
| `Saga 1.cbz` (also `.cbr`, `.pdf`, `.rar`) | `Saga 1/Saga 1.cbz` |
| `Saga Pack.zip` holding comics | `Saga Pack/<files from the zip>` |
| `Saga 2.zip` holding only page images | `Saga 2/Saga 2.cbz` (renamed, not unpacked) |
| Links for a browser | `<Title>_links.txt`, in no subfolder |

The table shows the default settings. With Group by series, the folder is the series name.

Only `.zip` files are unpacked, never `.cbz`. A single folder around everything in the zip is left out, as are `__MACOSX`, `.DS_Store`, `._*` files and symlinks. Comic metadata (`.xml`, `.nfo`, `.txt`, `.sfv`) beside page images does not stop a zip from counting as a comic book. Comics already in the folder stay, except those with the same name, which are replaced. The `.zip` is removed after unpacking, and the list shows the folder and the number of files.

- A corrupt or empty zip, or one with a path leading outside its folder, is removed, and the next mirror is tried.
- A zip that unpacks to more than 8 GiB, is encrypted or uses a compression other than deflate is kept as downloaded, and the download shows as `Failed`.
- Cancelling while unpacking removes the zip and everything unpacked from it.
- A `.cbr` that cannot be converted is kept as it is, and the list says why. One that is really a zip needs no tool.

### Results views

Results open in the view set by **Results view** in Options. The default, Auto, is a grid of covers when the terminal is at least 80 columns wide, and a list otherwise. Press `v`, or click `[v] List | Grid | Scroll`, to switch at any time; your choice then stays until you quit or change the setting. The list is the compact view and never loads covers.

Scroll is the grid with all results in it: moving down near the end adds the next page below, until there are no more. It starts at page 1, so switching to it from a later page loads page 1 again and clears the selection. Next and previous page are not used there.

Covers are drawn with the best method the terminal supports, detected at startup:

| Method | Terminals (examples) |
|--------|----------------------|
| Kitty graphics | Kitty, Ghostty |
| iTerm2 images | iTerm2, WezTerm |
| Sixel | foot, xterm with Sixel enabled |
| Unicode half blocks | All others, such as Alacritty |

- Covers are fetched only for the cards on screen, at most 4 at a time. A cover that is larger than 5 MB, takes over 10 seconds or cannot be read shows `[No Cover]`.
- JPEG, PNG and WebP covers are supported.
- The font size is read once at startup. After zooming the terminal, restart to get sharp, well-fitting covers.
- To select text while the app has the mouse, hold `Shift` in most terminals (`Option` in iTerm2).

### Mouse

| Action | Effect |
|--------|--------|
| Click a tab, menu item or `[key]` button | Do what it says |
| Click a result or download | Move the cursor to it |
| Click an option | Flip its checkbox or edit its directory |
| Double-click a result, or click its `○` | Toggle selection |
| Click in the search box | Place the text cursor |
| Scroll wheel over results, downloads or options | Move the cursor and scroll; one row of covers per step in the grid |
| Click while a popup is open | Close the popup |

### Keyboard navigation

| Key | Action |
|-----|--------|
| `↑`/`k` | Move cursor up |
| `↓`/`j` | Move cursor down |
| `←`/`h`, `→`/`l` | Move cursor left / right (grid, scroll) |
| `Enter` | Confirm / Select |
| `Esc` | Go back |
| `Space` | Toggle selection (results), flip a checkbox (options) |
| `a` | Select all (results) |
| `n` | Next page (list, grid) |
| `p` | Previous page (list, grid) |
| `c` | Cancel download or unpacking |
| `d` | Clear finished downloads |
| `v` | Switch between list, grid and scroll (results), show the download's mirrors and URLs (downloads) |
| `s` / `r` | Save / reset the settings (options) |
| `?` | Toggle help |
| `q` | Quit (main menu) |
| `Ctrl+C` | Quit, cancelling the running download |

## Architecture

```
┌─────────────────────────────────────────┐
│              main.rs                    │
│     CLI args (clap) + Terminal setup    │
└─────────────────┬───────────────────────┘
                  │
    ┌─────────────┴─────────────┐
    │                           │
┌───┴──────────┐    ┌──────────┴───┐
│   app.rs     │    │   ui.rs      │
│ State+Events │    │  Rendering   │
└───┬──────────┘    └──────────────┘
    │
    ├──────────────┐
    │              │
┌───┴────────┐ ┌──┴───────────┐
│ scraper.rs │ │ download.rs  │
│ Web scrape │ │ File download│
└────────────┘ └──────────────┘
```

`archive.rs` moves finished downloads into their folders, unpacks zips and repacks `.cbr` files, on a blocking thread. `config.rs` holds the settings and their file, and `naming.rs` makes file and folder names. `filter.rs` holds the year and issue filters, and `grid.rs` the cursor movement of the cover grid. `covers.rs` fetches, decodes and scales covers. Searches, downloads and covers run in background tasks and report over channels that the main loop reads.

While drawing, `ui.rs` records the screen area of everything clickable. `app.rs` looks up mouse events there.

## Dependencies

| Component | Crate | Purpose |
|-----------|-------|---------|
| TUI | `ratatui` | Terminal UI rendering |
| Terminal | `crossterm` | Cross-platform terminal manipulation |
| Covers | `ratatui-image`, `image` | Terminal graphics, image decoding |
| Async | `tokio` | Async runtime |
| HTTP | `reqwest` | HTTP client (async) |
| Zip | `zip` | Unpacking comic packs, writing `.cbz` |
| Settings | `serde`, `toml` | Saved defaults |
| HTML | `scraper` | HTML parsing (CSS selectors) |
| CLI | `clap` | Argument parsing |
| Errors | `anyhow` | Error handling |

## License

GPL v2. See [LICENSE](LICENSE).

## Acknowledgments

- Original Python version by [UlucKaymak](https://github.com/UlucKaymak/getcomics-downloader)
- [getcomics.org](https://getcomics.org/) for the comic database
