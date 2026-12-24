//! What the project explorer lists and how it names things: folder listing,
//! order, chains of single folders, pinned parents, and creating and renaming
//! entries. GTK-free and the same on Linux and macOS.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    LinkedDirectory,
    File,
}

/// One row of the tree. A chain of folders that each hold only the next one is
/// one entry: `path` is the last folder, `name` reads `helm/atlas`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Kind,
    pub name: String,
}

/// Most folders joined into one row.
const MAX_CHAIN: usize = 32;
/// Most parents pinned at the top of the tree.
pub const MAX_PINNED: usize = 4;

/// Entries never shown: git's own folder and Finder's view settings.
pub fn is_hidden(name: &OsStr) -> bool {
    name == ".git" || name == ".DS_Store"
}

/// The entries of `dir`: folders first, then by [`natural_cmp`]. A chain of
/// single folders ends at a folder in `keep` (one that is open in the tree), so
/// a folder never moves out from under its open row.
pub fn list_dir(dir: &Path, keep: &HashSet<PathBuf>) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        if is_hidden(&item.file_name()) {
            continue;
        }
        let file_type = match item.file_type() {
            Ok(file_type) => file_type,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let mut path = item.path();
        let mut name = item.file_name().to_string_lossy().into_owned();
        let kind = if file_type.is_dir() {
            for _ in 0..MAX_CHAIN {
                let Some(next) = (!keep.contains(&path)).then(|| only_folder(&path)).flatten() else {
                    break;
                };
                name = format!("{name}/{}", next.to_string_lossy());
                path.push(next);
            }
            Kind::Directory
        } else if file_type.is_symlink() && path.is_dir() {
            Kind::LinkedDirectory
        } else {
            Kind::File
        };
        entries.push(Entry { path, kind, name });
    }
    entries.sort_by(|a, b| order((a.kind, &a.name), (b.kind, &b.name)));
    Ok(entries)
}

/// The name of the folder that is the only thing in `dir`.
fn only_folder(dir: &Path) -> Option<OsString> {
    let mut only = None;
    for item in std::fs::read_dir(dir).ok()? {
        let item = item.ok()?;
        if is_hidden(&item.file_name()) {
            continue;
        }
        if only.is_some() || !item.file_type().ok()?.is_dir() {
            return None;
        }
        only = Some(item.file_name());
    }
    only
}

/// Row order: folders (linked ones too) before files, then by name.
pub fn order(a: (Kind, &str), b: (Kind, &str)) -> Ordering {
    (a.0 == Kind::File).cmp(&(b.0 == Kind::File)).then_with(|| natural_cmp(a.1, b.1))
}

