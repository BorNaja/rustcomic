# rustcomic

A terminal UI and command-line tool for [getcomics.org](https://getcomics.org/): search, browse and download comics. Written in Rust, after the original [Python version](https://github.com/UlucKaymak/getcomics-downloader); the Linux release binaries are statically linked.

**New in v0.6.0:** a checklist for pages with several books (`Choose Books`), `search`, `get` and `sync` commands for scripts, 10 color themes with transparent popups, and weekly packs left out of feeds and searches. See the [changelog](CHANGELOG.md).

## Features

### Download

- **Scriptable:** `search`, `get` and `sync` work without the UI, as in `rustcomic search saga | fzf -m | rustcomic get` ([commands](#commands-for-scripts))
- **Parallel downloads:** 1 to 5 at once (2 by default). Each has its own progress, cancel (`c`) and staging and unpack folder
- **Resume after restart:** unfinished downloads start again on launch and resume with HTTP `Range` where the server allows it ([history and resume](#history-and-resume))
- **Pages with several books:** tick the volumes or parts you want ([several books on one page](#several-books-on-one-page))
- **Mirror fallback:** the next mirror is tried when one fails; links that need a browser are saved to a text file

### Organize

- **Series folders:** `Void Rivals (2023)/`, named from ComicVine and filled into the `D` prompt ([series folders](#series-folders); experimental, needs a free API key)
- **Volume picker:** press `m` in the Info pane to correct a ComicVine match; the choice is remembered ([ComicVine](#comicvine-experimental))
- **`ComicInfo.xml`:** optionally embedded in downloaded `.cbz` files, also through ComicVine
- **Archives:** unpacks `.zip` packs, optionally repacks `.cbr` as `.cbz`, and cleans up file names
- **Verification:** strips junk files and decodes every page before a `.cbz` is tagged or synced ([archive verification](#archive-verification))
- **Page Peek:** look through the pages of a finished `.cbz` in the terminal with `p` ([Page Peek](#page-peek))
- **Notifications:** says when the queue, or each download, is done ([notifications](#notifications))
- **Image optimization:** optionally scales down and re-encodes pages as JPEG or WebP ([image optimization](#image-optimization); off by default)

### Sync

- **`rsync` push:** send finished downloads to a server or NAS, such as the library folder that Komga or Kavita reads, by key or automatically ([rsync](#rsync))
- **Transfers:** one at a time, no password prompts over SSH, and deleting the local copy is off by default

### Browse

- **Latest, Marvel, DC, Image and Indie** on keys `1`-`5`, plus search
- **Cover grid, list or endless scroll,** with covers cached on disk
- **Already owned:** `[Komga]` and `[Local]` badges on comics you have ([already owned](#already-owned))
- **Multi-select:** `[✓]` and `✓ SELECTED` badges and an `N selected` counter
- **Info pane** (`i`) with synopsis, size, contents and mirrors
- **Keyboard and mouse** control, with filters and settings saved as defaults
- **Themes:** 10 color presets, including `terminal`, which uses your terminal's own colors ([themes](#themes))

## Terminal support

Covers are drawn with the best method the terminal supports:

- **Recommended, Kitty graphics protocol:** Kitty or Ghostty. Sharp covers, and a popup cuts cleanly around them.
- **Also supported, Sixel or iTerm2:** iTerm2, WezTerm, foot or Konsole. Sharp covers; background covers are cleared while a popup is open.
- **Fallback, Unicode half blocks:** any truecolor terminal, such as Alacritty, `st` or GNOME Terminal. Works out of the box, with lower-resolution covers.

## Installation

### Prebuilt binaries

Each [release](https://github.com/BorNaja/RustComic/releases) has an archive for Linux (x86_64 and aarch64, statically linked) and macOS (Apple silicon and Intel), with checksums in `SHA256SUMS.txt`. Unpack the one for your system and run `./rustcomic`.

| System | Archive ends in |
|--------|-----------------|
| Linux x86_64 | `x86_64-unknown-linux-musl.tar.gz` |
| Linux aarch64 | `aarch64-unknown-linux-musl.tar.gz` |
| macOS, Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` |

The macOS binaries are not signed, so Gatekeeper blocks a downloaded one. To allow it:

```bash
xattr -d com.apple.quarantine ./rustcomic
```

### From source

Requires Rust 1.91 or newer. See [INSTALL.md](INSTALL.md) for distro-specific commands to install Rust and the build tools.

```bash
git clone https://github.com/BorNaja/RustComic
cd RustComic
./install.sh
```

`install.sh` builds the release binary, copies it to `~/.local/bin/rustcomic` and adds a menu entry. `uninstall.sh` removes both and keeps your comics, settings and cache. `update.sh` clones the newest code from GitHub and copies it over the folder; it lists what differs, asks first and saves the old folder as `RustComic-backup-<time>.tar.gz` beside it.

Or let Cargo fetch and build it, without a menu entry:

```bash
cargo install --git https://github.com/BorNaja/RustComic
```

This puts `rustcomic` in `~/.cargo/bin`. Run it again to update, and `cargo uninstall rustcomic` to remove it.

## Usage

### Interactive mode

```bash
rustcomic
```

Opens the terminal UI on the latest releases.

### Navigation

The header holds three tabs, **Browse**, **Downloads** and **Options**, and `[?] Help`. Click a tab or cycle with `Tab` / `Shift+Tab`. Switching keeps the results, page, cursor and selection. The bottom line shows the keys of the current tab; on narrow terminals the less important ones are left out.

`Esc` undoes one layer at a time: it closes the popup, else stops typing, else leaves a search for the last feed, else returns from Downloads or Options to Browse. On a feed in Browse it does nothing. `q` quits.

### Feeds and search

A strip above the results switches between **Latest**, **Marvel**, **DC**, **Image** and **Indie**: click a tab, press `1`-`5`, or cycle with `[` and `]`. Beside it (below it under 100 columns) is the search bar: press `/` or click it, type, and press `Enter`. The feeds stay usable while results show; `[×]`, `Esc` or any feed leaves the search. While typing, every key goes into the bar. The saved filters apply to feeds as they do to searches, and the results title names those that are set. Site news and weekly releases (`2026.12.23 Weekly Pack`, `2020.03.25 DC Week+`) are left out everywhere.

### Info pane

`i`, `[i] Info` or a middle click shows the comic under the cursor: cover, year, size, language, synopsis, contained issues and mirrors. `↑`/`↓` or the wheel scroll. `Enter` downloads it, `D` asks for a folder for this one download, `Esc` closes. In the results, `D` asks for a folder for the selected comics. A page is fetched once per session.

### ComicVine (experimental)

Off by default. Get an API key from [comicvine.gamespot.com/api](https://comicvine.gamespot.com/api/), then turn on **ComicVine metadata** in Options and enter the key there, or set it in the environment:

```bash
export COMICVINE_API_KEY=your-key
rustcomic
```

A key in the settings wins over the variable. It is saved in `config.toml` (readable by its owner only), shown as `••••abcd` in Options, and never part of an error message.

ComicVine is asked only when the Info pane is open, to name a series folder (at download time or in the `D` prompt, one lookup at a time, each given at most 5 seconds), or to tag a finished download. The pane shows the match, its confidence (High, Medium or Low) and the facts. Requests are at least 1.1 seconds apart and time out after 15 seconds. Answers are cached for 14 days in `$XDG_CACHE_HOME/rustcomic/comicvine/` (or `~/.cache/rustcomic/comicvine/`), at most 20 MiB of them, cut at startup. Without a match, or on an error or rate limit, the pane shows the GetComics facts and says why.

**Wrong match?** Press `m` in the Info pane to see up to five volumes, with start year, publisher and issue count; `auto` or `saved` marks the one in use. `Enter` saves your choice, `x` or `Backspace` returns to auto-matching. A choice is kept in `comicvine_overrides.json`, beside `history.json`, for the series name and the year in the title, and is used for the pane, series folders and `ComicInfo.xml`. An issue dated another year needs its own choice.

With **Embed ComicInfo.xml** also on, a single downloaded comic that ends up as `.cbz` gets a `ComicInfo.xml`, unless it has one already. A High or Medium match is needed, or one you chose with `m`. Packs of several files, `.cbr` and `.pdf` files are not tagged. A failed lookup never fails a download; the list says why there are no tags.

### Already owned

Results you already have carry a badge: `[Komga]` for a book in your [Komga](https://komga.org) library, else `[Local]` for a finished download in `history.json`, also one cleared from the list. The Info pane says which book or download matched. Badges only inform; you can always download again.

For Komga, create an API key in Komga under **Account settings → API Keys**, then in Options, section **Komga**, enter the server URL (such as `http://nas:25600`) and the key, and press `s` to save. The same as `config.toml` keys:

```toml
komga_url = "http://nas:25600"
komga_api_key = "your-key"
```

The listing uses the `POST .../list` endpoints of Komga 1.19 and newer, and the older `GET` ones where a server lacks them. The key is sent in the `X-API-Key` header, shown as `••••abcd`, and never part of an error message. Over plain `http` it is not encrypted. Redirects are not followed, so give the server's final address.

The library is listed in the background at startup, after each successful rsync, when the settings change, and on `R` in Browse. Komga has to scan new files before a listing shows them. If it cannot be reached or refuses the key, the results title says so and only `[Local]` badges show.

Matching is cautious, so a comic you own may go unmarked:

- Series names must be equal but for case, punctuation and a leading "The". Issue numbers must be equal, and annuals are their own series.
- A Komga issue matches if its release year is the post's year. Otherwise the newest series of that name that had started by then counts, so `Saga #60 (2022)` matches `Saga (2012)`. Start years come from `Title (Year)` folder names, or else the earliest release date.
- Collected editions never match single issues, nor do ranges such as `#1 – 5`.

### Cover cache

Covers are kept in `$XDG_CACHE_HOME/rustcomic/covers/`, or `~/.cache/rustcomic/covers/`, up to 100 MiB. The ones used longest ago are deleted first. Change the cap in `config.toml`:

```toml
max_cover_cache_mb = 250
```

### Starting with a search

`--query` opens Browse on the search; `Esc` or `[×]` goes on to Latest.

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

The filters read the year and issue number from the title, such as `Batman #16 (2026)`, and apply to each results page. A title without the number a filter needs is hidden. Changed filters apply the next time a feed or search is loaded.

These open the terminal UI. The [commands](#commands-for-scripts) below have options of their own.

### Commands for scripts

`search`, `get` and `sync` work without the terminal UI, in pipes, scripts and timers. Results go to stdout; progress and errors go to stderr. The exit code is 0 only if everything worked. `rustcomic <command> --help` lists the options.

```bash
# Search, pick some, download them
rustcomic search "saga" --limit 50 | fzf -m | rustcomic get

# Download one comic elsewhere, then sync it
rustcomic get --output ~/Inbox --sync https://getcomics.org/image/saga-60-2022/

# A page with several books: list them, then download some
rustcomic get https://getcomics.org/other-comics/saga-vol-1-7-book-1-2-tpb-2012-2017/
rustcomic get --pick 1,3-5 https://getcomics.org/other-comics/saga-vol-1-7-book-1-2-tpb-2012-2017/

# Download a list of URLs, and print only errors
rustcomic get --quiet < urls.txt

# See what a sync would send, then send it
rustcomic sync --dry-run
rustcomic sync
```

**`rustcomic search <query>`** prints a line per comic: title, year, size and URL, separated by tabs. A year or size that the site does not give is empty. The saved filters do not apply. Finding nothing is no error.

| Option | Description |
|--------|-------------|
| `--page <N>` | The results page to start from (default: 1) |
| `--limit <N>` | Print at most this many results, from as many pages as that takes. Without it, the results of one page |
| `--json` | Print a JSON array of objects with `title`, `year`, `size`, `url` and `thumbnail_url`; what is not known is `null` |
| `--urls-only`, `-u` | Print only the URLs, one per line |

**`rustcomic get [urls...]`** downloads comics as the terminal UI does, with the saved settings, but one after the other, and prints the path of each saved file. With `-`, or without URLs in a pipe, it reads stdin: a URL or a line of `rustcomic search` per line. A failed download does not stop the others. One that only saved browser links counts as failed. `Ctrl+C` stops it and removes the partial file.

Of a page with [several books](#several-books-on-one-page), nothing is downloaded without `--all` or `--pick`: they are listed by number on stderr, and the page counts as failed.

| Option | Description |
|--------|-------------|
| `--output <DIR>`, `-o` | Download directory for this run |
| `--all` | Download every book of a page that has several |
| `--pick <SPEC>` | Download these, by numbers and ranges such as `1,3-5`. Only with a single URL, and not with `--all` |
| `--sync` | Then sync what was downloaded, as `rustcomic sync` does. **Sync after download** has no effect here |
| `--quiet`, `-q` | Print only errors to stderr |

**`rustcomic sync`** sends every finished download that is not synced yet with [rsync](#rsync), as `S` in Downloads does, and prints the path of each file sent. Then it lists the [Komga](#already-owned) library, which checks the server and the key; it does not make Komga scan for new files. What is not set up is left out; if nothing is, that is an error. A download whose files are gone fails each time, until it is cleared in Downloads with `d`.

| Option | Description |
|--------|-------------|
| `--rsync-only`, `--komga-only` | Do only this one |
| `--dry-run` | Let `rsync` say whether it could send the files, without sending or deleting any |

Only one `rustcomic` at a time can use the download history, so `get` and `sync` refuse to run while the terminal UI is open. `sync --komga-only` does not need it.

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
| Organize into series folders | on | Needs ComicVine. Save to `<output>/<Title (Year)>/`, the volume's name and start year, over Group by series. Without a match, the folder is as without this |
| Local staging | on | Download, unpack and convert in the staging directory, then move to the output directory. Off works in the output directory, each download in a `rustcomic-*` folder of its own |
| Staging directory | empty | Blank uses `$XDG_CACHE_HOME/rustcomic/staging`, or `~/.cache/rustcomic/staging` |
| Parallel downloads | 2 | How many comics download at once (1 to 5, `+`/`-`), `max_concurrent_downloads` in `config.toml`. The rest wait as `Pending`. Raising it starts them at once; lowering it leaves running downloads alone |
| Verify archives | on | Decode every page of each downloaded `.cbz`; see [Archive verification](#archive-verification) |
| Strip junk files | on | Remove OS and archiver junk from downloaded `.cbz` files |
| Optimize images | off | Scale down and re-encode pages; see [Image optimization](#image-optimization) |
| Page format | JPEG | JPEG or WebP, `optimize_format = "jpeg"` or `"webp"` |
| Max page dimension | 2048 | Longest side of an optimized page (512 to 8192, `+`/`-`) |
| Page quality | 85 | Encoding quality of an optimized page (50 to 98, `+`/`-`) |
| ComicVine metadata | off | Experimental, see above |
| ComicVine API key | empty | Blank uses `COMICVINE_API_KEY` |
| Embed ComicInfo.xml | off | Tag downloaded `.cbz` files; needs ComicVine on |
| Komga: Server URL, Komga API key | empty | Mark comics that are in this library; see [Already owned](#already-owned) |
| Results view | Auto | The view that results open in: Auto, List, Grid or Scroll. Auto is the grid from 80 columns, else the list |
| Grid results | 12 | Results per grid page, and per batch added by Scroll (6 to 96, `+`/`-`) |
| List results | 24 | Results per list page (6 to 96, `+`/`-`) |
| Max grid columns | 8 | The most columns the grid gets (1 to 16, `+`/`-`) |
| Theme | terminal | Colors, see [Themes](#themes); `theme` in `config.toml` |
| Rsync: Destination | empty | `host:path` or a directory that downloads are pushed to; empty is off. See [Rsync](#rsync) |
| Sync after download | off | Sync each download as it completes |
| Delete local after sync | off | Pass `--remove-source-files`, and remove emptied folders |
| Extra arguments | empty | More `rsync` arguments, quoted as for a shell |
| Notifications | on | Say when downloads are done; see [Notifications](#notifications) |
| Notify | When the queue is done | `notify_mode = "queue_complete"` or `"per_download"` |
| Notify via terminal | off | Use the bell and OSC 9 instead of the desktop, `notify_terminal` in `config.toml` |

| Key or mouse | Action |
|--------------|--------|
| `↑`/`k`, `↓`/`j`, wheel | Move between options |
| `Space`, `Enter`, click | Flip a checkbox |
| `Enter`, click | Edit a directory |
| `←`, `→`, `Home`, `End`, `Backspace`, click | Move and delete while editing |
| Readline shortcuts | See [Keyboard navigation](#keyboard-navigation) |
| `Enter` / `Esc` | Apply or cancel the edit. A click elsewhere applies it, if it is valid |
| `←`, `→` on Theme | Previous / next theme, shown at once |
| `s` | Save the current settings as defaults |
| `r` | Restore the built-in defaults; the file changes only on the next save |
| `Esc` | Back to Browse |

`~` and `~/...` are expanded in directories. `(unsaved)` shows while the settings differ from the saved ones. A change applies to downloads queued after it; queued and running downloads keep their settings. **Parallel downloads** and the rsync settings apply right away.

The default staging directory is on disk, as many Linux systems hold `/tmp` in memory. Only if no cache or home directory can be found is `rustcomic-staging` in the system temp directory used. Interrupted downloads keep their partial files in `rustcomic-*` folders in the staging directory (in the output directory with Local staging off) until they resume. A killed run can leave others behind, and the cache is not cleared on reboot: delete them by hand once nothing is waiting to resume. A download that could not be moved is kept there too; the error names it.

### Saved defaults

Settings are saved to `$XDG_CONFIG_HOME/rustcomic/config.toml`, or `~/.config/rustcomic/config.toml`. Precedence, highest first:

1. Flags given on the command line
2. The config file
3. Built-in defaults

A broken file is reported and ignored. Saving over it keeps a copy as `config.toml.bak`.

### Themes

`theme = "nord"` in `config.toml`, or **Theme** in Options:

| Theme | Colors |
|-------|--------|
| `terminal` | The 16 colors of your terminal (default) |
| `catppuccin`, `gruvbox`, `tokyo-night`, `nord`, `rose-pine`, `dracula` | The dark variants of those palettes |
| `silver-age` | Crimson, gold and cream |
| `halftone` | Grays and one red |
| `newsprint` | Dark ink, for light terminals |

None paints a background, so transparent terminals stay transparent. All but `terminal` need a terminal with 24-bit color. An unknown name counts as `terminal`.

### Series folders

With **Organize into series folders** (on by default) and ComicVine on, a download goes to `<output>/<Title (Year)>/`, such as `Void Rivals (2023)/`, and a `.zip` pack is unpacked right into it. It replaces **Group by series**, never nests with it. Without a High or Medium match (or a volume chosen with `m`), or after 5 seconds, **Group by series** or the file name decides as usual.

`D` fills the series folder into the prompt when all chosen comics share one and you have not typed yet. The files then go directly into the folder shown, even if you edit it. A folder you type yourself gets no series folder.

### Rsync

Finished downloads can be pushed to another machine, or to another or mounted directory, with the system `rsync`, which has to be installed. Set **Destination** in Options (`rsync_destination` in `config.toml`), such as `server:/mnt/comics` or `user@host:/comics/`. Then press `s` on a completed download in Downloads, `S` for all that are not yet synced, or turn on **Sync after download**.

```toml
rsync_destination = "server:/mnt/comics"
rsync_auto_sync = true
rsync_delete_local = false
rsync_extra_args = '--bwlimit=2000'
```

- The path under the download directory is kept, so `Void Rivals (2023)/issue.cbz` arrives under that folder. The command is `rsync -aR`, run in the download directory. A download saved outside it with `D` is sent by its path under the folder you typed.
- One `rsync` runs at a time. Quitting stops it. On the next start an unfinished sync is queued again with **Sync after download**, and else shows as `Sync failed: Interrupted`, to retry with `s`.
- SSH has to log in without asking: use a key, with the host in `~/.ssh/config` and already in `known_hosts` (connect once by hand). Unless your arguments set `-e` or `--rsh`, `-e "ssh -o BatchMode=yes -o ConnectTimeout=10"` is added, so a sync fails instead of waiting for a password. For a remote destination, `--timeout=300` is added too, so that a server gone silent does not hold up the other syncs; your own `--timeout` wins. With your own `-e`, add `-o BatchMode=yes` to it.
- An rsync daemon (`rsync://user@host/module` or `host::module`) that wants a password gets it from `RSYNC_PASSWORD` in the environment, or a `--password-file` in the extra arguments. Without either the sync fails, and never asks.
- With **Delete local after sync**, `rsync` removes each file it has sent, or finds already there with the same size and time.

### Notifications

With **Notifications** on (the default), `rustcomic` says when downloads are done:

- **When the queue is done:** one summary, such as `3 downloads finished & synced`, `2 finished, 1 failed` or `3 finished (1 sync failed)`, once nothing is downloading or waiting.
- **After each download:** one for every finished or failed download.

With **Sync after download** and a destination set, both wait for the `rsync`, so that they say how it went. A download that only saved browser links counts as failed. Cancelled downloads are not counted, and cancelling everything says nothing.

On Linux this runs `notify-send` (from `libnotify`), on macOS `osascript`. If that is missing or fails, or with **Notify via terminal** on, the terminal gets a bell and an OSC 9 notification; which of the two it shows depends on the terminal. `tmux` passes on only the bell. Notifications are sent only while `rustcomic` is running.

### Page Peek

Press `p` on a completed download in Downloads to look through its pages before syncing it. The header shows the `.cbz` file, the page number and file name, its pixel size, format and size. A pack with several `.cbz` files opens on the first.

| Key | Action |
|-----|--------|
| `h`/`←`, `l`/`→`, wheel | Previous / next page |
| `g`/`Home`, `G`/`End` | First / last page |
| `[`, `]` | Previous / next `.cbz` file |
| `p`, `q`, `Esc` | Close |

Images need a terminal with the Kitty, Sixel or iTerm2 protocol ([terminal support](#terminal-support)); others show what each page is, and whether it decodes. Pages are decoded in the background, and only the few around the one shown are kept, scaled to the screen.

Only `.cbz` files still where the download put them can be opened: not a `.cbr` that was not converted, and nothing removed by **Delete local after sync**.

### Archive verification

Every `.cbz` a download produces, also each one of a pack, is checked before `ComicInfo.xml` is added and before anything is synced:

1. **Strip junk files** removes `__MACOSX/`, `Thumbs.db`, `.DS_Store`, `desktop.ini`, `._*` files and empty files that are not images. Pages and `ComicInfo.xml` are never removed.
2. **Verify archives** requires that the file opens as a zip, holds at least one image, and that every JPEG, PNG, WebP, GIF and BMP page passes its checksum and decodes to the end. AVIF, JPEG XL and TIFF pages count as images and are checksummed, but not decoded, nor is an AVIF under another extension. A page that would take more than 512 MiB decoded fails.

A download that fails is removed and the next mirror is tried. If none works, it shows as `Failed` with the file and page at fault (with browser links to try, as `Saved Links`), and nothing of it is synced. One bad book fails its whole pack. A RAR or 7z under a `.cbz` name does not fail if it is whole: it is saved as `.cbr` or `.cb7`. A PDF is saved as `.pdf`.

With **Verify archives** on, `.cbr` and `.cb7` files are checked for being whole, but their pages are not decoded. `.pdf` files, and `.zip` files that are kept as they are, get no check.

### Image optimization

Off by default, as it is lossy. With **Optimize images** on, JPEG, PNG and WebP pages of downloaded `.cbz` files are re-encoded in the chosen format:

- A page with a side longer than **Max page dimension** is scaled down, keeping its proportions. Pages are never scaled up.
- A page that is not scaled keeps its original bytes unless the new ones are smaller.
- JPEG is the default, for older tablets and e-readers. It has no transparency, so transparent areas turn white.
- Page order, `ComicInfo.xml` and other files stay as they are. A page's extension follows its new format.
- The file is replaced as a whole. If a page cannot be read, the archive stays as downloaded.

Large books take a while, WebP more than JPEG; the download shows as `Processing...`.

### Several books on one page

Some pages hold more than one book: the parts of a long run, a set of volumes, the same story as issues and as trade paperbacks, or a missing issue beside the full pack. The Info pane lists them under **Downloads**.

Downloading such a page opens a checklist with the title and size of each, under the page's own headings. Nothing is ticked at first. `Space` or a click ticks a book, `a` all or none. `Enter` downloads those ticked, or the highlighted one if none is. Each becomes a download of its own, with its own title.

`Esc` closes the checklist and downloads nothing. The page stays in Downloads as `Choose Books`: `Enter` there opens the checklist again, `c` drops it. When several comics are downloaded at once, or you have gone to another screen, no checklist pops up; such pages wait in Downloads in the same way, also after a restart.

`browser only` marks a book without a direct mirror, of which only links can be saved. A volume that the page merely links to, on another page, is not in the checklist.

### Mirrors and fallback

A book usually has several download buttons. The app collects all of them and tries the direct ones one at a time, never those of another book on the page:

1. `Main Server` / `Download Now`
2. Other direct mirrors: `Mirror`, GetComics links and Pixeldrain

The next mirror is tried after an HTTP error, a web page instead of a comic (such as a Cloudflare check), an empty or cut-off file, or a network timeout (15 seconds to connect, 60 seconds without data). The partial file of a failed attempt is removed. Cancelling stops at once, and no further mirror is tried.

Pixeldrain file links (`pixeldrain.com/u/<id>`) are downloaded through Pixeldrain's API, also when a GetComics link redirects there.

Mediafire, Mega, Terabox, Pixeldrain albums (`/l/<id>`) and other hosts need a browser. If no direct mirror works, their links are saved to `<Title>_links.txt` in the download folder, together with why each direct mirror failed, and the download shows as `Saved Links`. A Pixeldrain file that could not be downloaded is listed there too. Without any such link, the download shows as `Failed`.

Press `v` on a download to see every mirror, its URL and what happened to it.

### History and resume

The Downloads list is kept between sessions in `history.json`, replaced as a whole on each save so that it is never left half written. It is in `~/.local/share/rustcomic/` on Linux (`$XDG_DATA_HOME` if set) and the platform's data directory elsewhere. A download that was running or waiting when the app quit starts again, and goes on from its partial file if the server supports HTTP `Range` and the file is still the same size. Otherwise it starts over. `c` removes the partial file.

`d` hides finished, failed and cancelled downloads from the list. Their records stay in the file. A broken `history.json` is renamed to `history.corrupt-<time>.json`, and the app starts with an empty list. A second `rustcomic` running at the same time records nothing.

### Where downloads go

| Download | Result in the download folder |
|----------|-------------------------------|
| `Saga 1.cbz` (also `.cbr`, `.pdf`, `.rar`) | `Saga 1/Saga 1.cbz` |
| `Saga Pack.zip` holding comics | `Saga Pack/<files from the zip>` |
| `Saga 2.zip` holding only page images | `Saga 2/Saga 2.cbz` (renamed, not unpacked) |
| Links for a browser | `<Title>_links.txt`, in the series folder if there is one, else in no subfolder |

The table shows the default settings. With Group by series, the folder is the series name.

Only `.zip` files are unpacked, never `.cbz`. A single folder around everything in the zip is left out, as are `__MACOSX`, `.DS_Store`, `._*` files and symlinks. Comic metadata (`.xml`, `.nfo`, `.txt`, `.sfv`) beside page images does not stop a zip from counting as a comic book. Comics already in the folder are never overwritten: a new file with a taken name is dropped if it is byte-identical, else saved as `name (2).cbz`, `name (3).cbz` and so on. The `.zip` is removed after unpacking, and the list shows the folder and the number of files.

- A corrupt or empty zip, or one with a path leading outside its folder, is removed, and the next mirror is tried.
- A zip that unpacks to more than 8 GiB, is encrypted or uses a compression other than deflate is kept as downloaded, and the download shows as `Failed`.
- Cancelling while unpacking removes the zip and everything unpacked from it.
- A `.cbr` that cannot be converted is kept as it is, and the list says why. One that is really a zip needs no tool.

### Results views

Results open in the view set by **Results view** in Options. The default, Auto, is a grid of covers when the terminal is at least 80 columns wide, and a list otherwise. Press `v`, or click `[v] List | Grid | Scroll`, to switch at any time; your choice then stays until you quit or change the setting. The list is the compact view and never loads covers.

The grid has as many columns as cards of about 29 cells fit, at most **Max grid columns**. Cards are as tall as their width needs for the cover, but no taller than the results area. As many rows as the height holds are drawn, the last one cut off. All of it follows the terminal when it is resized. The result counts above set how many comics a page holds, not its shape, so a small count on a large terminal leaves room empty.

Scroll is the grid with all results in it: moving down near the end adds the next batch below, until there are no more. It starts at the first result. Next and previous page are not used there.

A page holds **Grid results** or **List results** comics, whatever size getcomics.org's own pages are: several are fetched when needed, and kept until the feed is loaded again. Changing view shows the page with the comic under the cursor; selected comics outside that page are dropped. One request stops after 12 pages of getcomics.org, so strict filters can leave a page short; `n` searches on. In the grid, the next row shows cut off where there is room; Sixel and iTerm2 draw no cover in a cut row.

Covers are drawn with the best method the terminal supports, detected at startup:

| Method | Terminals (examples) |
|--------|----------------------|
| Kitty graphics | Kitty, Ghostty |
| iTerm2 images | iTerm2, WezTerm |
| Sixel | foot, xterm with Sixel enabled |
| Unicode half blocks | All others, such as Alacritty |

- Covers are fetched only for the cards on screen, at most 4 at a time. A cover that is larger than 5 MB, takes over 10 seconds or cannot be read shows `[No Cover]`.
- A popup hides only the parts of the covers under it with Kitty graphics and half blocks. With Sixel and iTerm2 images, all covers behind it are cleared until it closes.
- JPEG, PNG and WebP covers are supported.
- The font size is read once at startup. After zooming the terminal, restart to get sharp, well-fitting covers.
- To select text while the app has the mouse, hold `Shift` in most terminals (`Option` in iTerm2).

### Mouse

| Action | Effect |
|--------|--------|
| Click a tab, `[?] Help` or `[key]` button | Do what it says |
| Click a feed, the search bar or `[×]` | Show the feed, type a search, leave it |
| Click a result or download | Move the cursor to it |
| Click an option | Flip its checkbox or edit its directory |
| Double-click a result, or click its `[ ]`, `[✓]` or `✓ SELECTED` | Toggle selection |
| Click in the search box | Place the text cursor |
| Scroll wheel over results, downloads or options | Move the cursor and scroll; one row of covers per step in the grid |
| Middle click a result | Open its Info pane |
| Click outside a popup | Close it |
| Click while an error is shown | Dismiss it |

### Keyboard navigation

While typing a search or a setting, only `Enter`, `Esc`, `Ctrl+C` and the editing keys act. While a popup is open, only its own keys do.

The editing keys work alike in the search bar, the download-folder prompt and text settings. A word ends at a space or `/`.

| Key while typing | Action |
|------------------|--------|
| `←` `→` | Move by a character |
| `Home`/`Ctrl+A`, `End`/`Ctrl+E` | Start, end of line |
| `Ctrl+←`/`Alt+B`, `Ctrl+→`/`Alt+F` | Previous, next word |
| `Backspace`, `Delete` | Delete a character back, forward |
| `Ctrl+W`, `Ctrl+Backspace`, `Alt+Backspace`, `Ctrl+H` | Delete the previous word |
| `Alt+D`, `Ctrl+Delete` | Delete the next word |
| `Ctrl+U`, `Ctrl+K` | Delete to start, end of line |

| Where | Key | Action |
|-------|-----|--------|
| Everywhere | `Tab` / `Shift+Tab` | Next / previous tab |
| | `?` | Help |
| | `Esc` | Close popup, stop typing, leave search, back to Browse |
| | `q` | Quit |
| | `Ctrl+C` | Quit, stopping the running downloads |
| Browse | `↑`/`k` `↓`/`j` `←`/`h` `→`/`l` | Move the cursor |
| | `/` | Type a search |
| | `1`-`5` | Latest, Marvel, DC, Image, Indie |
| | `[` / `]` | Previous / next feed |
| | `n` / `p` | Next / previous page (list, grid) |
| | `v` | List, grid or scroll view |
| | `Space` / `a` | Select one / all or none. Selected comics show a `[✓]` (list) or a double border and `✓ SELECTED` (grid), and the results title counts them |
| | `Enter` / `D` | Download / download to a folder |
| | `i` | Info pane |
| | `R` | Reload the Komga library |
| Info pane | `↑`/`k` `↓`/`j` | Scroll |
| | `Enter` / `D` | Download / download to a folder |
| | `m` | Match the ComicVine volume |
| | `i` / `Esc` | Close |
| Volume matches | `↑`/`k` `↓`/`j`, `Enter` | Move, save the choice |
| | `x`/`Backspace`, `Esc` | Back to auto-matching, close |
| Downloads | `↑`/`k` `↓`/`j` | Move |
| | `Enter` | Choose books, on a page with [several](#several-books-on-one-page) |
| | `c` | Cancel download or unpacking |
| | `d` | Clear finished downloads |
| | `v` | Mirrors and URLs (`v` or `Esc` closes) |
| | `p` | [Page Peek](#page-peek) |
| | `s` / `S` | Sync with rsync (or retry) / sync all not yet synced |
| Choose books | `↑`/`k` `↓`/`j` | Move |
| | `Space`, `a` | Tick a book, all or none |
| | `Enter`, `Esc` | Download the ticked or the highlighted one, cancel |
| Options | `↑`/`k` `↓`/`j` | Move |
| | `Space` / `Enter` | Toggle or edit |
| | `d`, `+`/`-` | Change a search filter |
| | `←` `→` | Change the theme |
| | `s` / `r` | Save / reset the settings |

## Architecture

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

`archive.rs` moves finished downloads into their folders, unpacks zips and repacks `.cbr` files, on a blocking thread. `container.rs` tells what an archive is by its first bytes, and whether a RAR or 7z is whole. `cbz.rs` reads and verifies a `.cbz`, `peek.rs` is Page Peek, `notify.rs` sends notifications, and `postprocess.rs` strips junk and optimizes pages. `config.rs` holds the settings and reads and writes the files that are kept, and `naming.rs` makes file and folder names. `theme.rs` holds the colors of the themes. `filter.rs` holds the year and issue filters, and `grid.rs` the cursor movement of the cover grid. `history.rs` keeps downloads and syncs between sessions. `input.rs` holds the editing keys of text inputs. `covers.rs` fetches, decodes and scales covers, `kitty.rs` lets a popup cut into one with Kitty graphics, and `diskcache.rs` keeps files in the cache directory. `rsync.rs` pushes finished downloads with `rsync`. `info.rs` is the Info pane, `books.rs` the checklist of a page with several books, `comicvine.rs` the API client and matching, `overrides.rs` keeps the volumes you chose, `komga.rs` lists a Komga library, `ownership.rs` matches posts against it and the history, and `comicinfo.rs` writes `ComicInfo.xml`. Searches, downloads and covers run in background tasks and report over channels that the main loop reads.

While drawing, `ui.rs` records the screen area of everything clickable. `app.rs` looks up mouse events there.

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

## AI disclosure

RustComic is designed, programmed, reviewed and tested by its developer, with AI tools assisting in part of the development. Changes are verified against the test suite (`cargo test`) and CI.

## License

GPL v2. See [LICENSE](LICENSE).

## Acknowledgments

- Original Python version by [UlucKaymak](https://github.com/UlucKaymak/getcomics-downloader)
- [getcomics.org](https://getcomics.org/) for the comic database
