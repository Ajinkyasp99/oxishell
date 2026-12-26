//! Go to definition, hover and uses, answered by language servers: Pyright for
//! Python, TypeScript's own server for JavaScript and TypeScript.
//!
//! GTK-free and blocking: `ui::code_nav` calls it from worker threads. Nothing
//! here runs, or is downloaded, until the user asks for a definition. The same
//! on Linux and macOS.

pub mod client;
pub mod install;
pub mod project;
pub mod service;
pub mod wire;

use std::path::Path;

/// A language with a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Python,
    TypeScript,
}

impl Lang {
    pub fn name(self) -> &'static str {
        match self {
            Lang::Python => "Python",
            Lang::TypeScript => "JavaScript and TypeScript",
        }
    }
}

/// The server for `path` and the language id it knows the file by.
pub fn lang_of(path: &Path) -> Option<(Lang, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "py" | "pyi" => (Lang::Python, "python"),
        "js" | "mjs" | "cjs" => (Lang::TypeScript, "javascript"),
        "jsx" => (Lang::TypeScript, "javascriptreact"),
        "ts" | "mts" | "cts" => (Lang::TypeScript, "typescript"),
        "tsx" => (Lang::TypeScript, "typescriptreact"),
        _ => return None,
    })
}

/// A place in a file. Lines and columns count from 1; columns are characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: std::path::PathBuf,
    pub line: u32,
    pub col: u32,
    /// Just after the name.
    pub end_col: u32,
    /// The line, trimmed, for lists.
    pub text: String,
}

/// What the hover box shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hover {
    pub signature: String,
    pub docs: String,
}

/// The name at character `col` of `line`, or ending there: its first character
/// and the one after its last. Numbers are not names.
pub fn name_at(line: &str, col: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let part = |i: usize| chars.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '$');
    let at = if part(col) { col } else { col.checked_sub(1).filter(|c| part(*c))? };
    let start = (0..=at).rev().take_while(|i| part(*i)).last()?;
    let end = (at..).take_while(|i| part(*i)).last()? + 1;
    (!chars[start].is_ascii_digit()).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_under_and_before_the_cursor() {
        let line = "é.get_device($x, 42)";
        for col in [2, 5, 11, 12] {
            assert_eq!(name_at(line, col), Some((2, 12)), "{col}");
        }
        assert_eq!(name_at(line, 0), Some((0, 1)));
        assert_eq!(name_at(line, 13), Some((13, 15)));
        for col in [16, 17, 18, 20, 99] {
            assert_eq!(name_at(line, col), None, "{col}");
        }
        assert_eq!(name_at("", 0), None);
    }

    #[test]
    fn languages_by_extension() {
        let id = |p: &str| lang_of(Path::new(p));
        assert_eq!(id("a/b.py"), Some((Lang::Python, "python")));
        assert_eq!(id("b.JS"), Some((Lang::TypeScript, "javascript")));
        assert_eq!(id("b.jsx"), Some((Lang::TypeScript, "javascriptreact")));
        assert_eq!(id("b.ts"), Some((Lang::TypeScript, "typescript")));
        assert_eq!(id("b.tsx"), Some((Lang::TypeScript, "typescriptreact")));
        for other in ["b.rs", "Makefile", ".py", "b"] {
            assert_eq!(id(other), None, "{other}");
        }
    }
}
