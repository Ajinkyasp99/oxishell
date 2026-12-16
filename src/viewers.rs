//! Read-only file viewers: which view a file gets, and the GTK-free reading
//! and parsing behind them (CSV/TSV and spreadsheets). The widgets are in
//! `ui::file_view`. Same on Linux and macOS: std I/O and pure-Rust crates.

use std::io::{self, Read};
use std::path::Path;

/// Images larger than this are not decoded.
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// CSV/TSV and spreadsheets larger than this are not parsed.
pub const MAX_TABLE_BYTES: u64 = 50 * 1024 * 1024;
/// Data rows kept per sheet; the rest are only counted.
pub const MAX_ROWS: usize = 10_000;

/// How a file opens in a file tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Image,
    Delimited,
    Workbook,
}

pub fn kind(path: &Path) -> Kind {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "tif" | "tiff" | "svg" | "webp" => Kind::Image,
        "csv" | "tsv" => Kind::Delimited,
        "xlsx" | "xlsm" | "xls" | "ods" => Kind::Workbook,
        _ => Kind::Text,
    }
}

/// One table: a CSV file, or one sheet of a workbook.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sheet {
    pub name: String,
    pub header: Vec<String>,
    /// At most `MAX_ROWS` data rows (the header not included).
    pub rows: Vec<Vec<String>>,
    /// Every data row in the file, kept or not.
    pub total_rows: usize,
}

pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom..]).0.into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        // What Excel on Windows writes when it does not write UTF-8.
        Err(_) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned(),
    }
}

pub fn delimiter_for(path: &Path, text: &str) -> u8 {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")) {
        return b'\t';
    }
    // European Excel writes "CSV" with semicolons.
    let first = text.lines().next().unwrap_or_default();
    if first.matches(';').count() > first.matches(',').count() {
        b';'
    } else {
        b','
    }
}

// GTK labels and tooltips use NUL-terminated strings.
fn display_text(value: &str) -> String {
    value.replace('\0', "�")
}

pub fn parse_delimited(text: &str, delimiter: u8) -> Sheet {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut sheet = Sheet::default();
    let mut header = true;
    for record in reader.records().map_while(Result::ok) {
        let cells = || record.iter().map(display_text).collect::<Vec<_>>();
        if std::mem::take(&mut header) {
            sheet.header = cells();
            continue;
        }
        sheet.total_rows += 1;
        if sheet.rows.len() < MAX_ROWS {
            sheet.rows.push(cells());
        }
    }
    sheet
}

pub fn parse_workbook(bytes: Vec<u8>) -> Result<Vec<Sheet>, String> {
    use calamine::Reader;
    let mut book = calamine::open_workbook_auto_from_rs(io::Cursor::new(bytes)).map_err(|e| display_text(&e.to_string()))?;
    let mut sheets = Vec::new();
    for name in book.sheet_names() {
        let range = book.worksheet_range(&name).map_err(|e| display_text(&e.to_string()))?;
        let mut sheet = Sheet {
            name: display_text(&name),
            ..Default::default()
        };
        let mut rows = range.rows();
        if let Some(first) = rows.find(|row| {
            row.iter().any(|cell| match cell {
                calamine::Data::Empty => false,
                calamine::Data::String(s) => !s.is_empty(),
                _ => true,
            })
        }) {
            sheet.header = first.iter().map(cell_text).collect();
        }
        for row in rows {
            sheet.total_rows += 1;
            if sheet.rows.len() < MAX_ROWS {
                sheet.rows.push(row.iter().map(cell_text).collect());
            }
        }
        sheets.push(sheet);
    }
    Ok(sheets)
}

/// A cell as the spreadsheet shows its value: `48210`, `2.5`, `2026-11-01`, `TRUE`, `#DIV/0!`.
fn cell_text(cell: &calamine::Data) -> String {
    use calamine::Data;
    match cell {
        Data::Int(n) => n.to_string(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => f.to_string(),
        Data::String(s) | Data::DurationIso(s) => display_text(s),
        Data::DateTimeIso(s) => iso_date_text(s),
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        // Avoid converting invalid serials outside the Excel date range.
        Data::DateTime(dt) if !(0.0..2_958_466.0).contains(&dt.as_f64()) => dt.as_f64().to_string(),
        Data::DateTime(dt) => {
            let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
            if (h, mi, s) == (0, 0, 0) {
                format!("{y:04}-{mo:02}-{d:02}")
            } else {
                format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
            }
        }
        Data::Error(e) => e.to_string(),
        Data::Empty => String::new(),
    }
}

// ODS supplies local timestamps as ISO strings. Preserve explicit time zones.
fn iso_date_text(value: &str) -> String {
    let Some((date, time)) = value.split_once('T') else {
        return display_text(value);
    };
    let Some(hm) = time.get(..5) else {
        return display_text(value);
    };
    if !time.bytes().all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.')) || hm.as_bytes()[2] != b':' {
        return display_text(value);
    }
    if time.bytes().all(|b| matches!(b, b'0' | b':' | b'.')) {
        display_text(date)
    } else {
        format!("{} {hm}", display_text(date))
    }
}

