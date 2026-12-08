//! Find files in a project by name or by what they contain, for the project
//! explorer's "Find files" box. GTK-free and the same on Linux and macOS:
//! only `git` (when the project is a repository) and `std::fs`.
//!
//! In a repository the files are what `git ls-files` lists (tracked, plus
//! untracked ones that are not ignored), so build output such as `target/`
//! stays out. Elsewhere the folder is walked, skipping [`SKIP_DIRS`] and
//! hidden folders. Everything is bounded: [`MAX_FILES`] files, files over
//! [`MAX_FILE_BYTES`] and binary files are not searched, and at most
//! [`MAX_HITS`] results come back.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Most files listed for one project.
pub const MAX_FILES: usize = 50_000;
/// Most results of one search.
pub const MAX_HITS: usize = 200;
/// Larger files are not searched for text (the editor's limit too).
pub const MAX_FILE_BYTES: u64 = 1 << 20;
/// Folders never walked outside a repository.
pub const SKIP_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__"];
/// Longest line text kept for a result.
const MAX_LINE_CHARS: usize = 200;

/// One line that contains the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentHit {
    /// Relative to the project root.
    pub path: PathBuf,
    /// 1-based.
    pub line: u32,
    /// The line, trimmed and cut to [`MAX_LINE_CHARS`].
    pub text: String,
}

/// The project's files, relative to `root`, in a stable order.
pub fn project_files(root: &Path) -> Vec<PathBuf> {
    let mut files = git_files(root).unwrap_or_else(|| walk(root));
    files.truncate(MAX_FILES);
    files
}

fn git_files(root: &Path) -> Option<Vec<PathBuf>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let mut files: Vec<PathBuf> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
        // Deleted but still tracked files are listed too.
        .filter(|p| root.join(p).is_file())
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(rel) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else { continue };
            let path = rel.join(&name);
            if kind.is_dir() {
                if !name_s.starts_with('.') && !SKIP_DIRS.contains(&name_s.as_ref()) {
                    dirs.push(path);
                }
            } else if kind.is_file() {
                files.push(path);
                if files.len() >= MAX_FILES {
                    return files;
                }
            }
        }
    }
    files.sort();
    files
}

/// Files whose name contains `query` (any case): names that start with it
/// first, then shorter paths.
pub fn find_names(files: &[PathBuf], query: &str) -> Vec<PathBuf> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(bool, usize, &PathBuf)> = files
        .iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().to_lowercase();
            name.contains(&q).then(|| (!name.starts_with(&q), p.as_os_str().len(), p))
        })
        .collect();
    hits.sort();
    hits.into_iter().take(MAX_HITS).map(|(_, _, p)| p.clone()).collect()
}

/// Lines of text files under `root` that contain `query` (any case).
pub fn find_contents(root: &Path, files: &[PathBuf], query: &str) -> Vec<ContentHit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    if q.is_empty() {
        return hits;
    }
    for rel in files {
        let Some(text) = read_text(&root.join(rel)) else { continue };
        for (n, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&q) {
                hits.push(ContentHit {
                    path: rel.clone(),
                    line: n as u32 + 1,
                    text: line.trim().chars().take(MAX_LINE_CHARS).collect(),
                });
                if hits.len() >= MAX_HITS {
                    return hits;
                }
            }
        }
    }
    hits
}

/// A file's text, unless it is too large or looks binary (a NUL byte).
fn read_text(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Byte range of the first match of `query` (any case) in `text`, for
/// marking it; `None` when case folding changes the text's length.
pub fn match_range(text: &str, query: &str) -> Option<(usize, usize)> {
    let q = query.trim().to_lowercase();
    let lower = text.to_lowercase();
    if q.is_empty() || lower.len() != text.len() {
        return None;
    }
    let at = lower.find(&q)?;
    Some((at, at + q.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxishell-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in [
            ("src/main.rs", "fn main() {\n    println!(\"Hello\");\n}\n"),
            ("src/ui/tabs.rs", "// Tab bar\npub struct TabBar;\n"),
            ("README.md", "# Hello world\n"),
            ("node_modules/pkg/index.js", "hello from a dependency\n"),
            (".hidden/secret.txt", "hello\n"),
        ] {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        std::fs::write(dir.join("logo.png"), b"\x89PNG\0\0hello").unwrap();
        dir
    }

    #[test]
    fn outside_a_repository_the_walk_skips_dependencies_and_hidden_folders() {
        let dir = project("walk");
        let files = walk(&dir);
        let names: Vec<_> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["README.md", "logo.png", "src/main.rs", "src/ui/tabs.rs"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_match_any_case_with_prefix_matches_first() {
        let files: Vec<PathBuf> = ["src/ui/tabs.rs", "src/ui/tab_strip.rs", "docs/stable.md", "Cargo.toml"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let hits = find_names(&files, "TAB");
        assert_eq!(
            hits,
            [
                PathBuf::from("src/ui/tabs.rs"),
                PathBuf::from("src/ui/tab_strip.rs"),
                PathBuf::from("docs/stable.md")
            ]
        );
        assert!(find_names(&files, "  ").is_empty());
        assert!(find_names(&files, "zzz").is_empty());
    }

    #[test]
    fn contents_give_line_numbers_and_skip_binary_and_large_files() {
        let dir = project("contents");
        std::fs::write(dir.join("big.txt"), "hello\n".repeat((MAX_FILE_BYTES / 6 + 10) as usize)).unwrap();
        let files = walk(&dir);
        let hits = find_contents(&dir, &files, "hello");
        assert_eq!(
            hits,
            [
                ContentHit {
                    path: "README.md".into(),
                    line: 1,
                    text: "# Hello world".into()
                },
                ContentHit {
                    path: "src/main.rs".into(),
                    line: 2,
                    text: "println!(\"Hello\");".into()
                },
            ],
            "not the PNG, not the 1 MiB file, not node_modules"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn in_a_repository_ignored_files_stay_out() {
        let dir = project("git");
        let git = |args: &[&str]| Command::new("git").arg("-C").arg(&dir).args(args).output();
        if git(&["init", "-q"]).is_err() {
            eprintln!("skipped: no git");
            return;
        }
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        std::fs::create_dir_all(dir.join("build")).unwrap();
        std::fs::write(dir.join("build/out.txt"), "x").unwrap();
        let files = project_files(&dir);
        assert!(files.contains(&PathBuf::from("src/main.rs")));
        assert!(files.contains(&PathBuf::from(".hidden/secret.txt")), "git decides, not the walk");
        assert!(!files.iter().any(|p| p.starts_with("build")), "{files:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn match_range_finds_the_first_match_in_any_case() {
        assert_eq!(match_range("TabBar.rs", "bar"), Some((3, 6)));
        assert_eq!(match_range("main.rs", "zzz"), None);
        assert_eq!(match_range("x", ""), None);
    }
}
