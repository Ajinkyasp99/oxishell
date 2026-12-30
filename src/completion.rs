//! Names offered while typing in an editor tab: which ones match the letters
//! typed so far, in which order, and the words of a file.
//!
//! GTK-free: `ui::code_suggest` shows the list; [`crate::lsp`] finds the names
//! in Python, JavaScript and TypeScript.

use serde_json::Value;
use std::collections::HashSet;

/// Most names shown at once.
pub const MAX_SHOWN: usize = 200;
/// Shortest word of a file worth offering.
const MIN_WORD: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Function,
    Variable,
    Class,
    Keyword,
    Property,
    Module,
    /// A word of the file; what it stands for is not known.
    Word,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    /// What replaces the letters typed so far.
    pub insert: String,
    pub kind: Kind,
    /// The server's own order, as text.
    pub sort: String,
    /// The server's item, to ask for its details. Null for words.
    pub raw: Value,
}

/// How a name matches the typed letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Letters skipped, where it starts (not counting leading underscores),
    /// letters in another case. Less is better.
    pub score: (u32, u32, u32),
    /// The matching characters.
    pub at: Vec<usize>,
}

/// The typed letters in order, the first at the start of a word: `br` is in
/// `bytearray`, `se` in `__setattr__`, `rr` not in `array`.
pub fn matches(label: &str, typed: &str) -> Option<Match> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let (name, typed): (Vec<char>, Vec<char>) = (label.chars().collect(), typed.chars().collect());
    let Some(first) = typed.first() else {
        return Some(Match {
            score: (0, 0, 0),
            at: Vec::new(),
        });
    };
    let leading = name.iter().take_while(|c| **c == '_').count();
    let starts_word = |i: usize| {
        i == 0
            || name[i - 1] == '_'
            || name[i].is_uppercase() && (!name[i - 1].is_uppercase() || name.get(i + 1).is_some_and(|c| c.is_lowercase()))
    };
    let from = |start: usize| {
        let mut at = vec![start];
        for t in &typed[1..] {
            let next = at[at.len() - 1] + 1;
            at.push(next + name[next..].iter().position(|c| lower(*c) == lower(*t))?);
        }
        let skipped = at[at.len() - 1] - start + 1 - at.len();
        let other_case = at.iter().zip(&typed).filter(|(i, t)| name[**i] != **t).count();
        Some(Match {
            score: (skipped as u32, start.saturating_sub(leading) as u32, other_case as u32),
            at,
        })
    };
    (0..name.len())
        .filter(|i| lower(name[*i]) == lower(*first) && starts_word(*i))
        .filter_map(from)
        .min_by_key(|m| m.score)
}

/// The items to show for the typed letters, best first: before all, the name
/// typed in full, whatever the server's order. Nothing when that is the only one.
pub fn rank(items: &[Item], typed: &str) -> Vec<(usize, Match)> {
    let mut found: Vec<(usize, Match, String)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| Some((i, matches(&item.label, typed)?, item.label.to_lowercase())))
        .collect();
    if matches!(found.as_slice(), [(only, ..)] if items[*only].insert == typed) {
        return Vec::new();
    }
    let other = |i: usize| items[i].insert != typed;
    found.sort_by(|(a, m, la), (b, n, lb)| (other(*a), m.score, &items[*a].sort, la, a).cmp(&(other(*b), n.score, &items[*b].sort, lb, b)));
    found.truncate(MAX_SHOWN);
    found.into_iter().map(|(i, m, _)| (i, m)).collect()
}

/// TypeScript lists the half-typed word itself. Leave it out unless it is also
/// elsewhere in the text: `con` is no name, and must not come before `console`.
pub fn drop_echo(items: &mut Vec<Item>, typed: &str, text: &str, cursor: usize) {
    let echo = |i: &Item| i.kind == Kind::Word && i.insert == typed;
    if !items.iter().any(echo) {
        return;
    }
    let part = |c: char| in_word(c) || c == '$';
    // The word at the cursor is `typed`, unless it goes on after it.
    let own = usize::from(!text.chars().nth(cursor).is_some_and(part));
    let found = text.split(|c| !part(c)).filter(|w| *w == typed).count();
    if found <= own {
        items.retain(|i| !echo(i));
    }
}

