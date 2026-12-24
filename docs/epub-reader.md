# EPUB reader

Open a local EPUB in Explorer or pass its path on the command line. Reopening
the same file brings its existing window forward. Different paths can have
separate windows. The reader stores your position, bookmarks and notes outside
the original file.

## Reading and navigation

- **Aa** controls the reading mode, installed fonts, optional publisher font,
  size, line and paragraph spacing, margins, maximum width, justification,
  publisher layout and optional US English hyphenation. Choose dark, light,
  sepia or system appearance. Settings can apply to one book or to the reader
  generally. Reset restores the defaults.
- The default is a single page with 20px sans serif text, 1.6 line spacing,
  900px maximum width, justified body text and a dark background. Continuous
  scrolling carries the wheel or trackpad movement across chapter boundaries
  in both directions. Page Up and Page Down move by a viewport with a small
  overlap. Empty sections are skipped. Several short chapters can share a
  screen. The top passage determines the current chapter and saved position.
  Two-page mode uses one page for the cover and whenever the reading area
  is narrower than 850 logical pixels.
- **Contents** follows the current heading and lists named bookmarks. Use
  Up, Down, Home, End and Enter to navigate. The Back and Forward arrows
  retrace deliberate jumps. Ordinary page turns leave this history intact.
- Click the page counter or choose **Go to**. Enter a page within the chapter
  or a book percentage such as `35%`. Drag the progress bar to preview a
  chapter and release to jump. Chapter totals appear after pagination.
  Whole-book progress uses the amount of indexed text, excluding the cover
  and supplementary sections. Missing or oversized sections can reduce coverage.
- **Search** supports case and whole-word options, Unicode normalization,
  result counts and batches of 200. The current chapter can be searched while
  the full index builds. Search includes linked readable supplements.
  **Return to reading** restores the passage before a search jump.
- Double-click a word, triple-click a block or drag to select text.
  Drag across a chapter boundary in continuous mode, or hold the pointer
  at the top or bottom edge to keep moving. Shift-click and Shift+Left or
  Shift+Right also extend a selection across chapters. Right-click for Copy,
  search and annotation actions. Copy and highlights use reading order even
  when dragging backwards. Selections up to 16 MiB can be copied or saved.
  The reader reloads uncached chapters before completing the action.
- Marked footnote links open a preview. Other internal links jump to the
  referenced passage. Double-click an image to enlarge it. Use the wheel
  to zoom, drag to pan, or select fit or actual size.
- In fullscreen, move the pointer near the bottom to reveal the floating
  toolbar. The toolbar and pointer hide after inactivity.

## Reading tools and Explorer

Use the More menu for reading history, chapter jumps, highlights, book
information, the containing folder and an HTML reading copy.

**Highlights and notes** groups saved passages by their starting chapter.
A passage spanning chapters is one note. Editing its colour or deleting it
affects the entire range. Markdown exports include both chapter titles.
You can choose a colour, attach or edit a note, filter by text, revisit a
passage, delete an annotation or export to Markdown. Exports use a new file.
Neither annotations nor exports modify the EPUB.

**Book information** shows available cover and publication metadata, file
details, word count, time estimates and last opening time. Estimates start
at 225 words per minute. Speed measurement is opt-in per book and uses
forward turns between 2 and 180 seconds apart. Turning it off clears the
sample. Marking a book read or unread and resetting the reading position are
separate actions.

Explorer supports EPUB cover thumbnails in icon views. Enable **Reading
progress** in Details to show the last recorded progress for a file path.
The column is hidden by default. Hold Alt over an EPUB to see its preview,
title and author when available. **Continue reading** appears for books with
saved progress. File source and preview policies still apply.

## Shortcuts

Use Cmd in place of Ctrl on macOS.

