# File viewers (images, CSV/TSV, spreadsheets) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Images, CSV/TSV and XLSX/XLS/ODS open in read-only viewer tabs that reload by themselves when the file changes on disk; other binaries get an "Open with Default App" card.

**Architecture:** A pure, GTK-free `src/viewers.rs` decides the view per file and parses tables; `src/ui/file_view.rs` holds the GTK image and table viewers with their own file monitor; `Doc` in `src/ui/editor.rs` gains a `viewer` page in its content stack and path-bar controls, so tabs, preview/pin, session and "Open with Default App" are reused.

**Tech Stack:** Rust, GTK 4.14 (`gtk4` 0.9, `gdk4` 0.9.6: `Texture` is `Send`), libadwaita, `calamine`, `csv`, `encoding_rs`, `image` (webp only), dev: `rust_xlsxwriter`.

**Spec:** `docs/superpowers/specs/2026-12-16-file-viewers-design.md`

## Global Constraints

- View only: viewers never write the file; Save is hidden on viewer pages.
- Linux and macOS: no OS-specific calls in shared code; no new shortcuts (both tables in `src/config.rs` unchanged); zoom uses the existing `zoom-in` / `zoom-out` / `zoom-reset` actions and Ctrl/⌘ + wheel.
- Limits: images ≤ 64 MiB; tables ≤ 50 MiB; first 10 000 data rows per sheet; text editor keeps `MAX_PREVIEW_BYTES` (1 MiB).
- Zoom steps 25/50/75/100/150/200/400 %; Fit scales down to the viewport, never above 100 %.
- Reload: 100 ms debounce (`WATCH_DELAY`); a failing read is shown only if still failing 500 ms later; "Reloaded from disk" chip and row tint last 3 s.
- Copy: chip text `Reloaded from disk`; banner `Showing the first 10,000 of {N} rows`; card message for unknown binaries contains `binary or uses an encoding other than UTF-8` (existing tests match "binary").
- All reading/decoding/parsing off the main thread (`gio::spawn_blocking`).
- Never run `git commit`/`git push` (user rule): every task ends with changes left uncommitted.
- The uncommitted find/replace work in `src/ui/editor.rs`, `src/ui/mod.rs`, `src/ui/style.css`, `tests/interactions.rs` must keep working; edit around it.

## Review Focus

1. A file rewritten in pieces (agent/export script) briefly invalid → no error flash; the final version shows. Test: Task 4 `viewer_ignores_a_short_invalid_write`.
2. Ragged CSV, quoted newlines, empty file, header-only file → table shows, no panic. Test: Task 1 parse tests.
3. A 200 000-row CSV → first 10 000 rows + banner, total counted. Test: Task 1 `caps_rows_and_counts_the_total`.
4. File deleted while open, then recreated → "no longer exists" card, then content returns. Test: Task 5 GUI test.
5. Unsaved edits in CSV Text mode → Table button disabled with tooltip; no edits lost. Test: Task 4 GUI assertion in Task 5.

---

### Task 1: `src/viewers.rs` — kinds, decoding, parsing (pure)

**Files:**
- Create: `src/viewers.rs` (+ `pub mod viewers;` in `src/lib.rs`)
- Modify: `Cargo.toml` (`calamine`, `csv`, `encoding_rs`; dev `rust_xlsxwriter`)

**Interfaces — Produces:**
```rust
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TABLE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_ROWS: usize = 10_000;
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Kind { Text, Image, Delimited, Workbook }
pub fn kind(path: &Path) -> Kind;
#[derive(Debug, Clone, PartialEq, Eq, Default)] pub struct Sheet { pub name: String, pub header: Vec<String>, pub rows: Vec<Vec<String>>, pub total_rows: usize }
pub fn decode_text(bytes: &[u8]) -> String;            // UTF-8 (BOM stripped) | UTF-16LE/BE with BOM | Windows-1252
pub fn delimiter_for(path: &Path, text: &str) -> u8;   // b'\t' for .tsv; b';' if first line has more ';' than ','; else b','
pub fn parse_delimited(text: &str, delimiter: u8) -> Sheet;   // flexible; header = first record; cap MAX_ROWS
pub fn parse_workbook(bytes: Vec<u8>) -> Result<Vec<Sheet>, String>;
pub fn changed_rows(old: &Sheet, new: &Sheet) -> Vec<usize>; // indexes in new.rows that are new or differ at the same index
pub fn is_numeric(cell: &str) -> bool;                // "12", "-3.5", "1,234.50", "$1,200", "12%" → true
pub fn format_size(bytes: u64) -> String;              // 999 → "999 B", 421_888 → "412 KB", 2_516_582 → "2.4 MB"
pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, ReadError>;
#[derive(Debug)] pub enum ReadError { Missing, NotRegular, TooLarge(u64), Io(std::io::Error) }
impl ReadError { pub fn message(&self) -> String }    // Missing → "This file no longer exists."
```