pub fn changed_rows(old: &Sheet, new: &Sheet) -> Vec<usize> {
    (0..new.rows.len()).filter(|&i| old.rows.get(i) != Some(&new.rows[i])).collect()
}

pub fn is_numeric(cell: &str) -> bool {
    let s = cell.trim();
    let s = s.strip_prefix(['+', '-', '−']).unwrap_or(s);
    let s = s.strip_prefix(['$', '€', '£', '¥', '₹']).unwrap_or(s);
    let s = s.strip_suffix('%').unwrap_or(s).replace(',', "");
    s.starts_with(|c: char| c.is_ascii_digit() || c == '.') && s.parse::<f64>().is_ok()
}

pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < KIB * KIB {
        format!("{:.0} KB", b / KIB)
    } else if b < KIB * KIB * KIB {
        format!("{:.1} MB", b / (KIB * KIB))
    } else {
        format!("{:.1} GB", b / (KIB * KIB * KIB))
    }
}

#[derive(Debug)]
pub enum ReadError {
    Missing,
    NotRegular,
    TooLarge(u64),
    Io(io::Error),
}

impl ReadError {
    pub fn message(&self) -> String {
        match self {
            Self::Missing => "This file no longer exists.".into(),
            Self::NotRegular => "Only regular files can be opened.".into(),
            Self::TooLarge(len) => format!("This file is too large to preview ({}).", format_size(*len)),
            Self::Io(err) => format!("Couldn't read file: {err}"),
        }
    }
}

pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, ReadError> {
    use std::os::unix::fs::OpenOptionsExt;
    let io_err = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound {
            ReadError::Missing
        } else {
            ReadError::Io(e)
        }
    };
    if !std::fs::metadata(path).map_err(io_err)?.is_file() {
        return Err(ReadError::NotRegular);
    }
    // Recheck the opened file: a path swapped for a FIFO must not block.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(io_err)?;
    let meta = file.metadata().map_err(io_err)?;
    if !meta.is_file() {
        return Err(ReadError::NotRegular);
    }
    if meta.len() > max {
        return Err(ReadError::TooLarge(meta.len()));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).map_err(io_err)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge(bytes.len() as u64));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_by_extension_ignores_case() {
        for name in ["photo.PNG", "a.jpeg", "b.svg", "c.webp", "d.tif", "e.gif", "f.bmp", "g.ico"] {
            assert_eq!(kind(Path::new(name)), Kind::Image, "{name}");
        }
        for name in ["data.csv", "x.TSV"] {
            assert_eq!(kind(Path::new(name)), Kind::Delimited, "{name}");
        }
        for name in ["r.xlsx", "r.xlsm", "r.xls", "r.ods"] {
            assert_eq!(kind(Path::new(name)), Kind::Workbook, "{name}");
        }
        for name in ["main.rs", "Makefile", "notes.txt", ".png"] {
            assert_eq!(kind(Path::new(name)), Kind::Text, "{name}");
        }
    }

    #[test]
    fn decodes_utf8_bom_utf16_and_cp1252() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFa,b"), "a,b");
        assert_eq!(decode_text("plain é".as_bytes()), "plain é");
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("é,1".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_text(&le), "é,1");
        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("é,1".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode_text(&be), "é,1");
        assert_eq!(decode_text(b"caf\xE9"), "café");
    }

    #[test]
    fn sniffs_semicolons_and_tabs() {
        assert_eq!(delimiter_for(Path::new("a.csv"), "a;b;c\n1;2;3"), b';');
        assert_eq!(delimiter_for(Path::new("a.csv"), "a,b;c"), b',');
        assert_eq!(delimiter_for(Path::new("a.csv"), ""), b',');
        assert_eq!(delimiter_for(Path::new("a.TSV"), "a,b"), b'\t');
    }

    #[test]
    fn parses_ragged_rows_and_quoted_newlines() {
        let sheet = parse_delimited("h1,h2\n1\n\"x\ny\",2,3\n", b',');
        assert_eq!(sheet.header, ["h1", "h2"]);
        assert_eq!(sheet.rows, vec![vec!["1".to_string()], vec!["x\ny".into(), "2".into(), "3".into()]]);
        assert_eq!(sheet.total_rows, 2);
    }

    #[test]
    fn table_strings_replace_embedded_nuls_for_gtk() {
        let sheet = parse_delimited("a\0b,c\nx,y\0z", b',');
        assert_eq!(sheet.header, ["a�b", "c"]);
        assert_eq!(sheet.rows[0], ["x", "y�z"]);
        assert_eq!(cell_text(&calamine::Data::String("x\0y".into())), "x�y");
    }

    #[test]
    fn iso_workbook_dates_match_excel_display() {
        let display = |value: &str| cell_text(&calamine::Data::DateTimeIso(value.into()));
        assert_eq!(display("2026-11-01T14:30:00"), "2026-11-01 14:30");
        assert_eq!(display("2026-11-01T00:00:00.000"), "2026-11-01");
        assert_eq!(display("2026-11-01"), "2026-11-01");
        assert_eq!(display("2026-11-01T14:30:00Z"), "2026-11-01T14:30:00Z");
    }

    #[test]
    fn empty_and_header_only_files() {
        assert_eq!(parse_delimited("", b','), Sheet::default());
        let sheet = parse_delimited("a,b\n", b',');
        assert_eq!(sheet.header, ["a", "b"]);
        assert!(sheet.rows.is_empty());
        assert_eq!(sheet.total_rows, 0);
    }

    #[test]
    fn caps_rows_and_counts_the_total() {
        let mut text = String::from("n,v\n");
        for i in 0..200_000 {
            text.push_str(&format!("{i},x\n"));
        }
        let sheet = parse_delimited(&text, b',');
        assert_eq!(sheet.rows.len(), MAX_ROWS);
        assert_eq!(sheet.total_rows, 200_000);
        assert_eq!(sheet.rows[9_999][0], "9999");
    }

    #[test]
    fn changed_rows_marks_new_and_edited() {
        let row = |s: &str| vec![s.to_string()];
        let old = Sheet {
            rows: vec![row("1"), row("2")],
            ..Default::default()
        };
        let new = Sheet {
            rows: vec![row("1"), row("X"), row("3")],
            ..Default::default()
        };
        assert_eq!(changed_rows(&old, &new), [1, 2]);
        assert!(changed_rows(&new, &new).is_empty());
    }

    #[test]
    fn numeric_cells() {
        for yes in ["12", "-3.5", "1,234.50", "$1,200", "12%", "+0.4%", "−2.1%", "1e3"] {
            assert!(is_numeric(yes), "{yes}");
        }
        for no in ["", "abc", "2026-11-01", "North", "$", "1.2.3", "-"] {
            assert!(!is_numeric(no), "{no}");
        }
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(421_888), "412 KB");
        assert_eq!(format_size(2_516_582), "2.4 MB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn workbook_sheets_values_dates_and_errors() {
        use rust_xlsxwriter::{ExcelDateTime, Format, Formula, Workbook};
        let mut book = Workbook::new();
        let summary = book.add_worksheet().set_name("Summary").unwrap();
        summary.write(0, 0, "Region").unwrap();
        summary.write(0, 1, "Revenue").unwrap();
        summary.write(0, 2, "Day").unwrap();
        summary.write(0, 3, "Ok").unwrap();
        summary.write(1, 0, "North").unwrap();
        summary.write(1, 1, 48210.0).unwrap();
        let day = ExcelDateTime::from_ymd(2026, 11, 1).unwrap();
        summary
            .write_datetime_with_format(1, 2, &day, &Format::new().set_num_format("yyyy-mm-dd"))
            .unwrap();
        summary.write(1, 3, true).unwrap();
        summary.write(2, 1, 2.5).unwrap();
        let timestamp = day.and_hms(14, 30, 0).unwrap();
        summary
            .write_datetime_with_format(2, 2, &timestamp, &Format::new().set_num_format("yyyy-mm-dd hh:mm"))
            .unwrap();
        summary.write_formula(2, 3, Formula::new("=1/0").set_result("#DIV/0!")).unwrap();
        let notes = book.add_worksheet().set_name("Notes").unwrap();
        notes.set_formula_result_default("");
        notes.write_formula(0, 0, "=A3").unwrap();
        notes.write(1, 0, "Item").unwrap();
        let bytes = book.save_to_buffer().unwrap();

        let sheets = parse_workbook(bytes).unwrap();
        assert_eq!(sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Summary", "Notes"]);
        assert_eq!(sheets[0].header, ["Region", "Revenue", "Day", "Ok"]);
        assert_eq!(sheets[0].rows[0], ["North", "48210", "2026-11-01", "TRUE"]);
        assert_eq!(sheets[0].rows[1], ["", "2.5", "2026-11-01 14:30", "#DIV/0!"]);
        assert_eq!(sheets[0].total_rows, 2);
        assert_eq!(sheets[1].header, ["Item"]);
        assert!(sheets[1].rows.is_empty());
    }

    #[test]
    fn corrupt_workbook_is_an_error() {
        assert!(parse_workbook(b"not a zip".to_vec()).is_err());
    }

    #[test]
    fn read_capped_reports_missing_and_too_large() {
        let dir = std::env::temp_dir().join(format!("oxishell-viewers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f.csv");
        std::fs::write(&file, b"0123456789").unwrap();
        assert_eq!(read_capped(&file, 10).unwrap(), b"0123456789");
        assert!(matches!(read_capped(&file, 9), Err(ReadError::TooLarge(10))));
        assert!(matches!(read_capped(&dir, 10), Err(ReadError::NotRegular)));
        let missing = read_capped(&dir.join("gone.csv"), 10).unwrap_err();
        assert!(matches!(missing, ReadError::Missing));
        assert_eq!(missing.message(), "This file no longer exists.");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
