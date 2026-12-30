//! The language server protocol's plain parts: message framing, `file://`
//! addresses, UTF-16 columns, and turning results into [`Target`]s.

use super::{Hover, Target};
use crate::completion::{Item, Kind};
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Larger messages are refused: a server gone wrong must not fill the memory.
const MAX_MESSAGE: usize = 64 << 20;
/// Longest line kept for a list of results.
const MAX_LINE_CHARS: usize = 200;
const MAX_SIGNATURE_LINES: usize = 12;
const MAX_DOC_CHARS: usize = 1200;

/// Read one message; None at the end of the stream.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Value>> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.take(8192).read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                len = value.trim().parse().ok();
            }
        }
    }
    let len = len.ok_or_else(|| bad("message without a length"))?;
    if len > MAX_MESSAGE {
        return Err(bad("message too large"));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| bad(&e.to_string()))
}

pub fn write_message(w: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(w, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    w.flush()
}

pub fn uri_of(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// The path of a `file://` address; None for anything else.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let raw = rest.strip_prefix("localhost").unwrap_or(rest).as_bytes();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match (raw[i], raw.get(i + 1).copied().and_then(hex), raw.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(a), Some(b)) => {
                out.push(a << 4 | b);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    let path = PathBuf::from(std::ffi::OsString::from_vec(out));
    path.is_absolute().then_some(path)
}

/// Characters before a column → UTF-16 units before it.
pub fn to_utf16(line: &str, chars: usize) -> usize {
    line.chars().take(chars).map(char::len_utf16).sum()
}

/// UTF-16 units → characters. Past the end is the end.
pub fn from_utf16(line: &str, units: usize) -> usize {
    let mut seen = 0;
    line.chars()
        .take_while(|c| {
            seen += c.len_utf16();
            seen <= units
        })
        .count()
}

/// The targets of a definition or references result (`Location`,
/// `Location[]` or `LocationLink[]`). `text_of` reads a file as the editor
/// sees it. Files that can't be read and lines past the end are left out.
pub fn locations(result: &Value, mut text_of: impl FnMut(&Path) -> Option<String>) -> Vec<Target> {
    let one = [result.clone()];
    let list: &[Value] = match result {
        Value::Array(list) => list,
        Value::Object(_) => &one,
        _ => return Vec::new(),
    };
    let mut texts: std::collections::HashMap<PathBuf, Option<String>> = Default::default();
    let mut out: Vec<Target> = Vec::new();
    for item in list {
        let uri = item.get("targetUri").or_else(|| item.get("uri")).and_then(Value::as_str);
        let range = item.get("targetSelectionRange").or_else(|| item.get("range"));
        let (Some(path), Some(range)) = (uri.and_then(path_of), range) else {
            continue;
        };
        let at = |end: &str, key: &str| range[end][key].as_u64().unwrap_or(0) as usize;
        let text = texts.entry(path.clone()).or_insert_with(|| text_of(&path));
        let Some(text) = text else { continue };
        let line_no = at("start", "line");
        let line = match text.split('\n').nth(line_no) {
            Some(line) => line.trim_end_matches('\r'),
            None => continue,
        };
        let col = from_utf16(line, at("start", "character"));
        let end = if at("end", "line") == line_no {
            from_utf16(line, at("end", "character")).max(col)
        } else {
            col
        };
        let target = Target {
            path,
            line: line_no as u32 + 1,
            col: col as u32 + 1,
            end_col: end as u32 + 1,
            text: line.trim().chars().take(MAX_LINE_CHARS).collect(),
        };
        if !out.contains(&target) {
            out.push(target);
        }
    }
    out
}

/// Drop results nobody wants to choose between: type stubs when the real file
/// is there, and `module.exports = { name }` beside `name` itself.
pub fn tidy(mut targets: Vec<Target>) -> Vec<Target> {
    let mut keep_if_any = |keep: &dyn Fn(&Target) -> bool| {
        if targets.iter().any(keep) {
            targets.retain(|t| keep(t));
        }
    };
    keep_if_any(&|t| t.path.extension().is_none_or(|e| e != "pyi"));
    keep_if_any(&|t| !is_export(t));
    targets
}

/// A line that only passes the name on: `module.exports = …`, `exports.x = x`,
/// or a bare `name,` inside a longer export list.
fn is_export(t: &Target) -> bool {
    let len = t.end_col.saturating_sub(t.col) as usize;
    let bare = t.text.strip_suffix(',').unwrap_or(&t.text);
    let js = super::lang_of(&t.path).is_some_and(|(l, _)| l == super::Lang::TypeScript);
    js && (t.text.starts_with("module.exports") || t.text.starts_with("exports.") || (len > 0 && bare.chars().count() == len))
}

/// The hover text: the first code block is the signature, the rest the
/// documentation as plain text.
pub fn hover(result: &Value) -> Option<Hover> {
    let part = |v: &Value| match v {
        Value::String(s) => s.clone(),
        v => {
            let value = v["value"].as_str().unwrap_or("");
            match v["language"].as_str() {
                Some(lang) => format!("```{lang}\n{value}\n```"),
                None => value.to_string(),
            }
        }
    };
    let text = match result.get("contents")? {
        Value::Array(parts) => parts.iter().map(part).collect::<Vec<_>>().join("\n"),
        v => part(v),
    };
    let (mut signature, mut docs) = (Vec::new(), Vec::new());
    let (mut in_code, mut blocks) = (false, 0);
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            blocks += in_code as usize;
        } else if in_code && blocks == 1 {
            signature.push(line.trim_end());
        } else if line.trim() != "---" {
            docs.push(plain(line.trim_end(), in_code));
        }
    }
    if signature.len() > MAX_SIGNATURE_LINES {
        signature.truncate(MAX_SIGNATURE_LINES);
        signature.push("…");
    }
    let mut docs = docs.join("\n").trim().to_string();
    while docs.contains("\n\n\n") {
        docs = docs.replace("\n\n\n", "\n\n");
    }
    if docs.chars().count() > MAX_DOC_CHARS {
        docs = docs.chars().take(MAX_DOC_CHARS).collect::<String>().trim_end().to_string() + "…";
    }
    let hover = Hover {
        signature: signature.join("\n").trim().to_string(),
        docs,
    };
    (hover != Hover::default()).then_some(hover)
}