- [ ] **Step 1: Add dependencies** — `cargo add calamine csv encoding_rs` and `cargo add --dev rust_xlsxwriter`. If a crate's `rust-version` exceeds 1.87, pin the newest version that fits and note it.
- [ ] **Step 2: Write failing tests** in `src/viewers.rs` `#[cfg(test)] mod tests`:
  - `kind_by_extension_ignores_case`: `photo.PNG`→Image, `a.jpeg`/`b.svg`/`c.webp`/`d.tif`→Image, `data.csv`/`x.TSV`→Delimited, `r.xlsx`/`r.xlsm`/`r.xls`/`r.ods`→Workbook, `main.rs`/`Makefile`/`notes.txt`→Text.
  - `decodes_utf8_bom_utf16_and_cp1252`: `b"\xEF\xBB\xBFa,b"`→`"a,b"`; UTF-16LE BOM + "é,1" → `"é,1"`; UTF-16BE likewise; `b"caf\xE9"`→`"café"`.
  - `sniffs_semicolons_and_tabs`: `delimiter_for("a.csv", "a;b;c\n1;2;3")==b';'`, `("a.csv","a,b;c")==b','`, `("a.tsv","a,b")==b'\t'`.
  - `parses_ragged_rows_and_quoted_newlines`: `"h1,h2\n1\n\"x\ny\",2,3\n"` → header `["h1","h2"]`, rows `[["1"],["x\ny","2","3"]]`, total 2.
  - `empty_and_header_only_files`: `""` → default `Sheet`; `"a,b\n"` → header `["a","b"]`, no rows.
  - `caps_rows_and_counts_the_total`: header + 200 000 rows → `rows.len()==10_000`, `total_rows==200_000`.
  - `changed_rows_marks_new_and_edited`: old rows `[[1],[2]]`, new `[[1],[X],[3]]` → `[1,2]`.
  - `numeric_cells` and `sizes_read_like_a_file_manager` per the interface comments.
  - `workbook_sheets_values_dates_and_errors`: build with `rust_xlsxwriter` in memory (`Workbook::save_to_buffer`) two sheets "Summary" (header `Region, Revenue, Day`; row `North, 48210.0, date 2026-11-01`; a formula `=1/0` cell) and "Notes"; expect sheet names in order, `"48210"` (no `.0`), `"2026-11-01"`, the error as `"#DIV/0!"` or the cached value calamine returns (assert what calamine gives for an uncomputed formula: empty string is acceptable — document in the test).
  - `corrupt_workbook_is_an_error`: `parse_workbook(b"not a zip".to_vec()).is_err()`.
  - `read_capped_reports_missing_and_too_large`.
- [ ] **Step 3: Run** `cargo test --lib viewers` → FAIL (not defined).
- [ ] **Step 4: Implement.** CSV via `csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(d)` reading all records but storing only the first `MAX_ROWS + 1`. Workbook via `calamine::open_workbook_auto_from_rs(Cursor::new(bytes))`, `worksheet_range` per `sheet_names()`; `Data::Float` → trim trailing `.0` via `{}` formatting of integers when `f.fract()==0.0 && f.abs()<1e15`; `Data::DateTime` → `as_datetime()` formatted `%Y-%m-%d` (or `%Y-%m-%d %H:%M` when time ≠ 00:00); `Data::Bool` → `TRUE`/`FALSE`; `Data::Error(e)` → `e.to_string()`; first non-empty row is the header. Encoding via `encoding_rs::Encoding::for_bom` then `WINDOWS_1252` fallback when UTF-8 fails. `read_capped` checks metadata `is_file`, size, then `take(max+1)`.
- [ ] **Step 5: Run** `cargo test --lib viewers` → PASS; `cargo clippy --all-targets -- -D warnings` clean.

