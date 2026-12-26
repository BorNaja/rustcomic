# rustcomic

A terminal UI and command-line tool for [getcomics.org](https://getcomics.org/): search, browse and download comics. Written in Rust, after the original [Python version](https://github.com/UlucKaymak/getcomics-downloader); the Linux release binaries are statically linked.

**New in v0.6.0:** a checklist for pages with several books (`Choose Books`), `search`, `get` and `sync` commands for scripts, 10 color themes with transparent popups, and weekly packs left out of feeds and searches. See the [changelog](CHANGELOG.md).

## Features

**Download**

- **Commands for scripts:** `search`, `get` and `sync` work without the UI ([commands](USAGE.md#commands-for-scripts))
- **Parallel downloads:** 1 to 5 at once (2 by default), each with its own progress and cancel
- **Resume after restart:** unfinished downloads go on at the next launch ([history and resume](USAGE.md#history-and-resume))
- **Pages with several books:** tick the volumes or parts you want ([several books](USAGE.md#several-books-on-one-page))
- **Mirror fallback:** the next mirror is tried when one fails ([mirrors](USAGE.md#mirrors-and-fallback))

**Organize**

- **Series folders** such as `Void Rivals (2023)/`, and `ComicInfo.xml` tags, both through [ComicVine](CONFIGURATION.md#comicvine-experimental) (experimental, needs a free API key)
- **Archives:** unpacks `.zip` packs, optionally repacks `.cbr` as `.cbz`, and cleans up file names ([where downloads go](USAGE.md#where-downloads-go))
- **Verification:** strips junk files and decodes every page of a `.cbz` ([archive verification](CONFIGURATION.md#archive-verification))
- **Image optimization:** optionally scales down and re-encodes pages ([image optimization](CONFIGURATION.md#image-optimization))
- **Page Peek:** look through a finished `.cbz` in the terminal ([Page Peek](USAGE.md#page-peek))

**Sync**

- **`rsync` push** to a server or NAS, such as the library folder that Komga or Kavita reads ([rsync](CONFIGURATION.md#rsync))
- **Notifications** when the queue, or each download, is done ([notifications](CONFIGURATION.md#notifications))

**Browse**

- **Feeds and search:** Latest, Marvel, DC, Image and Indie on keys `1`-`5` ([feeds and search](USAGE.md#feeds-and-search))
- **Cover grid, list or endless scroll,** with covers cached on disk ([results views](USAGE.md#results-views))
- **Already owned:** `[Komga]` and `[Local]` badges on comics you have ([already owned](CONFIGURATION.md#already-owned))
- **Info pane** with synopsis, size, contents and mirrors ([info pane](USAGE.md#info-pane))
- **Keyboard and mouse** control ([keys](USAGE.md#keyboard-navigation), [mouse](USAGE.md#mouse))
- **Themes:** 10 color presets, including your terminal's own colors ([themes](CONFIGURATION.md#themes))

## Quick Install

Download a binary for Linux or macOS from the [releases page](https://github.com/BorNaja/RustComic/releases), unpack it and run `./rustcomic`. Or build it with Cargo (Rust 1.91 or newer):

```bash
cargo install --git https://github.com/BorNaja/RustComic
```

See [INSTALL.md](INSTALL.md) for the [archive for your system](INSTALL.md#prebuilt-binaries), getting past macOS Gatekeeper, building with [`./install.sh`](INSTALL.md#build-from-source), and the [build tools](INSTALL.md#rust-and-build-tools) for your distro.

## Quick Start

Open the terminal UI on the latest releases:

```bash
rustcomic
```

Press `/` to search, `Space` to select, `Enter` to download and `?` for help.

Or use it in pipes and scripts:

```bash
# Search, pick some, download them
rustcomic search "saga" --limit 50 | fzf -m | rustcomic get

# Download some books of a page that has several
rustcomic get --pick 1,3-5 https://getcomics.org/other-comics/saga-vol-1-7-book-1-2-tpb-2012-2017/

# See what a sync would send, then send it
rustcomic sync --dry-run
rustcomic sync
```

[USAGE.md](USAGE.md) has all commands and keys, and [CONFIGURATION.md](CONFIGURATION.md) the settings.

## Terminal support

Covers are drawn with the best method the terminal supports:

- **Recommended, Kitty graphics protocol:** Kitty or Ghostty. Sharp covers, and a popup cuts cleanly around them.
- **Also supported, Sixel or iTerm2:** iTerm2, WezTerm, foot or Konsole. Sharp covers; background covers are cleared while a popup is open.
- **Fallback, Unicode half blocks:** any truecolor terminal, such as Alacritty, `st` or GNOME Terminal. Works out of the box, with lower-resolution covers.

More on covers in [results views](USAGE.md#results-views).

## Documentation

- [INSTALL.md](INSTALL.md): binaries, building from source, build tools per distro, optional tools
- [USAGE.md](USAGE.md): the terminal UI, commands for scripts, downloads, keys and mouse
- [CONFIGURATION.md](CONFIGURATION.md): options, themes, ComicVine, Komga, rsync, notifications
- [ARCHITECTURE.md](ARCHITECTURE.md): how the code is laid out, and its dependencies
- [CHANGELOG.md](CHANGELOG.md): what changed in each release

## AI disclosure

RustComic is designed, programmed, reviewed and tested by its developer, with AI tools assisting in part of the development. Changes are verified against the test suite (`cargo test`) and CI.

## License

GPL v2. See [LICENSE](LICENSE).

## Acknowledgments

- Original Python version by [UlucKaymak](https://github.com/UlucKaymak/getcomics-downloader)
- [getcomics.org](https://getcomics.org/) for the comic database
