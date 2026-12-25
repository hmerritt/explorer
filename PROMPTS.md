## 1

- Currently you cannot middle-click the side-bar headings, e.g. Drives into a new tab. Let's make it so I can do this.

- Google Drive icon has bas aliasing on the Large Icon view when in the Network page
- Trey icon functionality for all platforms
- Integrated option for a keyboard mapping to open/focus existing explorer window
- Git repo, show LoC for each subdirectory. "200,000 (1,230)", total (subdirectory). Take into account base .gitignore
- Let's implement the "Details" right side-bar in the files panel
    - Details icon, which toggles the details sidebar should be right-aligned on the toolbar (same as Windows Explorer)
    - Shows inline properties for selection (or current directory)
    - Do not show while in the left side-bar headings pages (Pinned, Drives, etc...)
- Things to optimise
    - Optimise the speed of the copy verification
    - Optimise
- Implement Windows Powertoys "File Locksmith" within Explorer.
    - A Windows-only feature
    - Completely from sctatch, in rust
    - Can be toggled in the settings as "view.file_locksmith: true/false"
    - When enabled it renders an icon inbetween rename and delete on the toolbar
    - Create a new lock icon in the stlye of the existing toolbar icons
- Implement a "Power Rename" / "Bulk Rename" utility
    - Use the same modern windows UI style as the Indexing window does
    - Show name before and after current selection
    - Regex match/replace
    - Replace/With
    - Case
        - Same
        - Lower
        - Upper
        - Title
        - Sentence
        - Snake
        - Camel
    - Remove
        - First n
        - Last n
        - From (number)
        - To (number)
    - Add
        - Prefix
        - Insert - as position (number)
        - Suffix
    - Date
    - Numbering
        - Prefix/Suffix/Insert at
        - Start
        - Increment
        - Pad
        - Break
- SFTP download + upload on change functionality. Copy WinSCP in this functionality. A file can be "opened" directly, which downloads it to a tempory location. If this file is edited, for example a textfile, it is then re-uploaded in-place.
- Media server support (DLNA/UPnP)
    - Add an option in both Drives and Netowrk (same as Connect for SFTP)
    - The window automatically searches for available servers that can be viewed and saved
    - Exact URI can be added manually
    - Locations can be "saved" and get added to Network sidebar, same as SFTP locations

## 2

- Settings UI
    - The app already has a lot of power in JSON settings: view mode, hidden files, extensions, sidebar pins, WSL visibility, columns, native icons, context menu commands. A real settings window would make existing functionality discoverable immediately. This is probably the best 80/20 feature.
    - context-menu
        - Detect installed programs, suggest adding into menu
- Shell-extension system
- Fix Chrome file drop not registering
- UI refinement and improvements (tighten everything up, make it look nice)
- Refactor the conflict dialog for copy to include rsync-like settings (delete/keep differences, etc...)
- (maybe?) Implement a new settings item "search_recursive_max_items" for recursive search to limit the number of items returned in the view (to improve render performance)

## Properties > Details tab:

- Image metadata
    - Rotate images Left/Right
    - Edit metadata values
- Text file
    - Lines
    - Lines of text
    - Blanks
- CSV
- JSON
- PDF view: https://crates.io/crates/pdf_oxide
- EPUB: https://crates.io/crates/rbook