### Task 2: Image viewer widget

**Files:**
- Create: `src/ui/file_view.rs` (+ `mod file_view;` in `src/ui/mod.rs`)
- Modify: `Cargo.toml` (`image = { version = "0.25", default-features = false, features = ["webp"] }`), `src/ui/style.css`, `src/ui/zoom.rs` (make `scroll_action` `pub(super)`)

**Interfaces — Consumes:** Task 1 `read_capped`, `MAX_IMAGE_BYTES`, `format_size`. **Produces:**
```rust
pub(super) fn decode_image(path: &Path) -> Result<(gdk::Texture, u64 /*bytes*/), String>; // runs on a worker thread
pub(super) struct ImageView { pub root: gtk4::Widget, pub controls: gtk4::Box, /* zoom: Cell<Option<f64>> (None = Fit) */ }
impl ImageView {
  pub fn new() -> Rc<Self>;
  pub fn set_texture(&self, texture: &gdk::Texture);   // keeps zoom
  pub fn zoom(&self, action: &str);                     // "zoom-in" | "zoom-out" | "zoom-reset" (= Fit)
  pub fn zoom_label(&self) -> String;                   // "Fit · 56%" or "150%"
}
```
Widget names for tests: `image-view` (the `gtk::Picture`), `image-zoom-label`, `image-zoom-in`, `image-zoom-out`, `image-fit`, `image-actual`.

- [ ] **Step 1: Failing unit tests** (pure helpers in `file_view.rs`): `next_zoom(current: f64, up: bool) -> f64` over steps `[0.25,0.5,0.75,1.0,1.5,2.0,4.0]` (`next_zoom(0.56,true)==0.75`, `next_zoom(0.56,false)==0.5`, clamps at 0.25 / 4.0); `fit_scale(img_w, img_h, view_w, view_h) -> f64` (`fit_scale(1600,1000,896,560)==0.56`, never > 1.0, 0-size view → 1.0).
- [ ] **Step 2: Run** `cargo test --lib file_view` → FAIL.
- [ ] **Step 3: Implement.** `decode_image`: `read_capped`, then for `.webp` decode with `image::load_from_memory_with_format(…, ImageFormat::WebP)` → `to_rgba8()` → `gdk::MemoryTexture::new(w, h, MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(buf), w*4)`; else `gdk::Texture::from_bytes`. Error text: `Couldn't decode this image.` `ImageView`: `gtk::Picture` (`can_shrink(false)`, content-fit Fill) inside a `ScrolledWindow`, centred, CSS class `image-checker` (checkerboard). Size request = texture size × scale; in Fit mode recompute on viewport `notify::width`/`height`. Ctrl/⌘ + wheel: own `EventControllerScroll` (capture) using `zoom::scroll_action` → `self.zoom(action)`. Controls box: −, label, +, `Fit`, `100%` buttons (flat; Fit/100% get `.toggle-on` when active).
- [ ] **Step 4: Run** tests → PASS; clippy clean.

### Task 3: Table viewer widget

**Files:** Modify: `src/ui/file_view.rs`, `src/ui/style.css`

**Interfaces — Consumes:** Task 1 `Sheet`, `is_numeric`, `changed_rows`, `MAX_ROWS`. **Produces:**
```rust
pub(super) struct TableView { pub root: gtk4::Widget }
impl TableView {
  pub fn new() -> Rc<Self>;
  pub fn set_sheets(&self, sheets: Vec<Sheet>, highlight: bool); // keeps selected sheet by name and the scroll position; highlight tints changed_rows for 3 s
  pub fn sheet_count(&self) -> usize;
}
```
Widget names: `table-view` (the `ColumnView`), `table-banner`, `sheet-tabs` (box), each tab button named `sheet-<index>`.

