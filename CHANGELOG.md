# Changelog

Notes for releases before 0.4.0 are on the [releases page](https://github.com/BorNaja/RustComic/releases).

## [Unreleased]

### Changes

- **Notifications:** when the queue or each download is done, after its sync (on by default)
- **Page Peek:** `p` on a completed download shows its pages in the terminal
- **Archive verification:** every downloaded `.cbz` is decoded page by page; a corrupt one fails and is not synced
- **Junk stripping:** `__MACOSX`, `Thumbs.db`, `.DS_Store`, `desktop.ini` and empty files are removed
- **Image optimization:** optional scaling and JPEG or WebP re-encoding (off by default)
- **No more overwrites:** a file whose name is taken is skipped if identical, else numbered ` (2)`
- **Komga:** uses the `POST ./list` endpoints of Komga 1.19+, with `GET` for older servers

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
