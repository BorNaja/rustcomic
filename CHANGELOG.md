# Changelog

Notes for releases before 0.4.0 are on the [releases page](https://github.com/BorNaja/RustComic/releases).

## [0.6.1] - 2026-12-27

### Changed

- The README is now a short front page. Its details moved to `USAGE.md`, `CONFIGURATION.md` and `ARCHITECTURE.md`, and the install steps to `INSTALL.md`
- The release archives hold these guides and the changelog too, not only the README
- `Cargo.toml` states that Rust 1.91 or newer is needed, so an older one says so instead of failing with a compile error

### Fixed

- A connection that breaks in the middle of a file no longer throws away what was downloaded: the next mirror goes on from there, if it supports that and its file has the same size
- Quitting while a download shows as `Processing...` keeps the downloaded file, so the next start only has to process it again
- A partial file that is already whole is no longer downloaded again when the server answers that nothing is left to send (HTTP 416)
- An empty answer from ComicVine is no longer kept for 14 days, so a new series is found soon after it is added there
- An rsync destination with an IPv6 address, such as `user@[fe80::1]:/comics`, is no longer taken for an rsync daemon, so SSH fails instead of asking for a password over the screen
- The empty Browse screen names the keys `1-5` for the feeds, not `1-6`

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.6.0...v0.6.1)

## [0.6.0] - 2026-12-27

### Added

- A page with several books, such as the volumes of a series, opens a checklist to choose from; nothing is ticked at first. When several comics are downloaded at once, such pages wait in Downloads as `Choose Books`
- `rustcomic get --all` and `--pick 1,3-5` for such pages. Without either, the books are listed on stderr and none is downloaded
- `rustcomic search`, `rustcomic get` and `rustcomic sync` for pipes, scripts and timers, such as `rustcomic search saga | fzf -m | rustcomic get`. They never touch the terminal; `rustcomic` alone still opens the UI
- **Theme** in Options (`theme` in `config.toml`): ten color presets, changed with `←` and `→` and shown at once. The default uses the terminal's own colors

### Changed

- Weekly releases, such as `2026.12.23 Weekly Pack` and `2020.03.25 DC Week+`, no longer show among the comics, in feeds and in searches. They are told by the date in their address, never by their title
- Popups no longer have a black background, so a see-through terminal shows through them too
- The default look follows the terminal more closely: text has its foreground color instead of white, and selected rows are reversed instead of tinted green

### Fixed

- A page with several books no longer downloads just one of them, nor another one when a link is dead: mirrors are tried within a book only
- One downloaded book no longer marks a page with several as `[Local]`
- Archives are closed before they are replaced, which network mounts such as SMB and FUSE may otherwise refuse, and a copy is confirmed to be on disk before its original is deleted
- The history is unlocked as soon as `rustcomic` is done with it, so the next start no longer finds it in use by chance, which left downloads unrecorded
- The ComicVine cache no longer grows without end: at startup, the oldest answers past 20 MiB are deleted
- Changing a filter while a page loads no longer mislabels its results, or fetches the next pages by another filter
- A sync to an rsync daemon that wants a password fails at once, instead of asking for it over the screen
- A `.zip` of pages with a GIF, BMP, AVIF, JPEG XL or TIFF among them becomes a `.cbz`, not a folder of loose images
- PDFs and `.zip` packs no longer fail as a corrupt archive when the server gives their name as `filename*=`, with a `;` in it, or not at all
- A blank staging directory shows as `(default)` in Options, not as `(system temp)`, which it no longer is

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.5.2...v0.6.0)

## [0.5.2] - 2026-12-26

### Changed

- With **Verify archives** on, `.cbr` and `.cb7` files are checked for being whole, and the next mirror is tried if one is cut off or is no comic archive. With it off, files are still renamed to match their contents, but not checked

### Fixed