| Action | Shortcut |
| --- | --- |
| Next / previous page | Right / Left, Page Down / Page Up, Space / Shift+Space |
| Next / previous chapter | Ctrl+Page Down / Ctrl+Page Up |
| Beginning / end of book | Home / End |
| Back / forward after a jump | Alt+Left / Alt+Right, mouse Back / Forward |
| Go to chapter page or book percentage | Ctrl+G |
| Contents and bookmarks | Ctrl+T |
| Reading settings | Ctrl+, |
| Search | Ctrl+F |
| Next / previous match | Enter / Shift+Enter in search, F3 / Shift+F3 |
| Add a bookmark | Ctrl+D |
| Select chapter | Ctrl+A |
| Extend selection | Shift+Left / Shift+Right |
| Copy selection | Ctrl+C |
| Fullscreen | F11 |
| Focus next / previous control | Tab / Shift+Tab |
| Activate focused control | Enter / Space |
| Dismiss panel, preview or selection | Escape |

Text inputs support clipboard operations, undo/redo and IME composition.

## Storage and recovery

The reader identifies an archive by SHA-256. Byte-identical copies share
progress, bookmarks, annotations and book-specific preferences. Editing or
repacking a file changes its identity. Legacy path-based positions migrate
when the original fingerprint still matches. If the file changes while open,
close the reader and reopen it to load the new version.

Explorer keeps versioned `epub-reader-state.json` in its configuration
directory. It saves after a short delay and keeps the previous valid copy in
`epub-reader-state.bak`. If loading fails, the reader attempts to recover
valid records and pauses saving to preserve the original. Changes during
that session will not persist. Export important notes before closing Explorer.
Keep a copy of both files before restoring a known-good JSON file and
restarting Explorer.

## Rendering and compatibility

The native GPUI renderer supports EPUB 2 and 3 reflowable text, scene breaks,
verse, code, superscripts, subscripts, images, internal links and marked notes.
The reader follows supported alternatives in the EPUB manifest when a spine
item has an unsupported media type. It uses explicit spine direction for
spreads, falling back to the book language when direction is unspecified.

Local stylesheets and inline CSS support class, ID, descendant and direct
child selectors, simple screen media rules, emphasis, whitespace, visibility
and page breaks. Publisher layout applies logical start/end alignment,
indentation, paragraph margins, relative block font sizes, line height and
simple vertical columns. Unsupported media queries are skipped.
The reader tries to keep headings with following text and avoid lone lines.

- Right-to-left direction, mixed scripts and vertical grapheme columns rely
  on system shaping and available fonts. Complex bidirectional runs and mixed
  writing modes can differ from the publisher's layout. Embedded font support
  selects one usable regular TTF or OTF.
- Tables preserve cells, headers and column placement with basic span handling.
  Oversized rows flow across pages. Nested tables are flattened into their
  containing cell in reading order. Row heights and borders are approximate.
- Ruby uses a text equivalent. The reader converts TeX math in `\(...\)`,
  `\[...\]`, `$...$`, `$$...$$` and `math/tex` script elements to MathML.
  Standalone environments include equation, align, gather, multline, arrays,
  matrices and cases. Use XML escapes such as `&amp;` in XHTML alignment rows.
  Numbering starts over in each chapter. Simple `\newcommand`, `\renewcommand`
  and `\providecommand` definitions accept up to four braced arguments.
  A standalone definition applies to the rest of the chapter. A definition
  inside a formula stays local to that formula.
  The reader treats scripts as data and skips code samples. It uses a TeX
  annotation when no presentation MathML accompanies it. Single-dollar delimiters
  must touch the formula on both sides. For ambiguous text, use `\(...\)`.
  The parser cannot run a TeX document, load packages or read files.
  Unsupported inline commands and oversized inline expressions retain their text.
- Presentation MathML and converted TeX share the OpenType MATH layout engine.
  It reads the bundled [STIX Two Math](../assets/fonts/STIXTwoMath-OFL.txt)
  font for glyph variants, assembled delimiters, accent placement, script
  positioning, italic correction, fraction bars, radicals and operator limits.
  With publisher styles enabled, formulas honor `mathcolor`, `mathbackground`,
  inline foreground and background colors, `\color` and `\textcolor`.
  Equation arrays preserve column alignment. Custom `mfenced` delimiters and
  separators retain individual text positions for selection, highlights and
  links. Copy, search and export use a linear text representation. Screen
  readers receive descriptions of common constructs. Missing glyphs or
  unsupported layouts can use the simpler system-font layout or linear text.
