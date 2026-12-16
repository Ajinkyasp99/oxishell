# File viewers: images, CSV/TSV, spreadsheets — design

Date: 2026-12-16 · Status: awaiting approval
Mockups (picked): https://claude.ai/artifact/P6upV61ZgCFanMVNdunX6W — boards "Viewer tabs" and "Decisions 1–4"

## Intent

Today every file opened from the explorer (or a terminal link) goes to the text editor tab, which
accepts only UTF-8 text up to 1 MiB (`read_text` in `src/ui/editor.rs`). Opening a photo, an
`.xlsx`, or a CSV that Excel saved in another encoding ends on "Unable to load file — binary or
uses an encoding other than UTF-8". The user wants to look at images and data files in their
project without leaving oxishell, and the view must follow the file when another program (an
agent, Excel, an export script) rewrites it.

## Goals

- Images open in a viewer tab: fit to the tab, zoom, 100%.
- CSV/TSV open as a read-only table, with a Table | Text switch; Text is today's editor.
- XLSX/XLSM/XLS/ODS open as a read-only table, one tab per sheet along the bottom.
- Every viewer reloads by itself when its file changes on disk, keeping zoom, scroll and sheet.
- Any other binary file (PDF, zip, video…) gets a card naming its type and size with a large
  "Open with Default App" button instead of the error.

## Non-goals (this round, user: "view only as of now")

- Editing cells, adding rows, writing CSV/XLSX.
- Rendering PDFs, video, audio; animated GIF playback (first frame only).
- Formulas, cell formatting, colours, merged cells, charts in spreadsheets (values only).
- Find in table (Ctrl/⌘+F does nothing in a table; it keeps working in Text mode).

## Anti-goals

- A large file freezing the window: all reading and parsing runs off the main thread.
- Any write to a viewed file. Viewers never write; Save is hidden for them.
- Breaking today's editor: text files, diff tabs, find/replace, autosave, preview tabs behave as now.

## Decisions (picked in the mockup, all "A")

1. Image zoom controls live in the path bar: `−  Fit · 56%  +  Fit  100%`.
2. Table look: data table — first row is a sticky header, row-number column, zebra rows,
   numbers right-aligned.
3. Spreadsheet sheets: tabs along the bottom (hidden when there is one sheet).
4. On a disk change: a "Reloaded from disk" chip in the path bar and changed/added rows tinted,
   both for about 3 s. Images show the chip only.

## Approaches considered

- **A. Viewers inside the existing editor tab (picked).** `Doc` keeps one tab type; its content
  stack gains a `viewer` page next to `text`. Reuses the path bar, preview/pin, tab bar,
  "Open with Default App", the file monitor, and the Text mode of CSV for free.
- B. A separate tab type per viewer. Cleaner types, but duplicates tab-bar, preview and session
  plumbing for little gain.
- C. Always hand non-text files to the system default app. No work, but it is what the user is
  asking to move away from.

## Design

### Which view a file gets

New pure module `src/viewers.rs` (no GTK, unit-tested): `kind(path) -> Kind`, by extension,
case-insensitive.