/// Compare names as people sort them: any case, `file2` before `file10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let number = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(d) = it.next_if(char::is_ascii_digit) {
                        digits.push(d);
                    }
                    digits.trim_start_matches('0').to_string()
                };
                let (m, n) = (number(&mut x), number(&mut y));
                let by_value = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if by_value != Ordering::Equal {
                    return by_value;
                }
            }
            (Some(p), Some(q)) => {
                let by_letter = p.to_lowercase().cmp(q.to_lowercase());
                if by_letter != Ordering::Equal {
                    return by_letter;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// The rows to pin above a tree of `count` rows of height `row`, scrolled to
/// `top`: the open folders holding the first row not covered by them, outermost
/// first. `chain(i)` is the row numbers of row `i`'s folders, then `i` itself.
pub fn pinned(top: f64, row: f64, count: usize, chain: impl Fn(usize) -> Vec<usize>) -> Vec<usize> {
    let mut pinned = Vec::new();
    if top <= 0.0 || row <= 0.0 {
        return pinned;
    }
    for slot in 0..MAX_PINNED {
        let y = top + slot as f64 * row;
        let below = (y / row).floor() as usize + 1;
        if below >= count {
            break;
        }
        match chain(below).get(slot) {
            Some(&folder) if folder != below && (folder as f64) * row < y => pinned.push(folder),
            _ => break,
        }
    }
    pinned
}

/// Why `name` cannot be used in `dir`. `nested` allows `a/b.txt`.
fn check_name(name: &str, nested: bool) -> Result<(), String> {
    if name.is_empty() {
        return Err("Type a name".into());
    }
    if name.contains('\0') || name.contains('\n') {
        return Err("A name can't contain line breaks".into());
    }
    if !nested && name.contains('/') {
        return Err("A name can't contain “/”".into());
    }
    let parts: Vec<_> = Path::new(name).components().collect();
    let plain = name.split('/').all(|part| !part.is_empty()) && parts.iter().all(|c| matches!(c, Component::Normal(_)));
    if !plain {
        return Err(format!("“{name}” is not a valid name"));
    }
    Ok(())
}

/// Why nothing called `name` can be made in `dir`, if so. `name` may hold new
/// folders (`api/users.rs`).
pub fn check_new(dir: &Path, name: &str) -> Result<(), String> {
    check_name(name, true)?;
    if std::fs::symlink_metadata(dir.join(name)).is_ok() {
        return Err(format!("“{name}” already exists"));
    }
    Ok(())
}

/// Why the entry at `path` cannot be called `name`, if so.
pub fn check_rename(path: &Path, name: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    check_name(name, false)?;
    let to = path.with_file_name(name);
    let there = match std::fs::symlink_metadata(&to) {
        Ok(there) if to != path => there,
        _ => return Ok(()),
    };
    // On a disk that ignores case (macOS), `a` → `A` finds the file itself. Two
    // hard links are one file too, but there the folder lists the new name.
    let itself = std::fs::symlink_metadata(path).is_ok_and(|from| (from.dev(), from.ino()) == (there.dev(), there.ino()))
        && !lists_exactly(path.parent(), name);
    if itself {
        Ok(())
    } else {
        Err(format!("“{name}” already exists"))
    }
}

/// Create an empty file or a folder called `name` in `dir`. Never touches
/// something that exists. Blocking.
pub fn create(dir: &Path, name: &str, folder: bool) -> Result<PathBuf, String> {
    check_new(dir, name)?;
    let path = dir.join(name);
    let failed = |err: io::Error| format!("Couldn't create “{name}”: {err}");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    if folder {
        std::fs::create_dir(&path).map_err(failed)?;
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(failed)?;
    }
    Ok(path)
}

/// Rename the entry at `path` to `name`, in the same folder. Never replaces
/// something else that has the name. Blocking.
pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    check_rename(path, name)?;
    let to = path.with_file_name(name);
    if to != path {
        std::fs::rename(path, &to).map_err(|err| format!("Couldn't rename: {err}"))?;
    }
    Ok(to)
}

/// `dir` has an entry spelled exactly `name`.
fn lists_exactly(dir: Option<&Path>, name: &str) -> bool {
    dir.and_then(|d| std::fs::read_dir(d).ok())
        .is_some_and(|items| items.flatten().any(|i| i.file_name() == *name))
}

/// Where `path` is after `from` became `to`; `None` if it is not in `from`.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// How an agent running in `cwd` is given `path`: `@src/main.rs`. Refused when
/// the name holds control characters, which a terminal would act on.
pub fn agent_reference(path: &Path, folder: bool, cwd: Option<&Path>) -> Result<String, String> {
    let shown = cwd
        .and_then(|dir| path.strip_prefix(dir).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .unwrap_or(path);
    let text = shown.to_str().filter(|s| !s.chars().any(char::is_control));
    let Some(text) = text else {
        return Err("This name has characters that can't be typed into a terminal".into());
    };
    let slash = if folder && !text.ends_with('/') { "/" } else { "" };
    if text.contains(char::is_whitespace) {
        if text.contains('"') {
            return Err("This name has both spaces and quotes, so an agent can't read it".into());
        }
        return Ok(format!("@\"{text}{slash}\""));
    }
    Ok(format!("@{text}{slash}"))
}

/// A tree of search results: the matching files and the folders holding them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Relative to the project root.
    pub path: PathBuf,
    pub name: String,
    pub folder: bool,
    pub children: Vec<Node>,
}

/// `hits` with their folders, in tree order. `files` is every project file,
/// sorted: a chain of single folders is one node here when it is one row there.
pub fn match_tree(files: &[PathBuf], hits: &[PathBuf]) -> Vec<Node> {
    build(files, Path::new(""), hits.iter().collect())
}

fn build(files: &[PathBuf], dir: &Path, hits: Vec<&PathBuf>) -> Vec<Node> {
    let mut folders: BTreeMap<OsString, Vec<&PathBuf>> = BTreeMap::new();
    let mut nodes = Vec::new();
    for hit in hits {
        let Ok(rest) = hit.strip_prefix(dir) else { continue };
        let mut parts = rest.components();
        let Some(first) = parts.next() else { continue };
        if parts.next().is_some() {
            folders.entry(first.as_os_str().to_owned()).or_default().push(hit);
        } else {
            nodes.push(Node {
                path: hit.clone(),
                name: first.as_os_str().to_string_lossy().into_owned(),
                folder: false,
                children: Vec::new(),
            });
        }
    }
    for (first, hits) in folders {
        let mut path = dir.join(&first);
        let mut name = first.to_string_lossy().into_owned();
        while let Some(next) = only_subfolder(files, &path) {
            name = format!("{name}/{}", next.to_string_lossy());
            path.push(next);
        }
        let children = build(files, &path, hits);
        nodes.push(Node {
            path,
            name,
            folder: true,
            children,
        });
    }
    let kind = |n: &Node| if n.folder { Kind::Directory } else { Kind::File };
    nodes.sort_by(|a, b| order((kind(a), &a.name), (kind(b), &b.name)));
    nodes
}

/// The folder every file under `dir` is in, one level down.
fn only_subfolder(files: &[PathBuf], dir: &Path) -> Option<OsString> {
    let start = files.partition_point(|f| f.as_path() < dir);
    let end = start + files[start..].partition_point(|f| f.starts_with(dir));
    let inside = files.get(start..end)?;
    let folder = |file: &PathBuf| {
        let mut parts = file.strip_prefix(dir).ok()?.components();
        let first = parts.next()?.as_os_str().to_owned();
        parts.next().map(|_| first)
    };
    let (first, last) = (folder(inside.first()?)?, folder(inside.last()?)?);
    (first == last).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("oxishell-filetree-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, rel: &str) -> &Self {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, rel).unwrap();
            self
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn names_sort_like_people_do() {
        let mut names = vec!["file10", "File2", "file1", "b", "A", "file02", "a"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["A", "a", "b", "file1", "File2", "file02", "file10"]);
    }

    #[test]
    fn folders_come_first_single_folder_chains_share_a_row_and_git_is_hidden() {
        let d = Dir::new("list");
        d.file("README.md")
            .file(".git/HEAD")
            .file("helm/atlas/Chart.yaml")
            .file("src/main.rs")
            .file("src/api/mod.rs")
            .file(".github/workflows/ci.yml");
        std::fs::create_dir(d.0.join("empty")).unwrap();
        let entries = list_dir(&d.0, &HashSet::new()).unwrap();
        assert_eq!(names(&entries), [".github/workflows", "empty", "helm/atlas", "src", "README.md"]);
        assert_eq!(entries[2].path, d.0.join("helm/atlas"));
        // An open `helm` keeps its own row.
        let open = HashSet::from([d.0.join("helm")]);
        assert_eq!(names(&list_dir(&d.0, &open).unwrap())[2], "helm");
    }

    #[test]
    fn a_linked_folder_is_never_joined_or_entered() {
        let d = Dir::new("link");
        std::fs::create_dir(d.0.join("holder")).unwrap();
        std::os::unix::fs::symlink(&d.0, d.0.join("holder/loop")).unwrap();
        let entries = list_dir(&d.0, &HashSet::new()).unwrap();
        assert_eq!(names(&entries), ["holder"]);
        assert_eq!(
            list_dir(&d.0.join("holder"), &HashSet::new()).unwrap()[0].kind,
            Kind::LinkedDirectory
        );
    }

    #[test]
    fn parents_of_the_top_row_are_pinned() {
        // 0 src/ · 1 api/ · 2 a · 3 b · 4 c · 5 main · 6 top
        let chain = |i: usize| match i {
            0 => vec![0],
            1 => vec![0, 1],
            2..=4 => vec![0, 1, i],
            5 => vec![0, 5],
            _ => vec![i],
        };
        let at = |top: f64| pinned(top, 24.0, 7, chain);
        assert!(at(0.0).is_empty());
        // `src` covers the first pixel of `api`, which is then pinned below it.
        assert_eq!(at(1.0), [0, 1]);
        assert_eq!(at(25.0), [0, 1]);
        assert_eq!(at(60.0), [0, 1]);
        // `api` ends: only `src` stays, then nothing.
        assert_eq!(at(24.0 * 3.0 + 1.0), [0]);
        assert!(at(24.0 * 5.0 + 1.0).is_empty());
        assert!(pinned(500.0, 24.0, 0, chain).is_empty());
    }

    #[test]
    fn creating_never_replaces_or_leaves_the_folder() {
        let d = Dir::new("create");
        d.file("a.txt");
        assert!(create(&d.0, "a.txt", false).unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read_to_string(d.0.join("a.txt")).unwrap(), "a.txt");
        for bad in ["", "..", "../b", "/etc/x", "a//b", "x/", "./x", "a\nb"] {
            assert!(create(&d.0, bad, false).is_err(), "{bad:?}");
        }
        assert_eq!(create(&d.0, "api/v1/users.rs", false).unwrap(), d.0.join("api/v1/users.rs"));
        assert!(create(&d.0, "docs", true).unwrap().is_dir());
    }

    #[test]
    fn renaming_never_replaces_another_file() {
        let d = Dir::new("rename");
        d.file("a.txt").file("b.txt");
        assert!(rename(&d.0.join("a.txt"), "b.txt").unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read_to_string(d.0.join("b.txt")).unwrap(), "b.txt");
        assert!(rename(&d.0.join("a.txt"), "sub/c.txt").is_err());
        // A second link to the same file is another entry.
        std::fs::hard_link(d.0.join("a.txt"), d.0.join("link")).unwrap();
        assert!(rename(&d.0.join("a.txt"), "link").is_err());
        assert_eq!(rename(&d.0.join("a.txt"), "A.txt").unwrap(), d.0.join("A.txt"));
        assert!(names(&list_dir(&d.0, &HashSet::new()).unwrap()).contains(&"A.txt"));
    }

    #[test]
    fn paths_follow_a_renamed_folder() {
        let m = |p: &str| moved(Path::new(p), Path::new("/r/old"), Path::new("/r/new"));
        assert_eq!(m("/r/old/x/y"), Some("/r/new/x/y".into()));
        assert_eq!(m("/r/old"), Some("/r/new".into()));
        assert_eq!(m("/r/older/x"), None);
    }

    #[test]
    fn agents_get_a_path_they_can_read_and_nothing_a_terminal_acts_on() {
        let r = |p: &str, folder| agent_reference(Path::new(p), folder, Some(Path::new("/repo")));
        assert_eq!(r("/repo/src/main.rs", false).unwrap(), "@src/main.rs");
        assert_eq!(r("/repo/src", true).unwrap(), "@src/");
        assert_eq!(r("/other/a.rs", false).unwrap(), "@/other/a.rs");
        assert_eq!(r("/repo/my notes.md", false).unwrap(), "@\"my notes.md\"");
        assert!(r("/repo/bad\rname", false).is_err());
        assert!(r("/repo/esc\u{1b}[A", false).is_err());
        assert!(r("/repo/a \"b\"", false).is_err());
    }

    #[test]
    fn results_keep_their_folders_and_join_only_real_chains() {
        let mut files: Vec<PathBuf> = [
            "helm/atlas/Chart.yaml",
            "src/api/users.rs",
            "src/main.rs",
            "users.md",
            "src-x/users.rs",
        ]
        .map(PathBuf::from)
        .to_vec();
        files.sort();
        let hits = [PathBuf::from("src/api/users.rs"), "users.md".into(), "helm/atlas/Chart.yaml".into()];
        fn flat(nodes: &[Node], depth: usize, out: &mut Vec<String>) {
            for n in nodes {
                out.push(format!("{}{}", " ".repeat(depth), n.name));
                flat(&n.children, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        flat(&match_tree(&files, &hits), 0, &mut out);
        assert_eq!(out, ["helm/atlas", " Chart.yaml", "src", " api", "  users.rs", "users.md"]);
    }
}
