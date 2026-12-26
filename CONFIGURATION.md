# Configuring rustcomic

The Options screen, the config file, and the features that need setting up. For everyday use, see [USAGE.md](USAGE.md).

## Options screen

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
| ComicVine metadata | off | Experimental, see [ComicVine](#comicvine-experimental) |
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
| Readline shortcuts | See [Keyboard navigation](USAGE.md#keyboard-navigation) |
| `Enter` / `Esc` | Apply or cancel the edit. A click elsewhere applies it, if it is valid |
| `←`, `→` on Theme | Previous / next theme, shown at once |
| `s` | Save the current settings as defaults |
| `r` | Restore the built-in defaults; the file changes only on the next save |
| `Esc` | Back to Browse |

`~` and `~/...` are expanded in directories. `(unsaved)` shows while the settings differ from the saved ones. A change applies to downloads queued after it; queued and running downloads keep their settings. **Parallel downloads** and the rsync settings apply right away.

The default staging directory is on disk, as many Linux systems hold `/tmp` in memory. Only if no cache or home directory can be found is `rustcomic-staging` in the system temp directory used. Interrupted downloads keep their partial files in `rustcomic-*` folders in the staging directory (in the output directory with Local staging off) until they resume. A killed run can leave others behind, and the cache is not cleared on reboot: delete them by hand once nothing is waiting to resume. A download that could not be moved is kept there too; the error names it.

## Saved defaults

Settings are saved to `$XDG_CONFIG_HOME/rustcomic/config.toml`, or `~/.config/rustcomic/config.toml`. Precedence, highest first:

1. Flags given on the command line
2. The config file
3. Built-in defaults

A broken file is reported and ignored. Saving over it keeps a copy as `config.toml.bak`.

## Themes

`theme = "nord"` in `config.toml`, or **Theme** in Options:

| Theme | Colors |
|-------|--------|
| `terminal` | The 16 colors of your terminal (default) |
| `catppuccin`, `gruvbox`, `tokyo-night`, `nord`, `rose-pine`, `dracula` | The dark variants of those palettes |
| `silver-age` | Crimson, gold and cream |
| `halftone` | Grays and one red |
| `newsprint` | Dark ink, for light terminals |

None paints a background, so transparent terminals stay transparent. All but `terminal` need a terminal with 24-bit color. An unknown name counts as `terminal`.

## ComicVine (experimental)

Off by default. Get an API key from [comicvine.gamespot.com/api](https://comicvine.gamespot.com/api/), then turn on **ComicVine metadata** in Options and enter the key there, or set it in the environment:

```bash
export COMICVINE_API_KEY=your-key
rustcomic
```

A key in the settings wins over the variable. It is saved in `config.toml` (readable by its owner only), shown as `••••abcd` in Options, and never part of an error message.

ComicVine is asked only when the Info pane is open, to name a series folder (at download time or in the `D` prompt, one lookup at a time, each given at most 5 seconds), or to tag a finished download. The pane shows the match, its confidence (High, Medium or Low) and the facts. Requests are at least 1.1 seconds apart and time out after 15 seconds. Answers are cached for 14 days in `$XDG_CACHE_HOME/rustcomic/comicvine/` (or `~/.cache/rustcomic/comicvine/`), at most 20 MiB of them, cut at startup. Without a match, or on an error or rate limit, the pane shows the GetComics facts and says why.

**Wrong match?** Press `m` in the Info pane to see up to five volumes, with start year, publisher and issue count; `auto` or `saved` marks the one in use. `Enter` saves your choice, `x` or `Backspace` returns to auto-matching. A choice is kept in `comicvine_overrides.json`, beside `history.json`, for the series name and the year in the title, and is used for the pane, series folders and `ComicInfo.xml`. An issue dated another year needs its own choice.

With **Embed ComicInfo.xml** also on, a single downloaded comic that ends up as `.cbz` gets a `ComicInfo.xml`, unless it has one already. A High or Medium match is needed, or one you chose with `m`. Packs of several files, `.cbr` and `.pdf` files are not tagged. A failed lookup never fails a download; the list says why there are no tags.

## Already owned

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

## Cover cache

Covers are kept in `$XDG_CACHE_HOME/rustcomic/covers/`, or `~/.cache/rustcomic/covers/`, up to 100 MiB. The ones used longest ago are deleted first. Change the cap in `config.toml`:

```toml
max_cover_cache_mb = 250
```

## Series folders

With **Organize into series folders** (on by default) and ComicVine on, a download goes to `<output>/<Title (Year)>/`, such as `Void Rivals (2023)/`, and a `.zip` pack is unpacked right into it. It replaces **Group by series**, never nests with it. Without a High or Medium match (or a volume chosen with `m`), or after 5 seconds, **Group by series** or the file name decides as usual.

`D` fills the series folder into the prompt when all chosen comics share one and you have not typed yet. The files then go directly into the folder shown, even if you edit it. A folder you type yourself gets no series folder.

## Rsync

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

## Notifications

With **Notifications** on (the default), `rustcomic` says when downloads are done:

- **When the queue is done:** one summary, such as `3 downloads finished & synced`, `2 finished, 1 failed` or `3 finished (1 sync failed)`, once nothing is downloading or waiting.
- **After each download:** one for every finished or failed download.

With **Sync after download** and a destination set, both wait for the `rsync`, so that they say how it went. A download that only saved browser links counts as failed. Cancelled downloads are not counted, and cancelling everything says nothing.

On Linux this runs `notify-send` (from `libnotify`), on macOS `osascript`. If that is missing or fails, or with **Notify via terminal** on, the terminal gets a bell and an OSC 9 notification; which of the two it shows depends on the terminal. `tmux` passes on only the bell. Notifications are sent only while `rustcomic` is running.

## Archive verification

Every `.cbz` a download produces, also each one of a pack, is checked before `ComicInfo.xml` is added and before anything is synced:

1. **Strip junk files** removes `__MACOSX/`, `Thumbs.db`, `.DS_Store`, `desktop.ini`, `._*` files and empty files that are not images. Pages and `ComicInfo.xml` are never removed.
2. **Verify archives** requires that the file opens as a zip, holds at least one image, and that every JPEG, PNG, WebP, GIF and BMP page passes its checksum and decodes to the end. AVIF, JPEG XL and TIFF pages count as images and are checksummed, but not decoded, nor is an AVIF under another extension. A page that would take more than 512 MiB decoded fails.

A download that fails is removed and the next mirror is tried. If none works, it shows as `Failed` with the file and page at fault (with browser links to try, as `Saved Links`), and nothing of it is synced. One bad book fails its whole pack. A RAR or 7z under a `.cbz` name does not fail if it is whole: it is saved as `.cbr` or `.cb7`. A PDF is saved as `.pdf`.

With **Verify archives** on, `.cbr` and `.cb7` files are checked for being whole, but their pages are not decoded. `.pdf` files, and `.zip` files that are kept as they are, get no check.

## Image optimization

Off by default, as it is lossy. With **Optimize images** on, JPEG, PNG and WebP pages of downloaded `.cbz` files are re-encoded in the chosen format:

- A page with a side longer than **Max page dimension** is scaled down, keeping its proportions. Pages are never scaled up.
- A page that is not scaled keeps its original bytes unless the new ones are smaller.
- JPEG is the default, for older tablets and e-readers. It has no transparency, so transparent areas turn white.
- Page order, `ComicInfo.xml` and other files stay as they are. A page's extension follows its new format.
- The file is replaced as a whole. If a page cannot be read, the archive stays as downloaded.

Large books take a while, WebP more than JPEG; the download shows as `Processing...`.