- A RAR or 7z uploaded as `.cbz` is saved as `.cbr` or `.cb7` instead of failing on every mirror, also inside a `.zip` pack
- A zip uploaded as `.cbr` becomes a `.cbz`, and is verified and stripped like one
- Page Peek says that it reads only `.cbz` files when a download has none

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.5.1...v0.5.2)

## [0.5.1] - 2026-12-26

### Fixed

- Site announcements, blog posts, sponsored articles and static pages no longer show among the comics, in feeds and in searches. They are told by their category, address and `Year`/`Size` line, never by their title
- A results page that holds nothing but such posts no longer counts as the end of the feed

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.5.0...v0.5.1)

## [0.5.0] - 2026-12-26

### Added

- **ComicVine volume picker:** press `m` in the Info pane to choose among up to five volumes; the choice is kept in `comicvine_overrides.json`
- **Already owned badges:** `[Komga]` for books in your Komga library, `[Local]` for finished downloads. Uses the `POST .../list` endpoints of Komga 1.19+, with `GET` for older servers
- **Archive verification:** every downloaded `.cbz` is checked page by page before it is tagged or synced
- **Junk stripping:** `__MACOSX`, `Thumbs.db`, `.DS_Store`, `desktop.ini`, `._*` and empty non-image files are removed from `.cbz` files
- **Image optimization:** scale down and re-encode pages as JPEG or WebP (off by default)
- **Page Peek:** `p` on a completed download shows its pages in the terminal
- **Notifications:** when the queue, or each download, is done, after its sync; through `notify-send`, `osascript` or the terminal

### Changed

- A corrupt `.cbz` now fails like a broken mirror, and is never synced
- The status `Extracting...` is now `Processing...`, and also covers verification and optimization
- Building from source needs Rust 1.91 or newer

### Fixed

- A file with a taken name no longer overwrites it: it is skipped if identical, else numbered ` (2)`
- A `.zip` of pages holding `Thumbs.db` or `desktop.ini` becomes a `.cbz` instead of being unpacked
- A small image that claims a huge size is refused instead of filling the memory
- A download or sync that ends while quitting is recorded, and not done again on the next start
- A failed save of `history.json` is tried again with the next change
- `rsync` gives up on a server that is silent for 5 minutes, instead of holding up all other syncs
- Very long file names are shortened instead of failing the download
- Clearing the list (`d`) keeps a cancelled download until it has stopped, so that no partial file is left behind
- Two running apps no longer lose each other's ComicVine choices
- The documented minimum Rust version, 1.89, could not build 0.4.0

### Upgrading from 0.4.0

- **Verify archives** and **Strip junk files** are on. A damaged book, or a RAR named `.cbz`, now fails its download; turn verification off to keep such files.
- **Notifications** are on. Turn them off in Options if unwanted.
- Downloading a comic again no longer replaces the file: a different one is saved beside it.

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.4.0...v0.5.0)

## [0.4.0] - 2026-12-26

### Changes

- **Parallel downloads:** 1 to 5 at once (default 2), each with its own progress and cancel
- **Resume after restart:** the queue is saved, and unfinished downloads resume where the server supports it
- **rsync push:** send finished downloads to a server or directory, manually (`s`, `S`) or automatically
- **Series folders:** `Title (Year)/`, named from ComicVine (experimental, needs an API key), with optional `ComicInfo.xml`
- **Multi-select:** `[✓]` and `✓ SELECTED` markers in all views, and an `N selected` count

### Upgrading from 0.3.0-1

- The Weekly feed is removed. Feeds are now on keys `1`-`5`.
- Two comics download at once by default. Set **Parallel downloads** to 1 for the previous behavior.
- Quitting keeps partial downloads so they can resume. Press `c` to discard one.
- With ComicVine on, downloads go into series folders by default. Turn off **Organize into series folders** to keep the previous layout.

[Full diff](https://github.com/BorNaja/RustComic/compare/v0.3.0-1...v0.4.0)
