<p align="center">
  <img src="./assets/explorer.png" alt="Explorer app icon" width="96" height="96">
</p>

<h1 align="center">Explorer</h1>

<p align="center">
  <strong><s>Windows</s> File Explorer for macOS, Linux, and Windows. Built in pure Rust with <a href="https://gpui.rs/">GPUI</a>.</strong>
</p>

<p align="center">
  <a href="https://github.com/hmerritt/explorer/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/hmerritt/explorer"></a>
  <a href="https://coveralls.io/github/hmerritt/explorer?branch=master"><img alt="Coverage" src="https://img.shields.io/coverallsCoverage/github/hmerritt/explorer"></a>
  <a href="https://github.com/hmerritt/explorer/releases/latest"><img alt="Downloads" src="https://img.shields.io/github/downloads/hmerritt/explorer/total"></a>
  <a href="./LICENSE.txt"><img alt="License" src="https://img.shields.io/badge/license-MIT-blue"></a>
</p>

<p align="center">
  <a href="https://explorer.mrrtt.me/">🌐 Website and downloads</a>
  |
  <a href="#-install">💾 Install</a>
  |
  <a href="#-features">⚡ Features</a>
  |
  <a href="#-anti-features-that-will-not-be-implemented"><s>🔃 Anti-Features</s></a>
</p>

![Explorer UI](docs/assets/explorer.png)

## 💾 Install

