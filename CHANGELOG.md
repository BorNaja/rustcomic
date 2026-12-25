# Changelog

Notes for releases before 0.4.0 are on the [releases page](https://github.com/BorNaja/RustComic/releases).

## [0.4.0] - 2026-12-26

### Added

- Parallel downloads: 1 to 5 at once, set by **Parallel downloads** in Options (`max_concurrent_downloads`, default 2). Each download has its own cancel and its own staging and unpack folder.
- History and resume: downloads and syncs are kept in `history.json`, written atomically. Unfinished downloads start again on launch and resume their partial file with an HTTP `Range` request where possible.
- `rsync` push of finished downloads, on demand (`s`, `S`) or after each download, with one transfer at a time. SSH runs in `BatchMode` unless you set your own `-e`. Deleting the local files after a sync is optional.
- Series folders: with ComicVine on, downloads go to `<Title (Year)>/`, and the `D` prompt is pre-filled with it. **Group by series** remains the fallback.
- A count of selected comics in the results title.

### Changed

- **Breaking:** the Weekly feed is removed, as getcomics.org has no weekly pack tag. The feed keys are now `1`-`5`.
- Two comics download at once by default, instead of one.
- **Organize into series folders** is on by default. It takes effect only with ComicVine on.
- Quitting keeps the partial files of running downloads for the next start, instead of removing them.
- `d` in Downloads hides entries and keeps their record in `history.json`.
- Selected comics show a green `[✓]` and a tinted row in the list, or a double border and `✓ SELECTED` in the grid and scroll views, instead of a small circle.
- With **Local staging** off, each download works in its own `rustcomic-*` folder inside the output directory.

### Fixed

- No fixes to report for behaviour released in 0.3.0-1. Fixes made during development were to features that are new in this release.