| Kind | Extensions |
|---|---|
| Image | png jpg jpeg gif bmp ico tif tiff svg webp |
| Delimited | csv, tsv |
| Workbook | xlsx xlsm xls ods |
| Text | everything else (today's path) |

A Text file that fails with `PreviewError::Binary` shows the "Other" card instead of the error.
`TooLarge` text keeps its message but also gets the card's Open with Default App button.

### Image viewer

- Read in the background (cap 64 MiB; bigger → card "too large to preview"). Decode with
  `gdk::Texture::from_bytes` (GTK's built-in PNG/JPEG/TIFF plus gdk-pixbuf loaders: GIF, BMP,
  ICO, SVG via librsvg). WebP has no loader by default on either platform, so it is decoded with
  the `image` crate (webp feature only) into a `gdk::MemoryTexture`. A decode failure shows the
  card with "Couldn't decode this image" and Open with Default App.
- A `gtk::Picture` in a `ScrolledWindow`; Fit (default) scales down to the viewport, never up
  past 100%; zoom steps 25/50/75/100/150/200/400%. Transparent images sit on a checkerboard.
- Path bar: `W × H · size` and the zoom controls. Status bar: `PNG · Fit` / `PNG · 150%`
  instead of Ln/Col.
- Keys: the existing `zoom-in` / `zoom-out` / `zoom-reset` actions (Ctrl+= / Ctrl+− / Ctrl+0 on
  Linux, ⌘= / ⌘− / ⌘0 on macOS, and Ctrl/⌘+wheel via `ui::zoom`) zoom the image when an image
  tab is shown and focused; reset means Fit. No new shortcuts, so neither shortcut table changes.

### Table viewer (CSV/TSV and workbooks)

- Decoding CSV/TSV bytes: UTF-8 (BOM stripped), UTF-16 LE/BE with BOM, else Windows-1252, via
  `encoding_rs`. Parse with the `csv` crate, `flexible(true)`. Delimiter: tab for `.tsv`; for
  `.csv`, comma unless the first line has more `;` than `,` (European Excel exports).
- Workbooks: `calamine::open_workbook_auto_from_rs` on the bytes. Cells become display strings:
  numbers without trailing `.0`, dates/times as ISO (`2026-11-01`, `2026-11-01 14:30`), booleans
  `TRUE`/`FALSE`, errors as Excel shows them (`#DIV/0!`). Password-protected or corrupt →
  card with calamine's message and Open with Default App.
- Size: files up to 50 MiB; the table holds the first 10 000 rows of each sheet and a thin banner
  says "Showing the first 10,000 of N rows". Over 50 MiB → card.
- Widget: `gtk::ColumnView` over a list model of rows (virtualised, so 10 000 rows scroll
  smoothly), one column per header cell plus a narrow row-number column, sticky header, zebra and
  "changed" tints by CSS class, numeric cells right-aligned. Rows shorter than the header get
  empty cells; longer rows add columns named `Column N`. Columns resizable; no sorting.
- Sheets: tab buttons along the bottom (decision 3). The selected sheet is kept by name across
  reloads, else the first.
- CSV Table | Text switch (segmented, path bar). Text opens today's editor in the same tab
  (find/replace, save, autosave all as now). Text is disabled, with a tooltip saying why, when the
  file is not UTF-8 or over the 1 MiB editor limit. Default mode is Table; the choice is per tab.
  Switching back to Table, or saving in Text mode, re-reads the table.
- Path bar meta: `N rows · M columns` (CSV) or `S sheets · read-only` (workbook).

### Auto-reload (all viewers)

- Same mechanism as text tabs (`watch_file` / `queue_disk_check`): a `gio::FileMonitor` with the
  100 ms debounce, reading in the background, applied only if the request is still current.
- Unchanged bytes → nothing happens. Changed → swap content in place, keep zoom, scroll
  position and sheet; show the chip "Reloaded from disk" for 3 s; in tables tint rows that are
  new or differ from the previous version at the same index, for 3 s.
- File deleted → card "This file no longer exists."; the monitor keeps watching, and the viewer
  comes back if the file reappears. A write that briefly leaves a half-written file (parse error)
  retries on the next change event instead of flashing the error card for valid → invalid →
  valid sequences: show the error only if it is still failing 500 ms later.
- In CSV Text mode the editor's existing rules apply (reload if not modified, else "changed on
  disk" message).

### What stays the same

Preview/pin tabs, tab icons/titles, session restore of open files, "Open with Default App",
diff tabs (always text), `MAX_PREVIEW_BYTES` for the editor, the uncommitted find/replace work.

## Platforms

- **Linux (X11/Wayland) and macOS (Apple silicon)** behave the same. Shortcuts: Ctrl on Linux,
  ⌘ on macOS, through the existing zoom actions; no shortcut table changes.
- New crates are pure Rust and build on both: `calamine`, `csv`, `encoding_rs`, `image`
  (default features off, `webp` only). No new system packages: SVG uses librsvg, already in the
  .deb deps (`librsvg2-common`) and in the macOS bundle's gdk-pixbuf loaders
  (`scripts/build-macos.sh`).
- File reading uses std/gio only; no `/proc` or OS-specific calls.

## Testing

- Unit (`src/viewers.rs`): kind detection; CSV decoding (UTF-8 BOM, UTF-16 LE/BE, cp1252,
  semicolon sniffing, ragged rows, quoted newlines); 10 000-row cap and total count; changed-row
  diff; workbook cell formatting (fixture written in the test with `rust_xlsxwriter` as a
  dev-dependency, or a tiny committed `.xlsx` — builder's call).
- GUI (`tests/interactions.rs`, Linux only, Xvfb): open a PNG → picture shown, Fit/100%;
  open a CSV → table with header and rows, Table/Text switch; rewrite the CSV on disk → new row
  appears with the chip; open an `.xlsx` → sheet tabs switch; open a `.pdf` → card with the button.
- macOS: compile check on Linux; real checks by CI `macos` job; viewer look and image formats
  verified only by hand on a Mac.

## Docs

README feature list and "Keyboard shortcuts" (zoom also zooms images, both platforms);
docs/ARCHITECTURE.md (viewers module); docs/PACKAGING.md if the macOS bundle needs anything new
(not expected).

## Left to the builder

Exact widget structure inside `Doc` (new `src/ui/file_view.rs` recommended), CSS names, the
xlsx test fixture approach, the zoom step list beyond what is stated, banner wording.