[**➡️ Manually Download The Latest Release Here**](https://github.com/hmerritt/explorer/releases/latest), or install via one of the supported package managers:

#### ➡️ macOS via Homebrew

> First launch may need approval in **System Settings → Privacy & Security**

```sh
brew install --cask hmerritt/tap/explorer
```

#### ➡️ Linux installer

```sh
curl -fsSL https://raw.githubusercontent.com/hmerritt/explorer/master/install.sh | sh
```

#### ➡️ Windows via Scoop

```sh
scoop bucket add hmerritt https://github.com/hmerritt/scoop-bucket
scoop install hmerritt/explorer
```

## ⚡ Features

- Cross-platform macOS, Linux (Wayland/X11), and Windows
- GPU-accelerated Explorer UI ([GPUI](https://gpui.rs/))
- Tabs
- Arrow keys navigation
- Sidebar custom pins (drag-to-pin)
- Key bindings for ~~everything~~ most things
- HTTP, HTTPS, FTP, and SFTP file URLs can be downloaded directly when pasted
- `yt-dlp` integration, supported URLs can be downloaded as videos when pasted
- Native ZIP creation with Finder-style `Compress` naming and progress
- A simple, functional, built-in image viewer (you can set `explorer` as the default image viewer)
- A native, paginated [EPUB reader](docs/epub-reader.md) with reading settings, search, bookmarks, and note previews
- Archive extraction (supported archive formats including `7z`, `bz2`, `gz`, `rar`, `tar`, `xz`, `zip`, `zst`)
- Search
    - Type-to-search current directory
    - Recursive search with optional [local drive and folder indexes](#faster-recursive-search)
- Git repo support
    - Branch
    - Outgoing/Incoming commits
    - Lines of code
    - Primary language used
    - Github-style language makup bar
- `Alt+hover` special keybinding to instantly preview files
    - Images
    - Videos
    - PDF first-page preview
    - EPUB cover preview
    - Text (plain text, logs, markdown, code files, etc...)
- File properties
    - Generic file/folder information
    - Image preview in properties
    - Video frames preview in properties
    - In-depth image/video/audio metadata
    - Audio spectrum analyser (inspired by [Spek](https://www.spek.cc/))
    - Image EXIF tags (grouped and organised for ease-of-use)
- Removable and portable storage
    - Native mounted volumes, USB mass storage, and optical media
    - Android phones, cameras, and media players using MTP/PTP
    - In-app copy/move, rename, folder creation, delete, thumbnails, and file opening when supported by the device

## 🔃 'Anti-Features' that will NOT be implemented

- 3D Objects _that gets used as much as a welcome mat at a house that never has visitors_
- File grouping _that randomly appears when you didn't set it_
- List, Titles, and Content file view modes _that are as pointless as a screen door on a submarine_
- Search _that takes as long as a cross-country flight_
- Context menu delays _that take longer than my wife does when deciding where to eat_
- _Claiming it's built in 'pure rust' when really it's just a WebView wrapper with basic app logic in rust_.

---

https://github.com/user-attachments/assets/cf7ca1d4-1609-4270-88e4-0798fad9b38a

> Downloading a file URL directly into the current directory.

---

## Faster recursive search

Open **View → Indexing Options**, or right-click a drive or folder and choose
**Indexing Options**. Use **Add location** to select multiple local drives or
folders. Locations cannot overlap. Check the locations to edit together, then
click **Start indexing**. The table shows each location's status, item count
and index size. Hover over a shortened path to see the full location.
Scans can be disk intensive and run one at a time.
You can add more locations while a scan runs, pause or cancel the current
scan, remove queued locations or cancel all scans. Use **Queue selected**
to submit more locations during a scan. Closing the options window leaves
submitted scans running. Quitting Explorer stops them.

New locations exclude hidden items and dotfiles by default. Each location
keeps its own exclusions. Select one location and use **Add folder** under
**Excluded folders** to skip individual subfolders. You can also apply
case-insensitive patterns to several locations. A name such as `node_modules` matches at any
depth. A trailing slash limits matches to directories (`node_modules/`).
Use `*.log` for matching filenames or `**/build/*.tmp` for files in any build
directory. Patterns containing a path are relative to each selected location.
Press Enter in the pattern field to add or save a rule. Switching selections
preserves drafts. Choose **Refresh** to rescan with saved exclusions or
**Rebuild** to apply changes. Closing the window prompts before discarding
unsubmitted changes.

When Explorer starts or an indexed drive reconnects, it restores monitoring
and checks each available saved location for changes. This walks the included
folders and updates only changed entries. Searches stay available during the
check and may show an outdated-index warning. Explorer never adds locations
automatically or schedules periodic scans.

**Indexing Options** shows **Check queued** or **Checking for changes**, the
current folder, entries checked, changes applied, elapsed time and skipped
items. You can pause, resume or cancel a check. Live updates continue while
paused. Manual scans take priority and replace checks for the same location.
Cancelling keeps changes already applied. Explorer checks that location again
on the next startup or reconnection. If a check stops early, skips entries or
misses filesystem events, use **Refresh** to catch up sooner.

Use **Search subfolders** as usual. Explorer searches indexed filenames and
watches for changes while it runs. Searches outside the index use the live
filesystem. A search using a potentially outdated index shows a warning and
offers **Refresh index** to rescan with saved exclusions. **Search live**
searches the current folder tree directly, including folders excluded from
the index, subject to the current visibility settings.

Explorer stores filenames and directory relationships under
`cache/search-index` in its configuration directory. It does not index file
contents. Rebuilding temporarily needs room for both generations. **Remove
index** deletes the saved index and leaves your files untouched.

## Configuration

Explorer stores settings as JSON and watches the file for changes while the app is running.

Fresh copies skip optional read-back by default. Set `app.copy_verify` to
`true` to enable it. Existing settings with `copy_verify: true` still enable
read-back. When the key is omitted, copy-based moves keep their previous
verification default. Resuming, delta replacement, and rename fallback still
perform their required checks.

- macOS: `~/.config/explorer/settings.json`
- Linux: `${XDG_CONFIG_HOME:-~/.config}/explorer/settings.json`
- Windows: `%USERPROFILE%/.config/explorer/settings.json`

Minimal example:

```json
{
    "app": {
        "start": "~/Downloads"
    },
    "updater": {
        "enabled": true,
        "check_interval": "6h",
        "feed_url": "https://github.com/hmerritt/explorer/releases/latest/download"
    },
    "view": {
        "media_preview_size": 500,
        "mode": "details",
        "search_mode": "detailed",
        "show_extensions": true,
        "show_hidden": false,
        "show_folder_sizes": false
    }
}
```

Example with sidebar and contextmenu items:

```json
{
    "app": {
        "start": "~/Downloads",
        "ytdlp_options": ["-S", "ext:mp4"]
    },
    "view": {
        "mode": "details",
        "search_mode": "detailed",
        "show_extensions": true,
        "show_hidden": false,
        "show_folder_sizes": false
    },
    "sidebar": {
        "hide_groups": ["network", "wsl"],
        "hide_items": ["google_drive", "C:/"],
        "pinned": ["~", "~/Downloads", "~/Documents", "~/Pictures"],
        "order": {
            "drives": ["D:/", "C:/"],
            "network": ["sftp://production/var/www", "onedrive", "google_drive"],
            "wsl": ["//wsl.localhost/Ubuntu/"]
        },
        "width": 225
    },
    "contextmenu": [
        {
            "exe": "zed",
            "icon": "",
            "args": [],
            "label": "Open with Zed",
            "only": ["*directory", "*folders", "*files"]
        }
    ]
}
```

Sidebar item order is stored independently for the `drives`, `network`, and `wsl` groups.
Path-backed items use their displayed path, SFTP bookmarks use a credential-free URL including
the bookmarked folder, and cloud roots use `google_drive` or `onedrive`. Pinned folders are ordered
directly by the `pinned` array. Existing `sidebar.items` settings are migrated to `sidebar.pinned`.

Context-menu entries can launch an external executable or invoke a built-in action. The native
no-dialog ZIP action is configured as:

```json
{
    "label": "Compress",
    "action": "compress",
    "only": ["*file", "*folder"]
}
```

Custom executables run in the context item's directory: a selected file's containing
folder, a selected folder itself, or the current directory for a background menu.
Multiple selections launch one process using the focused/right-clicked item's directory.

When `args` is omitted, selected file paths are passed automatically, in selection order;
folder paths are excluded. When `args` is present, only the supplied arguments are used:

- `"args": []` (or `"args": ""`) runs with no arguments, even for files.
- `"args": ["--inspect"]` passes only `--inspect`.
- `"args": ["{path}"]` passes the first selected path, including a folder.
- `"args": ["--inspect", "{paths}"]` passes the flag followed by every selected path.

On background menus, `{path}` and `{paths}` refer to the current directory.
Placeholders expand only when they occupy a whole argument; embedded text stays literal.
The existing `{cwd}` token adds no argument and leaves the contextual working directory in use.
Argument strings use shell quoting to split arguments; executables are launched directly.
Explicit empty arguments remain explicit when settings are saved.

Custom commands, built-in actions, and groups can use `in` to restrict where they appear.
An absolute path matches that directory and every child directory:

```json
{
    "exe": "C:/Program Files/PowerShell/7/pwsh.exe",
    "label": "Run with PowerShell",
    "only": [".ps1"],
    "in": "C:/Users/hrmer/Documents/my"
}
```

A relative path matches a sequence of whole directory names anywhere in the path.
For example, `media/films` matches `E:/my/media/films/trailers` and
`C:/Sandbox/media/films`, but excludes `multimedia/films` and `media/filmstrip`.
Use an array to allow any of several locations. Groups can restrict all their children,
and each child can add its own restriction:

```json
{
    "label": "Media tools",
    "in": ["media/films", "media/music"],
    "items": [
        {
            "exe": "zed",
            "label": "Open with Zed",
            "only": ["*directory", "*folder", "*file"]
        },
        {
            "label": "Compress films",
            "action": "compress",
            "only": ["*file", "*folder"],
            "in": "media/films"
        }
    ]
}
```

Matching is case-sensitive on every platform. Drive-prefixed, slash-rooted, and Windows
UNC paths are treated as roots. Windows paths accept either slash style; POSIX filenames
retain literal backslashes. Repeated and trailing separators and `.`/`..` components are
normalized lexically, without resolving symlinks or expanding `~`, environment variables,
or wildcards.

For selected files, `in` checks their containing directories; for selected folders, it checks
their own paths. Every selected target must match at least one listed location, even in
search results. Background menus check the current directory. The `in` filter combines
with `only` and all ancestor-group filters; groups with no visible children are hidden.
Omitting `in` or setting it to `[]` leaves locations unrestricted. Blank strings are invalid.

## Development

Explorer is a Rust 2024 project using GPUI.

```sh
cargo check --locked
cargo test --locked --all-targets
cargo run
```

Useful project docs:

- [README-development.md](./README-development.md): platform notes, local installs, and development setup.
- [BENCHMARKS.md](./BENCHMARKS.md): benchmark suites for search, navigation, thumbnails, image viewing, properties, copy, and archive extraction.
- [docs/assets/README.md](./docs/assets/README.md): reproducible README screenshot workflow.

---

<small>
    <a href="https://www.flaticon.com/free-icons/folder" title="folder icons">Folder icons created by kmg design - Flaticon</a>
</small>
