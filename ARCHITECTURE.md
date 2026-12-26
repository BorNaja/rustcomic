# Architecture

How the code of rustcomic is laid out, for those who want to change it.

## Overview

```
┌─────────────────────────────────────────┐
│              main.rs                    │
│     CLI args (clap) + Terminal setup    │
│     (search, get and sync: cli.rs)      │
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

Searches, downloads and covers run in background tasks and report over channels that the main loop reads.

While drawing, `ui.rs` records the screen area of everything clickable. `app.rs` looks up mouse events there.

## Modules

All are in `src/`.

| Module | What it does |
|--------|--------------|
| `main.rs` | CLI arguments and terminal setup |
| `cli.rs` | The `search`, `get` and `sync` commands |
| `app.rs` | State and events |
| `ui.rs` | Rendering |
| `scraper.rs` | Reads the pages of getcomics.org |
| `download.rs` | Downloads files |
| `archive.rs` | Moves finished downloads into their folders, unpacks zips and repacks `.cbr` files, on a blocking thread |
| `container.rs` | Tells what an archive is by its first bytes, and whether a RAR or 7z is whole |
| `cbz.rs` | Reads and verifies a `.cbz` |
| `postprocess.rs` | Strips junk and optimizes pages |
| `peek.rs` | Page Peek |
| `notify.rs` | Sends notifications |
| `config.rs` | Holds the settings, and reads and writes the files that are kept |
| `naming.rs` | Makes file and folder names |
| `theme.rs` | Holds the colors of the themes |
| `filter.rs` | Holds the year and issue filters |
| `grid.rs` | Moves the cursor in the cover grid |
| `history.rs` | Keeps downloads and syncs between sessions |
| `input.rs` | Holds the editing keys of text inputs |
| `covers.rs` | Fetches, decodes and scales covers |
| `kitty.rs` | Lets a popup cut into a cover with Kitty graphics |
| `diskcache.rs` | Keeps files in the cache directory |
| `rsync.rs` | Pushes finished downloads with `rsync` |
| `info.rs` | The Info pane |
| `books.rs` | The checklist of a page with several books |
| `comicvine.rs` | The ComicVine API client and matching |
| `overrides.rs` | Keeps the volumes you chose |
| `komga.rs` | Lists a Komga library |
| `ownership.rs` | Matches posts against the Komga library and the history |
| `comicinfo.rs` | Writes `ComicInfo.xml` |

## Dependencies

| Component | Crate | Purpose |
|-----------|-------|---------|
| TUI | `ratatui` | Terminal UI rendering |
| Terminal | `crossterm` | Cross-platform terminal manipulation |
| Covers | `ratatui-image`, `image` | Terminal graphics, image decoding |
| Pages | `image`, `webp-lossy` | Verifying and re-encoding pages, in pure Rust |
| Async | `tokio` | Async runtime |
| HTTP | `reqwest` | HTTP client (async) |
| Zip | `zip` | Unpacking comic packs, writing `.cbz` |
| Settings | `serde`, `toml` | Saved defaults |
| ComicVine | `serde_json` | Reading API answers |
| Rsync arguments | `shlex` | Splitting them as a shell would |
| HTML | `scraper` | HTML parsing (CSS selectors) |
| CLI | `clap` | Argument parsing |
| Errors | `anyhow` | Error handling |