/// Whether `c` belongs to a name. GtkSourceView's popup agrees, except on vowel
/// signs (Hindi, Thai): it ends a name there.
pub fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The words of a file, each once, without the one being typed at character
/// `cursor`.
pub fn words(text: &str, cursor: usize) -> Vec<Item> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |word: &str, start: usize, end: usize| {
        let typing = (start..=end).contains(&cursor);
        let number = word.starts_with(|c: char| c.is_numeric());
        if end - start >= MIN_WORD && !typing && !number && seen.insert(word.to_string()) {
            out.push(Item {
                label: word.into(),
                insert: word.into(),
                kind: Kind::Word,
                sort: String::new(),
                raw: Value::Null,
            });
        }
    };
    // The word's first byte and first character.
    let mut word: Option<(usize, usize)> = None;
    let mut count = 0;
    for (byte, c) in text.char_indices() {
        match word {
            None if in_word(c) => word = Some((byte, count)),
            Some((from, start)) if !in_word(c) => {
                add(&text[from..byte], start, count);
                word = None;
            }
            _ => {}
        }
        count += 1;
    }
    if let Some((from, start)) = word {
        add(&text[from..], start, count);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, sort: &str) -> Item {
        Item {
            label: label.into(),
            insert: label.into(),
            kind: Kind::Variable,
            sort: format!("{sort}.9999.{label}"),
            raw: Value::Null,
        }
    }

    fn ranked(items: &[Item], typed: &str) -> String {
        let found: Vec<&str> = rank(items, typed).iter().map(|(i, _)| items[*i].label.as_str()).collect();
        found.join(" ")
    }

    #[test]
    fn order_of_the_recording() {
        let mut names: Vec<Item> = "broken breakpoint BrokenPipeError bytearray BufferError BytesWarning BlockingIOError \
             BaseExceptionGroup value vars ValueError"
            .split_whitespace()
            .map(|n| item(n, "12"))
            .collect();
        names.push(item("break", "08"));
        assert_eq!(
            ranked(&names, "br"),
            "break breakpoint broken BrokenPipeError bytearray BufferError BytesWarning BlockingIOError BaseExceptionGroup"
        );
        assert_eq!(ranked(&names, "va"), "value vars ValueError");
        let members: Vec<Item> = "__str__ __sizeof__ __subclasshook__ __init_subclass__ __setattr__ __add__"
            .split_whitespace()
            .map(|n| item(n, "14"))
            .collect();
        assert_eq!(
            ranked(&members, "s"),
            "__setattr__ __sizeof__ __str__ __subclasshook__ __init_subclass__"
        );
        assert_eq!(ranked(&members, "se"), "__setattr__ __sizeof__");
    }

    #[test]
    fn letters_start_at_a_word() {
        assert_eq!(matches("array", "rr"), None);
        assert_eq!(matches("getItem", "gI").unwrap().at, [0, 3]);
        assert_eq!(matches("HTMLElement", "el").unwrap().at, [4, 5]);
        assert_eq!(matches("sub_set", "set").unwrap().at, [4, 5, 6], "closest letters, not the first");
        assert_eq!(matches("größe", "GRÖ").unwrap().at, [0, 1, 2]);
        assert_eq!(matches("a", "ab"), None);
        let names = [item("zeta", "02"), item("Alpha", "03"), item("beta", "03")];
        assert_eq!(ranked(&names, ""), "zeta Alpha beta");
    }

    #[test]
    fn a_finished_word_offers_nothing() {
        assert_eq!(ranked(&[item("value", "1")], "value"), "");
        assert_eq!(ranked(&[item("Value", "1")], "value"), "Value");
        assert_eq!(ranked(&[item("value", "1"), item("values", "1")], "value"), "value values");
    }

    #[test]
    fn a_finished_word_comes_first() {
        // Pyright sorts keywords before variables: Enter must not make `if` of `i`.
        let names = [item("if", "08"), item("in", "08"), item("i", "12"), item("id", "13")];
        assert_eq!(ranked(&names, "i"), "i if in id");
        // An optional property is labelled `title?`.
        let mut title = item("title?", "11");
        title.insert = "title".into();
        assert_eq!(ranked(&[title.clone()], "title"), "");
        assert_eq!(ranked(&[item("titles", "01"), title], "title"), "title? titles");
    }

    #[test]
    fn a_half_typed_word_is_no_suggestion() {
        let mut echo = item("con", "18");
        echo.kind = Kind::Word;
        let names = vec![item("console", "15"), echo];
        let left = |text: &str| {
            let mut items = names.clone();
            drop_echo(&mut items, "con", text, text.chars().count());
            ranked(&items, "con")
        };
        assert_eq!(left("é = 1;\ncon"), "console");
        assert_eq!(left("con = 1;\ncon"), "con console", "it is a word of the file");
    }

    #[test]
    fn a_long_list_is_cut() {
        let many: Vec<Item> = (0..1000).map(|n| item(&format!("name{n:04}"), "1")).collect();
        let found = rank(&many, "na");
        assert_eq!(found.len(), MAX_SHOWN);
        assert_eq!(found[0].0, 0);
    }

    #[test]
    fn words_of_a_file() {
        let labels = |text: &str, cursor: usize| words(text, cursor).into_iter().map(|w| w.label).collect::<Vec<_>>();
        assert_eq!(labels("let größe = ab + 123 + a_b + größe;", 0), ["größe", "a_b"]);
        assert_eq!(labels("fn main() { set }", 15), ["main"], "being typed");
        assert_eq!(labels("set(); set", 10), ["set"], "typed before");
        assert_eq!(labels("", 0), Vec::<String>::new());
        assert_eq!(words("main", 9)[0].kind, Kind::Word);
    }
}