/// The names of a completion result, and whether they are all there are (else
/// more letters need another question). `word_start` is where the typed name
/// begins, in UTF-16 units. Left out: names that need an import, templates, and
/// names that would rewrite text before the word.
pub fn completion(result: &Value, word_start: usize) -> (Vec<Item>, bool) {
    let list = result.as_array().or_else(|| result["items"].as_array());
    let item = |v: &Value| {
        let label = v["label"].as_str()?;
        let edit = &v["textEdit"];
        let range = edit.get("range").or_else(|| edit.get("insert"));
        let start = range.and_then(|r| r["start"]["character"].as_u64());
        let imports = v["additionalTextEdits"].as_array().is_some_and(|e| !e.is_empty());
        if imports || v["insertTextFormat"] == 2 || start.is_some_and(|s| (s as usize) < word_start) {
            return None;
        }
        let insert = edit["newText"].as_str().or_else(|| v["insertText"].as_str());
        Some(Item {
            label: label.into(),
            insert: insert.unwrap_or(label).into(),
            kind: match v["kind"].as_u64() {
                Some(2..=4) => Kind::Function,
                Some(7 | 8 | 13 | 22 | 25) => Kind::Class,
                Some(14) => Kind::Keyword,
                Some(5 | 10 | 20) => Kind::Property,
                Some(9 | 17 | 19) => Kind::Module,
                Some(1) => Kind::Word,
                _ => Kind::Variable,
            },
            sort: v["sortText"].as_str().unwrap_or(label).into(),
            raw: v.clone(),
        })
    };
    let items = list.into_iter().flatten().filter_map(item).collect();
    (items, result["isIncomplete"] != true)
}

/// Signature and documentation of a resolved completion item.
pub fn details(item: &Value) -> Option<Hover> {
    let docs = item.get("documentation").cloned().unwrap_or("".into());
    match item["detail"].as_str().filter(|d| !d.is_empty()) {
        Some(signature) => {
            let signature = serde_json::json!({"language": "", "value": signature});
            hover(&serde_json::json!({"contents": [signature, docs]}))
        }
        None => hover(&serde_json::json!({ "contents": docs })),
    }
}