- With publisher layout enabled, each spine item can override the book's
  fixed or reflowable layout. Fixed pages support a declared viewport,
  absolute positions in pixels or percentages, and right or bottom offsets.
  Nested boxes resolve percentages against their containing box. Transforms
  support 2D and 3D translation, rotation, scaling, skew, matrices, origins,
  perspective, `preserve-3d` and hidden backfaces. Links, selection and
  accessibility bounds follow the projected content.
- Fixed pages group positioned blocks by stacking context, including signed
  `z-index`, transforms, isolation and group opacity. Within a `preserve-3d`
  scene, crossing planes change order at their intersection. Links, selection
  and image clicks use the same depth calculation and respect `pointer-events`.
  Pages with a constant order and no group opacity keep the normal paint path.
  The compositor handles visible loaded content. Loading and error placeholders
  use the ordinary paint path. Filters, blend modes, arbitrary clipping and
  positioned inline spans can still differ from browser rendering.
- The reader reflows incomplete or unsafe layouts, including projections
  crossing the camera plane, tiny text, overflowing content and oversized
  raster work. Projected bitmaps share a four-megapixel page budget. A crossing
  or translucent scene allows up to four additional megapixels for the final
  composite and processes one scanline at a time.
- Script execution, remote resources and encrypted book text are unsupported. Missing
  sections can be skipped. Section errors offer Retry, Back and Skip.
- AccessKit adapters expose visible text, headings, images, links, table cells,
  notes, selection descriptions and basic controls to native accessibility
  services. Full text-range navigation, complex table relationships and some
  panel controls remain incomplete. The semantic HTML export provides another
  way to read the book with assistive technology.

## Resource use and validation

Decompressed resources have per-item limits of 16 MiB for chapter text,
2 MiB for stylesheets, 32 MiB for images and 8 MiB for fonts. Parsing also
limits nesting, block count and CSS complexity. TeX conversion is bounded to
4,096 bytes per expression, 2,048 attempts and 2 MiB of generated MathML per
chapter. Up to 32 macros can be defined with bodies of up to 512 bytes.
Expansion stops at 64 steps or 4,096 bytes. The search index uses a 96 MiB estimated budget. The reader measures
images for page counting and decodes visible images separately. It retains
up to eight shaped pages per cached chapter and can restore up to 4,096 page
starts for a matching text chapter, geometry and typography.

```sh
cargo check --locked --all-targets
cargo test --locked --all-targets
cargo test --locked --lib epub_reader -- --test-threads=1
cargo test --locked --release --lib benchmark_epub_ -- --ignored --nocapture --test-threads=1
cargo run --locked -- /path/to/book.epub
```

Generated fixtures cover long paragraphs, one and 1,000 sections, illustrated
chapters, multilingual text, tables, corrupt state, missing resources, rapid
resizing, panel changes, search, bookmarks, annotations and recovery.

The index benchmark reports package parsing, indexing and query time separately.
The GPUI benchmark reports elapsed time to a settled test window and median
and p95 timings over 21 iterations. Its restore case rebuilds an in-memory
layout from saved page starts. The continuous scrolling benchmark visits
30 short chapters in each direction and measures each update through a
settled viewport. The projected math benchmark separately times TeX chapter
parsing and uncached layout of two perspective-transformed formula blocks
over 21 iterations. The crossing-plane benchmark measures uncached projection
and compositing of two 400 × 200 images in an 800 × 600 viewport. It verifies
that opposite sides of the intersection show different images. These
measurements exclude native display latency. Use a
release build and representative local books for the following performance
goals.

| Operation | Target |
| --- | --- |
| Open an ordinary novel to readable text | Under 300 ms |
| Cached / uncached text page turn | Under 16 / 50 ms |
| Theme change | Under 16 ms |
| Indexed search excluding typing delay | Under 100 ms |
| Resume a long chapter | Under 300 ms |
| Background pagination per frame | 4 ms soft budget, checked between pages |
| Idle reading | No sustained work after indexing and pagination |

Before release, check real books, high DPI, narrow windows, IME input,
keyboard and trackpad navigation and fullscreen on macOS, Linux and Windows.
Check the document, controls and focus with VoiceOver, Orca and NVDA.
