# Using rustcomic

The terminal UI, the commands for scripts, and every key. For the settings, see [CONFIGURATION.md](CONFIGURATION.md).

## Interactive mode

```bash
rustcomic
```

Opens the terminal UI on the latest releases.

## Navigation

The header holds three tabs, **Browse**, **Downloads** and **Options**, and `[?] Help`. Click a tab or cycle with `Tab` / `Shift+Tab`. Switching keeps the results, page, cursor and selection. The bottom line shows the keys of the current tab; on narrow terminals the less important ones are left out.

`Esc` undoes one layer at a time: it closes the popup, else stops typing, else leaves a search for the last feed, else returns from Downloads or Options to Browse. On a feed in Browse it does nothing. `q` quits.

## Feeds and search

A strip above the results switches between **Latest**, **Marvel**, **DC**, **Image** and **Indie**: click a tab, press `1`-`5`, or cycle with `[` and `]`. Beside it (below it under 100 columns) is the search bar: press `/` or click it, type, and press `Enter`. The feeds stay usable while results show; `[×]`, `Esc` or any feed leaves the search. While typing, every key goes into the bar. The saved filters apply to feeds as they do to searches, and the results title names those that are set. Site news and weekly releases (`2026.12.23 Weekly Pack`, `2020.03.25 DC Week+`) are left out everywhere.

## Info pane

`i`, `[i] Info` or a middle click shows the comic under the cursor: cover, year, size, language, synopsis, contained issues and mirrors. `↑`/`↓` or the wheel scroll. `Enter` downloads it, `D` asks for a folder for this one download, `Esc` closes. In the results, `D` asks for a folder for the selected comics. A page is fetched once per session.

## Starting with a search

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

## CLI options

| Option | Short | Description |
|--------|-------|-------------|
| `--query` | `-q` | Search for this on startup |
| `--date` | `-d` | Only show comics from this year (YYYY) or later |
| `--output` | `-o` | Download directory (default: the saved one, or `~/Downloads/Comics`) |
| `--min` | | Only show issues with this number or higher |
| `--max` | | Only show issues with this number or lower |

The filters read the year and issue number from the title, such as `Batman #16 (2026)`, and apply to each results page. A title without the number a filter needs is hidden. Changed filters apply the next time a feed or search is loaded.

These open the terminal UI. The [commands](#commands-for-scripts) below have options of their own.

## Commands for scripts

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

**`rustcomic sync`** sends every finished download that is not synced yet with [rsync](CONFIGURATION.md#rsync), as `S` in Downloads does, and prints the path of each file sent. Then it lists the [Komga](CONFIGURATION.md#already-owned) library, which checks the server and the key; it does not make Komga scan for new files. What is not set up is left out; if nothing is, that is an error. A download whose files are gone fails each time, until it is cleared in Downloads with `d`.

| Option | Description |
|--------|-------------|
| `--rsync-only`, `--komga-only` | Do only this one |
| `--dry-run` | Let `rsync` say whether it could send the files, without sending or deleting any |

Only one `rustcomic` at a time can use the download history, so `get` and `sync` refuse to run while the terminal UI is open. `sync --komga-only` does not need it.

## Several books on one page

Some pages hold more than one book: the parts of a long run, a set of volumes, the same story as issues and as trade paperbacks, or a missing issue beside the full pack. The Info pane lists them under **Downloads**.

Downloading such a page opens a checklist with the title and size of each, under the page's own headings. Nothing is ticked at first. `Space` or a click ticks a book, `a` all or none. `Enter` downloads those ticked, or the highlighted one if none is. Each becomes a download of its own, with its own title.

`Esc` closes the checklist and downloads nothing. The page stays in Downloads as `Choose Books`: `Enter` there opens the checklist again, `c` drops it. When several comics are downloaded at once, or you have gone to another screen, no checklist pops up; such pages wait in Downloads in the same way, also after a restart.

`browser only` marks a book without a direct mirror, of which only links can be saved. A volume that the page merely links to, on another page, is not in the checklist.

## Mirrors and fallback

A book usually has several download buttons. The app collects all of them and tries the direct ones one at a time, never those of another book on the page:

1. `Main Server` / `Download Now`
2. Other direct mirrors: `Mirror`, GetComics links and Pixeldrain

The next mirror is tried after an HTTP error, a web page instead of a comic (such as a Cloudflare check), an empty or cut-off file, or a network timeout (15 seconds to connect, 60 seconds without data). If the connection breaks in the middle of a file, the next mirror goes on from the partial file, if it supports HTTP `Range` and its file has the same size; otherwise it starts over. A partial file is removed once a web page or an empty answer has replaced it, after a failed check, when no mirror is left, and when you cancel. Cancelling stops at once, and no further mirror is tried.

Pixeldrain file links (`pixeldrain.com/u/<id>`) are downloaded through Pixeldrain's API, also when a GetComics link redirects there.

Mediafire, Mega, Terabox, Pixeldrain albums (`/l/<id>`) and other hosts need a browser. If no direct mirror works, their links are saved to `<Title>_links.txt` in the download folder, together with why each direct mirror failed, and the download shows as `Saved Links`. A Pixeldrain file that could not be downloaded is listed there too. Without any such link, the download shows as `Failed`.

Press `v` on a download to see every mirror, its URL and what happened to it.

## Page Peek

Press `p` on a completed download in Downloads to look through its pages before syncing it. The header shows the `.cbz` file, the page number and file name, its pixel size, format and size. A pack with several `.cbz` files opens on the first.

| Key | Action |
|-----|--------|
| `h`/`←`, `l`/`→`, wheel | Previous / next page |
| `g`/`Home`, `G`/`End` | First / last page |
| `[`, `]` | Previous / next `.cbz` file |
| `p`, `q`, `Esc` | Close |

Images need a terminal with the Kitty, Sixel or iTerm2 protocol ([terminal support](README.md#terminal-support)); others show what each page is, and whether it decodes. Pages are decoded in the background, and only the few around the one shown are kept, scaled to the screen.

Only `.cbz` files still where the download put them can be opened: not a `.cbr` that was not converted, and nothing removed by **Delete local after sync**.

## History and resume

The Downloads list is kept between sessions in `history.json`, replaced as a whole on each save so that it is never left half written. It is in `~/.local/share/rustcomic/` on Linux (`$XDG_DATA_HOME` if set) and the platform's data directory elsewhere. A download that was running or waiting when the app quit starts again, and goes on from its partial file if the server supports HTTP `Range` and the file is still the same size. Otherwise it starts over. Quitting while a download shows as `Processing...` keeps the downloaded file too, and only the processing is done again. `c` removes the partial file.

`d` hides finished, failed and cancelled downloads from the list. Their records stay in the file. A broken `history.json` is renamed to `history.corrupt-<time>.json`, and the app starts with an empty list. A second `rustcomic` running at the same time records nothing.

## Where downloads go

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

## Results views

Results open in the view set by **Results view** in Options. The default, Auto, is a grid of covers when the terminal is at least 80 columns wide, and a list otherwise. Press `v`, or click `[v] List | Grid | Scroll`, to switch at any time; your choice then stays until you quit or change the setting. The list is the compact view and never loads covers.

The grid has as many columns as cards of about 29 cells fit, at most **Max grid columns**. Cards are as tall as their width needs for the cover, but no taller than the results area. As many rows as the height holds are drawn, the last one cut off. All of it follows the terminal when it is resized. The result counts in [Options](CONFIGURATION.md#options-screen) set how many comics a page holds, not its shape, so a small count on a large terminal leaves room empty.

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

## Mouse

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

## Keyboard navigation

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