/// Markdown marks removed from one line, except in code.
fn plain(line: &str, code: bool) -> String {
    if code {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line
        .replace("**", "")
        .replace("&nbsp;", " ")
        .chars()
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {}
            '\\' if chars.peek().is_some_and(|n| n.is_ascii_punctuation()) => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_round_trip_and_garbage_is_refused() {
        let mut buf = Vec::new();
        write_message(&mut buf, &json!({"id": 1, "x": "é😀"})).unwrap();
        write_message(&mut buf, &json!({"id": 2})).unwrap();
        let mut r = io::Cursor::new(buf);
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({"id": 1, "x": "é😀"})));
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({"id": 2})));
        assert_eq!(read_message(&mut r).unwrap(), None);
        for bad in [
            "\r\n",
            "Content-Length: x\r\n\r\n",
            "Content-Length: 99999999999\r\n\r\n",
            "Content-Length: 3\r\n\r\n{a}",
        ] {
            assert!(read_message(&mut io::Cursor::new(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn file_addresses_round_trip() {
        let p = Path::new("/home/a b/100%/é#?.py");
        assert_eq!(uri_of(p), "file:///home/a%20b/100%25/%C3%A9%23%3F.py");
        assert_eq!(path_of(&uri_of(p)).as_deref(), Some(p));
        // Servers may escape more, or less, than we do.
        assert_eq!(path_of("file:///a/%5Bid%5D/(x).ts"), Some("/a/[id]/(x).ts".into()));
        assert_eq!(path_of("file:///a/50%"), Some("/a/50%".into()));
        assert_eq!(path_of("untitled:x"), None);
    }

    #[test]
    fn columns_convert_between_characters_and_utf16() {
        let line = "é😀x";
        assert_eq!([0, 1, 2, 3, 9].map(|c| to_utf16(line, c)), [0, 1, 3, 4, 4]);
        assert_eq!([0, 1, 3, 4, 99].map(|u| from_utf16(line, u)), [0, 1, 2, 3, 3]);
    }

    fn range(l: u32, a: u32, b: u32) -> Value {
        json!({"start": {"line": l, "character": a}, "end": {"line": l, "character": b}})
    }

    #[test]
    fn every_result_shape_becomes_targets() {
        let text = |p: &Path| (p != Path::new("/gone.py")).then(|| "x = 1\r\n  '😀'; def go():\r\n".to_string());
        let want = Target {
            path: "/a.py".into(),
            line: 2,
            col: 12,
            end_col: 14,
            text: "'😀'; def go():".into(),
        };
        let single = json!({"uri": "file:///a.py", "range": range(1, 12, 14)});
        let link = json!({"targetUri": "file:///a.py", "targetRange": range(1, 0, 20), "targetSelectionRange": range(1, 12, 14)});
        let both = json!([single.clone(), link]);
        for result in [single, both] {
            assert_eq!(locations(&result, text), std::slice::from_ref(&want), "the same place once");
        }
        assert!(locations(&Value::Null, text).is_empty());
        // A missing file, and a line past the end of a file that got shorter.
        let gone = json!([{"uri": "file:///gone.py", "range": range(0, 0, 1)}, {"uri": "file:///a.py", "range": range(90, 0, 1)}]);
        assert!(locations(&gone, text).is_empty());
    }

    fn target(path: &str, col: u32, end_col: u32, text: &str) -> Target {
        Target {
            path: path.into(),
            line: 1,
            col,
            end_col,
            text: text.into(),
        }
    }

    #[test]
    fn stubs_and_export_lists_step_aside() {
        let stub = target("/t/os.pyi", 5, 11, "def getenv(key: str): ...");
        let real = target("/usr/lib/os.py", 5, 11, "def getenv(key, default=None):");
        assert_eq!(tidy(vec![stub.clone(), real.clone()]), [real]);
        assert_eq!(tidy(vec![stub.clone()]), [stub], "a stub is better than nothing");
        let func = target("/c.js", 10, 15, "function other() {}");
        for text in ["module.exports = { other };", "exports.other = other;", "other,", "other"] {
            let export = target("/c.js", 3, 8, text);
            assert_eq!(tidy(vec![export.clone(), func.clone()]), std::slice::from_ref(&func), "{text}");
            assert_eq!(tidy(vec![export.clone()]), [export]);
        }
        let two = vec![func.clone(), target("/d.js", 10, 15, "function other() {}")];
        assert_eq!(tidy(two.clone()), two, "real choices stay");
    }

    #[test]
    fn every_completion_shape() {
        use crate::completion::Kind;
        assert_eq!(completion(&Value::Null, 0), (vec![], true));
        let edit = |a: u32, extra: Value| {
            let mut item = json!({"label": "é", "kind": 6, "textEdit": {"newText": "é()", "range": range(0, a, 9)}});
            item.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            item
        };
        let (items, all) = completion(
            &json!({"isIncomplete": true, "items": [
                {"label": "save", "kind": 2, "sortText": "09"},
                {"label": "Item?", "kind": 7, "insertText": "Item"},
                edit(4, json!({})),
                edit(3, json!({})),
                edit(4, json!({"additionalTextEdits": [{"newText": "import x", "range": range(0, 0, 0)}]})),
                edit(4, json!({"insertTextFormat": 2})),
                {"label": "both", "textEdit": {"newText": "both", "insert": range(0, 4, 5), "replace": range(0, 4, 9)}},
                {"label": "before", "textEdit": {"newText": "x", "insert": range(0, 1, 5), "replace": range(0, 1, 9)}},
                {"kind": 3},
            ]}),
            4,
        );
        assert!(!all);
        let short: Vec<_> = items
            .iter()
            .map(|i| (i.label.as_str(), i.insert.as_str(), i.kind, i.sort.as_str()))
            .collect();
        assert_eq!(
            short,
            [
                ("save", "save", Kind::Function, "09"),
                ("Item?", "Item", Kind::Class, "Item?"),
                ("é", "é()", Kind::Variable, "é"),
                ("both", "both", Kind::Variable, "both"),
            ]
        );
        assert_eq!(items[0].raw["sortText"], "09");
        // A bare list is complete.
        let (items, all) = completion(
            &json!([{"label": "if", "kind": 14}, {"label": "os", "kind": 9}, {"label": "w", "kind": 1}]),
            0,
        );
        assert!(all);
        assert_eq!(
            items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            [Kind::Keyword, Kind::Module, Kind::Word]
        );
    }

    #[test]
    fn details_of_a_suggestion() {
        let pyright = json!({"label": "x", "documentation": {"kind": "markdown", "value": "```python\nx: int\n```\n---\nAn `x`."}});
        let h = details(&pyright).unwrap();
        assert_eq!((h.signature.as_str(), h.docs.as_str()), ("x: int", "An x."));
        let typescript = json!({"detail": "(property) length: number", "documentation": "The length."});
        let h = details(&typescript).unwrap();
        assert_eq!(
            (h.signature.as_str(), h.docs.as_str()),
            ("(property) length: number", "The length.")
        );
        assert_eq!(details(&json!({"label": "x"})), None);
    }

    #[test]
    fn hover_splits_signature_and_documentation() {
        let py = json!({"contents": {"kind": "markdown", "value": "```python\n(method) def save() -> int\n```\n---\nSave **it** in `db`\\_x.\n\n\n\nTwice."}});
        let h = hover(&py).unwrap();
        assert_eq!(h.signature, "(method) def save() -> int");
        assert_eq!(h.docs, "Save it in db_x.\n\nTwice.");
        let old = json!({"contents": [{"language": "typescript", "value": "function a(): void"}, "Docs."]});
        assert_eq!(hover(&old).unwrap().docs, "Docs.");
        assert_eq!(hover(&json!({"contents": ""})), None);
        assert_eq!(hover(&Value::Null), None);
        let long = json!({"contents": format!("```ts\n{}```\n{}", "a\n".repeat(50), "é".repeat(5000))});
        let h = hover(&long).unwrap();
        assert_eq!(h.signature.lines().count(), MAX_SIGNATURE_LINES + 1);
        assert_eq!(h.docs.chars().count(), MAX_DOC_CHARS + 1);
    }
}