- [ ] **Step 1: Failing unit test** for the pure helper `column_titles(header: &[String], widest: usize) -> Vec<String>` (pads with `Column N` for rows longer than the header, empty header cell → `Column N`).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.** Model: `gio::ListStore` of `glib::BoxedAnyObject` holding `(row_number: usize, cells: Rc<Vec<String>>, changed: bool)`; `gtk::NoSelection`; `ColumnView` with a narrow `#` column (class `row-number`) then one `ColumnViewColumn` per title (resizable, `SignalListItemFactory` creating a `Label` with `xalign` 1.0 when `is_numeric`, ellipsize End, max width chars 40). Row classes via the factory's `bind`: parent row widget gets `zebra` on even rows and `changed` while tinted (remove after 3 s with `glib::timeout_add_local_once`). Banner `Showing the first 10,000 of {total} rows` (thousands separators) visible when `total_rows > rows.len()`. Sheet tabs: bottom bar of buttons, hidden when one sheet; current gets `.current`. Columns rebuilt only when titles change, so a reload keeps column widths; keep the vadjustment value across `set_sheets`.
- [ ] **Step 4: Run** → PASS; clippy clean.

### Task 4: Wire viewers into file tabs; auto-reload; card for other files; zoom keys

**Files:** Modify: `src/ui/editor.rs`, `src/ui/file_view.rs`, `src/ui/mod.rs`, `src/ui/style.css`

**Interfaces — Consumes:** Tasks 1–3. **Produces:**
```rust
// file_view.rs
pub(super) enum Viewer { Image(Rc<ImageView>), Table(Rc<TableView>) }
pub(super) struct FileView { pub root: gtk4::Stack /* "content" | "status" */, pub controls: gtk4::Box, pub meta: gtk4::Label, pub chip: gtk4::Label, /* viewer, monitor, timers */ }
impl FileView {
  pub fn new(kind: Kind, path: PathBuf) -> Rc<Self>;
  pub fn load(self: &Rc<Self>);      // first load: no chip
  pub fn stop(&self);                // cancel monitor + timers
  pub fn status_text(&self) -> Option<String>; // "PNG · Fit", "PNG · 150%", "CSV · 18 rows", "Workbook · 3 sheets"
  pub fn zoom(&self, action: &str) -> bool;    // true if this is an image view
  pub fn set_on_change(&self, f: Rc<dyn Fn()>);
}
// editor.rs
pub(super) fn zoom_shown(app: &AppRc, action: &str) -> bool; // shown doc is an image viewer with focus within → zoom it
```
Widget names: `file-viewer`, `viewer-chip`, `viewer-meta`, `csv-mode-table`, `csv-mode-text`, card button `card-default-app`.

