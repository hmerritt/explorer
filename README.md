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
- [Edit SFTP files](#editing-sftp-files) in a local app and upload changes on save
- [Browse DLNA and UPnP media servers](#media-servers) and save shortcuts under Network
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

### Media servers

Choose **Connect** in **Drives** or **Network**, or use **New → Connect** from
any folder. Expand **Search for media servers** to search the local network
and check for a local dms server on port 1338. Selecting a result fills
**Address** and suggests a name without replacing one you typed.

You can also enter an HTTP or HTTPS device description URL directly. For a
hostname, IP address or address with a port such as `192.0.2.15:1338`, select
**Media server** instead of the default **SFTP**. For SFTP, you can also
enter an SSH config alias, `user@host` or `sftp://user@host/folder`.

Choose **Connect** or press Enter. **Save to Network** is checked by default
for SFTP and unchecked for media servers. Leave it unchecked to browse once,
or check it to save a shortcut with an optional name. Inside a media library,
**Save to Network** saves the current folder and **Edit location** updates it.

### Editing SFTP files

Double-click a file in an SFTP folder, press Enter or choose **Open with**.
Explorer opens a temporary copy and uploads changes to the original path.
**Saving replaces other people's changes without prompting.** Use **Save As**
with a different name to keep a separate local copy.

Explorer watches the file until you choose **Stop watching** in Transfers
or quit the app, including while Explorer runs in the tray. Close the document
before ending monitoring, as Explorer removes temporary copies after a successful sync.

If the server cannot safely swap in the completed upload, Explorer keeps your
local changes. Use **Show local copy** or **Retry upload** in Transfers.
Unsent edits appear there again on the next launch and wait for your review.
Files you copy or download manually stay independent.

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

## Configuration

Explorer stores settings as JSON and watches the file for changes while the app is running.

Fresh copies skip optional read-back by default. Set `app.copy_verify` to
`true` to enable it. Existing settings with `copy_verify: true` still enable
read-back. When the key is omitted, copy-based moves keep their previous
verification default. Resuming, delta replacement, and rename fallback still
perform their required checks.

When the filesystem supports copy-on-write, Explorer automatically tries
to clone new files. The copy is independent. Editing or deleting either file
leaves the other intact. Shared blocks can save space initially, and later
edits can require more free space.

- macOS: `~/.config/explorer/settings.json`
- Linux: `${XDG_CONFIG_HOME:-~/.config}/explorer/settings.json`
- Windows: `%USERPROFILE%/.config/explorer/settings.json`

Explorer shows a tray icon by default in the Windows notification area, the
macOS menu bar, and Linux panels that support StatusNotifierItem. Click the
icon to focus the last active Explorer window or open a fresh window at
`app.start`. Right-click (or Control-click on macOS) for the version and About,
Open, Settings, Check for updates, and Exit. Some Linux panels show the menu
on every click. Choose Open there.

Closing the last window leaves Explorer running when the tray is available.
On Linux without a compatible panel, closing the last window exits Explorer.
Set `app.tray` to `false` to disable the icon. Changes take effect after you
exit and restart Explorer. The macOS Dock continues to work either way.

### Global keyboard shortcut

To bring Explorer forward from another app, choose **Settings** in the tray
menu and add a key combination to the `app` section of `settings.json`:

```json
{
    "app": {
        "global_shortcut": "Ctrl+Alt+E"
    }
}
```

The shortcut is off by default. Save the file to apply a change immediately,
or remove `global_shortcut` to release the keys. Use modifiers such as `Ctrl`,
`Alt`, `Shift`, `Cmd` (macOS) or `Super` (Linux) followed by one key. Choose
a combination that other apps and the desktop leave free. If a change fails,
Explorer reports the error and keeps the previous shortcut when possible.

While Explorer is running, the shortcut works like **Open** in the tray menu.
It restores the last active file window or opens one at `app.start`, even if
`app.new_window_behaviour` is `"open"`. It also works with the tray disabled
while a window is open. Exiting Explorer releases the shortcut.

On macOS, Windows and Linux X11, Explorer registers the keys directly. On
Linux Wayland, the desktop must support the Global Shortcuts portal. The
desktop may ask for approval, assign different keys or limit window focus.

### Settings examples

Minimal example:

```json
{
    "app": {
        "start": "~/Downloads"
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

On Windows, set `"hide_console": true` on a custom command to start it without a
console window. This prevents a console flash when launching scripts. The setting
defaults to `false`, leaves graphical windows visible, and has no effect on macOS
or Linux.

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