- [ ] **Step 1: Failing unit test** in `file_view.rs` for the pure decision `fn reload_outcome(prev_ok: bool, failing_for: Duration) -> Outcome { Keep, ShowError }` — a failure shows only at ≥ 500 ms (`viewer_ignores_a_short_invalid_write` covers `reload_outcome(true, 100ms)==Keep`, `(true, 500ms)==ShowError`, `(false, 0)==ShowError`).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: `FileView`.** Reading/parsing in `gio::spawn_blocking` with a request counter (drop stale results). Monitor: `gio::File::monitor_file(WATCH_MOVES)` → debounce `WATCH_DELAY` (move the constant to `pub(super)`), re-read; identical bytes (compare a `u64` hash of the bytes) → nothing; success → update viewer (`set_texture` / `set_sheets(…, true)`), show `chip` for 3 s, `meta` = `W × H · size` / `N rows · M columns` / `S sheets · read-only`; failure → per `reload_outcome` keep content and retry after 500 ms, else status page (`ReadError::message`, "This file no longer exists." when missing). Keep monitoring while missing so a recreated file reloads.
- [ ] **Step 4: `Doc`.** In `Doc::new` with `Mode::Edit`, `let kind = viewers::kind(&path)`; for Image/Delimited/Workbook create `FileView`, add its root as content page `"viewer"`, append `meta`, `chip`, `controls` to the path bar before `reload`. Delimited also gets a segmented `Table | Text` (`csv-mode-table` / `csv-mode-text`) in the path bar; `view_mode: Cell<ViewMode { Viewer, Text }>` default Viewer. `load()`: when `viewer` exists and mode is Viewer → `reset()`, `file_view.load()`, show `"viewer"`, `default_app` sensitive, return. Switch to Text → `file_view.stop()` then today's text load; Text button disabled with tooltip `Too large or not UTF-8 for the text editor` when `read_text` would fail (check size ≤ `MAX_PREVIEW_BYTES` and UTF-8 in the background before enabling). Switch to Table → disabled with tooltip `Save your edits first` while `buffer.is_modified()`; on switch, re-load the viewer. `save`/`find` stay text-only (already guarded by `editing()` / visible child `"text"`). Reload button on a viewer page → `file_view.load()`. `position_text()` → `file_view.status_text()` on the viewer page. `dispose()` → `file_view.stop()`.
- [ ] **Step 5: Card for other files.** In `load()`'s error arm: `PreviewError::Binary` → title = `gio::content_type_get_description(&gio::content_type_guess(Some(&path), &[]).0)` + ` · ` + `format_size(len)`, message `oxishell can't show this file: it is binary or uses an encoding other than UTF-8.`, Retry hidden, new card button `Open with Default App` (`card-default-app`, `suggested-action`) visible and wired like `default_app`; `TooLarge` keeps its message and also shows that button. Other errors unchanged.
- [ ] **Step 6: Zoom keys.** In `App::run_action` for `"zoom-in" | "zoom-out" | "zoom-reset"`: `if editor::zoom_shown(self, action) { return; }` before the font change.
- [ ] **Step 7: Run** `cargo test --lib --bins` → PASS; clippy clean; `cargo fmt`.

### Task 5: GUI tests (Linux, Xvfb)

**Files:** Modify: `tests/interactions.rs`

- [ ] **Step 1: Write** `file_viewers_show_images_tables_and_reload_from_disk` using `Harness`, `h.app.new_workspace`, and `oxishell` open-file entry used by `project_file_links_open_an_editor_tab_at_the_location` (open via the explorer `Enter` path as in `project_explorer_browses_and_previews…`). Fixtures written by the test: a 40×20 PNG (via `gdk::MemoryTexture::save_to_png_bytes`), `sales.csv` (header + 3 rows, `;`-separated, cp1252 `é`), `report.xlsx` (via `rust_xlsxwriter`, sheets "Summary" and "Notes"), `brochure.pdf` (`b"%PDF-1.4\n\0"`). Assertions:
  - PNG → `image-view` mapped; `image-zoom-label` = `Fit · 100%`-style text not containing `%` only when zoomed; `image-actual` click → label `100%`; Ctrl+= via `xdo key ctrl+equal` with focus in the viewer → `150%`.
  - CSV → `table-view` mapped with 3 rows and header `["date", …]`; `é` shown; append a row with `std::fs::write` → within 3 s 4 rows and `viewer-chip` visible with `Reloaded from disk`; write a half file then the full file within 100 ms → no status page shown (Review Focus 1).
  - CSV Text mode → `csv-mode-text` click shows `editor-text` with the file text; type a character → `csv-mode-table` insensitive (Review Focus 5); save → enabled again.
  - XLSX → `sheet-tabs` has 2 buttons; clicking `sheet-1` shows the Notes header.
  - PDF → status card with `card-default-app` visible and label containing `binary`.
  - Delete `sales.csv` → status `This file no longer exists.`; recreate → table returns (Review Focus 4).
  - Save a screenshot via `screenshot(&h.app.window, "file-viewers-…")` at each view.
- [ ] **Step 2: Run** `dbus-run-session -- xvfb-run -a cargo test --test interactions file_viewers -- --test-threads=1` → PASS. Then the existing `project_explorer_browses_and_previews_in_one_tab_with_workspace_local_state` still passes ("binary" message).

### Task 6: Docs and full checks

**Files:** Modify: `README.md` (features; "Keyboard shortcuts": zoom keys also zoom images, Ctrl on Linux / ⌘ on macOS), `docs/ARCHITECTURE.md` (viewers module + file_view), `docs/CONFIGURATION.md` only if anything configurable was added (none planned).

- [ ] **Step 1: Write docs.**
- [ ] **Step 2: Linux checks** — `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings`; `cargo test --lib --bins`; `dbus-run-session -- xvfb-run -a cargo test --test e2e --test interactions -- --test-threads=1` (known failing/stalling tests per memory "Xvfb GUI testing quirks": compare against HEAD before blaming the change).
- [ ] **Step 3: macOS compile check** — `PKG_CONFIG_ALLOW_CROSS=1 CARGO_TARGET_DIR=target/macos-check CC_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/cc AR_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/ar cargo clippy --target aarch64-apple-darwin --all-targets -- -D warnings`.
- [ ] **Step 4: Report** per platform what was verified; leave all changes uncommitted.
