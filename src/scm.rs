//! Git for the Source Control panel and diff tabs: status with branch
//! information, file contents at HEAD or in the index, and the write
//! commands (stage, unstage, discard, commit, push…).
//!
//! Everything runs the `git` CLI, the same on Linux and macOS. Functions
//! block: call them from `gio::spawn_blocking`. The parsers are pure.

use crate::gitfiles::Mark;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Which list of the panel an entry belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// Unmerged paths (conflicts).
    Merge,
    /// Changes in the index (to be committed).
    Staged,
    /// Changes in the working tree, untracked files included.
    Changes,
}

/// One row of the panel. A file staged and then edited again is two
/// entries, one in Staged and one in Changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Absolute path.
    pub path: PathBuf,
    /// Path relative to the repository's top level, `/`-separated.
    pub rel: String,
    /// For a rename or copy: where it came from.
    pub orig_rel: Option<String>,
    pub mark: Mark,
    pub group: Group,
    /// Mode of the file in the index (`100644`, `100755`…); empty if none.
    pub mode: String,
}

/// A repository's branch and changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Repo {
    pub top: PathBuf,
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// No commit yet.
    pub unborn: bool,
    pub entries: Vec<Entry>,
}

impl Repo {
    pub fn group(&self, g: Group) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.group == g)
    }

    /// Changed files, each counted once.
    pub fn change_count(&self) -> usize {
        let mut paths: Vec<&str> = self.entries.iter().map(|e| e.rel.as_str()).collect();
        paths.sort_unstable();
        paths.dedup();
        paths.len()
    }
}

/// Parse `git status --porcelain=v2 -z --branch` (paths relative to `top`).
pub fn parse_status_v2(top: &Path, out: &[u8]) -> Repo {
    let mut repo = Repo {
        top: top.to_path_buf(),
        ..Repo::default()
    };
    let text = String::from_utf8_lossy(out);
    let mut records = text.split('\0');
    let entry = |rel: &str, orig: Option<&str>, mark: Option<Mark>, group: Group, mode: &str| {
        mark.map(|mark| Entry {
            path: top.join(rel),
            rel: rel.to_string(),
            orig_rel: orig.map(str::to_string),
            mark,
            group,
            mode: if mode == "000000" { String::new() } else { mode.to_string() },
        })
    };
    while let Some(rec) = records.next() {
        let Some((kind, rest)) = rec.split_once(' ') else { continue };
        match kind {
            "#" => {
                if let Some(oid) = rest.strip_prefix("branch.oid ") {
                    repo.unborn = oid == "(initial)";
                } else if let Some(head) = rest.strip_prefix("branch.head ") {
                    repo.branch = (head != "(detached)").then(|| head.to_string());
                } else if let Some(up) = rest.strip_prefix("branch.upstream ") {
                    repo.upstream = Some(up.to_string());
                } else if let Some(ab) = rest.strip_prefix("branch.ab ") {
                    for n in ab.split(' ') {
                        if let Some(a) = n.strip_prefix('+') {
                            repo.ahead = a.parse().unwrap_or(0);
                        } else if let Some(b) = n.strip_prefix('-') {
                            repo.behind = b.parse().unwrap_or(0);
                        }
                    }
                }
            }
            "1" | "2" => {
                let fields = if kind == "1" { 8 } else { 9 };
                let f: Vec<&str> = rest.splitn(fields, ' ').collect();
                if f.len() < fields {
                    continue;
                }
                let (xy, mode, rel) = (f[0].as_bytes(), f[3], f[fields - 1]);
                let orig = if kind == "2" { records.next() } else { None };
                if xy.len() < 2 {
                    continue;
                }
                if xy[0] != b'.' {
                    repo.entries
                        .extend(entry(rel, orig, Mark::from_xy(xy[0], b'.'), Group::Staged, mode));
                }
                if xy[1] != b'.' {
                    repo.entries
                        .extend(entry(rel, orig, Mark::from_xy(b'.', xy[1]), Group::Changes, mode));
                }
            }
            "u" => {
                let f: Vec<&str> = rest.splitn(10, ' ').collect();
                if f.len() == 10 {
                    repo.entries.extend(entry(f[9], None, Some(Mark::Conflict), Group::Merge, f[5]));
                }
            }
            "?" => repo.entries.extend(entry(rest, None, Some(Mark::Untracked), Group::Changes, "")),
            _ => {}
        }
    }
    repo
}

/// A git command failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError {
    /// One short sentence for the panel.
    pub message: String,
    /// git's own output, for "Details".
    pub detail: String,
    /// git wanted a password or passphrase: offer to run it in a terminal.
    pub needs_terminal: bool,
}

impl GitError {
    fn new(message: impl Into<String>) -> GitError {
        GitError {
            message: message.into(),
            detail: String::new(),
            needs_terminal: false,
        }
    }
}

#[cfg(target_os = "macos")]
const NO_GIT: &str = "Git is not available. Install the Command Line Tools: xcode-select --install";
#[cfg(not(target_os = "macos"))]
const NO_GIT: &str = "Git is not available";

const NEEDS_TERMINAL: [&str; 5] = [
    "could not read Username",
    "could not read Password",
    "terminal prompts disabled",
    "Permission denied (publickey",
    "Authentication failed",
];

/// Turn git's stderr into a short message: `"<op> failed: <first line>"`.
pub fn classify_error(op: &str, stderr: &str) -> GitError {
    if stderr.contains("xcrun: error") || stderr.contains("No developer tools were found") {
        return GitError {
            detail: stderr.to_string(),
            ..GitError::new(NO_GIT)
        };
    }
    let first = stderr
        .lines()
        .map(|l| {
            let l = l.trim();
            ["fatal: ", "error: ", "remote: "]
                .iter()
                .fold(l, |l, p| l.strip_prefix(p).unwrap_or(l))
        })
        .find(|l| !l.is_empty() && !l.starts_with("hint:"));
    GitError {
        message: match first {
            Some(line) => format!("{op} failed: {line}"),
            None => format!("{op} failed"),
        },
        detail: stderr.to_string(),
        needs_terminal: NEEDS_TERMINAL.iter().any(|p| stderr.contains(p)),
    }
}

fn base(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    c
}

/// A command that only reads: never takes locks the user's git may want.
fn read_git(dir: &Path) -> Command {
    let mut c = base(dir);
    c.env("GIT_OPTIONAL_LOCKS", "0");
    c
}

fn write_git(dir: &Path) -> Command {
    base(dir)
}

/// Run `cmd`, optionally feeding `input`; a failure becomes a [`GitError`] for `op`.
fn run(mut cmd: Command, op: &str, input: Option<&[u8]>) -> Result<Output, GitError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|_| GitError::new(NO_GIT))?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(data).map_err(|e| GitError::new(format!("{op} failed: {e}")))?;
    }
    let out = child.wait_with_output().map_err(|e| GitError::new(format!("{op} failed: {e}")))?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(classify_error(op, &String::from_utf8_lossy(&out.stderr)))
    }
}

fn stdout_line(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string()
}

/// Branch and changes of the repository holding `dir`.
pub fn status(dir: &Path) -> Result<Repo, GitError> {
    let mut top = read_git(dir);
    top.args(["rev-parse", "--show-toplevel"]);
    let top = match run(top, "Status", None) {
        Ok(out) => PathBuf::from(stdout_line(&out)),
        Err(e) if e.message.starts_with("Git is not available") => return Err(e),
        Err(e) => {
            return Err(GitError {
                message: "Not a git repository".into(),
                ..e
            })
        }
    };
    let mut cmd = read_git(&top);
    cmd.args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"]);
    let out = run(cmd, "Status", None)?;
    Ok(parse_status_v2(&top, &out.stdout))
}

/// Where to read a file from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rev {
    Head,
    Index,
}

/// The text of `rel` at HEAD or in the index; `None` if it is not there
/// (a new file, or no commit yet).
pub fn show(top: &Path, rel: &str, rev: Rev) -> Result<Option<String>, GitError> {
    let spec = match rev {
        Rev::Head => format!("HEAD:{rel}"),
        Rev::Index => format!(":{rel}"),
    };
    let mut cmd = read_git(top);
    cmd.args(["show", "--no-textconv", &spec]);
    match run(cmd, "Show", None) {
        Ok(out) => {
            if out.stdout.contains(&0) {
                return Err(GitError::new("Binary file"));
            }
            String::from_utf8(out.stdout).map(Some).map_err(|_| GitError::new("Binary file"))
        }
        Err(e)
            if [
                "does not exist",
                "exists on disk, but not in",
                "invalid object name",
                "bad revision",
                "ambiguous argument",
            ]
            .iter()
            .any(|p| e.detail.contains(p)) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn with_paths(mut cmd: Command, args: &[&str], rels: &[&str]) -> Command {
    cmd.args(args).arg("--").args(rels);
    cmd
}

/// Stage files (new, changed or deleted).
pub fn stage(top: &Path, rels: &[&str]) -> Result<(), GitError> {
    run(with_paths(write_git(top), &["add", "-A"], rels), "Stage", None).map(drop)
}

/// Take files out of the index again, keeping the working tree.
pub fn unstage(r: &Repo, rels: &[&str]) -> Result<(), GitError> {
    let args: &[&str] = if r.unborn {
        &["rm", "--cached", "-r", "-q"]
    } else {
        &["restore", "--staged"]
    };
    run(with_paths(write_git(&r.top), args, rels), "Unstage", None).map(drop)
}

/// Throw away working-tree changes of tracked files. (Untracked files go to
/// the Trash through the UI.)
pub fn discard(top: &Path, tracked: &[&str]) -> Result<(), GitError> {
    run(with_paths(write_git(top), &["restore", "--worktree"], tracked), "Discard", None).map(drop)
}

/// Put exactly `text` in the index as `rel` (stage or unstage one block).
pub fn set_index_text(top: &Path, rel: &str, mode: &str, text: &str) -> Result<(), GitError> {
    let mut hash = write_git(top);
    hash.args(["hash-object", "-w", "--stdin", &format!("--path={rel}")]);
    let sha = stdout_line(&run(hash, "Stage", Some(text.as_bytes()))?);
    let mode = if mode.is_empty() { "100644" } else { mode };
    let mut update = write_git(top);
    update.args(["update-index", "--add", "--cacheinfo", &format!("{mode},{sha},{rel}")]);
    run(update, "Stage", None).map(drop)
}

/// Commit the index with `message` (amending with an empty message keeps
/// the last one); returns the new commit's short id.
pub fn commit(top: &Path, message: &str, amend: bool) -> Result<String, GitError> {
    let mut cmd = write_git(top);
    if amend && message.trim().is_empty() {
        // Amend keeping the last message.
        cmd.args(["commit", "-q", "--amend", "--no-edit"]);
        run(cmd, "Commit", None)?;
    } else {
        cmd.args(["commit", "-q", "-F", "-"]);
        if amend {
            cmd.arg("--amend");
        }
        run(cmd, "Commit", Some(message.as_bytes()))?;
    }
    let mut head = read_git(top);
    head.args(["rev-parse", "--short", "HEAD"]);
    Ok(stdout_line(&run(head, "Commit", None)?))
}

/// Talking to the upstream repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOp {
    Pull,
    Push,
    Fetch,
    /// Pull, then push.
    Sync,
}

/// What "Run in terminal" types for `op`.
pub fn command_line(op: RemoteOp) -> &'static str {
    match op {
        RemoteOp::Pull => "git pull",
        RemoteOp::Push => "git push",
        RemoteOp::Fetch => "git fetch",
        RemoteOp::Sync => "git pull && git push",
    }
}

pub fn remote(top: &Path, op: RemoteOp) -> Result<(), GitError> {
    let simple = |args: &[&str], name: &str| {
        let mut c = write_git(top);
        c.args(args);
        run(c, name, None).map(drop)
    };
    match op {
        RemoteOp::Pull => simple(&["pull"], "Pull"),
        RemoteOp::Fetch => simple(&["fetch"], "Fetch"),
        RemoteOp::Push => {
            let mut up = read_git(top);
            up.args(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
            if run(up, "Push", None).is_ok() {
                simple(&["push"], "Push")
            } else {
                simple(&["push", "-u", "origin", "HEAD"], "Push")
            }
        }
        RemoteOp::Sync => {
            remote(top, RemoteOp::Pull)?;
            remote(top, RemoteOp::Push)
        }
    }
}

/// Stash all changes, or pop the latest stash.
pub fn stash(top: &Path, pop: bool) -> Result<(), GitError> {
    let mut c = write_git(top);
    if pop {
        c.args(["stash", "pop"]);
    } else {
        c.args(["stash", "push"]);
    }
    run(c, "Stash", None).map(drop)
}

/// Undo the last commit, keeping its changes staged.
pub fn undo_last_commit(top: &Path) -> Result<(), GitError> {
    let mut c = write_git(top);
    c.args(["reset", "--soft", "HEAD~1"]);
    run(c, "Undo", None).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_headers_and_ahead_behind() {
        let r = parse_status_v2(
            Path::new("/r"),
            b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0",
        );
        assert_eq!(
            (r.branch.as_deref(), r.upstream.as_deref(), r.ahead, r.behind, r.unborn),
            (Some("main"), Some("origin/main"), 2, 1, false)
        );
    }

    #[test]
    fn unborn_and_detached() {
        assert!(parse_status_v2(Path::new("/r"), b"# branch.oid (initial)\0# branch.head main\0").unborn);
        assert_eq!(
            parse_status_v2(Path::new("/r"), b"# branch.oid abc\0# branch.head (detached)\0").branch,
            None
        );
    }

    #[test]
    fn a_file_both_staged_and_modified_is_in_both_groups() {
        let r = parse_status_v2(Path::new("/r"), b"1 MM N... 100644 100644 100644 a b src/x.rs\0");
        assert_eq!(r.group(Group::Staged).count(), 1);
        assert_eq!(r.group(Group::Changes).count(), 1);
        assert_eq!(r.change_count(), 1);
        assert_eq!(r.entries[0].path, Path::new("/r/src/x.rs"));
        assert_eq!(r.entries[0].mode, "100644");
    }

    #[test]
    fn renames_untracked_and_conflicts() {
        let out = b"2 R. N... 100644 100644 100644 a b R100 new name.rs\0old.rs\0? notes/\xc3\xa9t\xc3\xa9.md\0u UU N... 100644 100644 100644 100644 a b c both.rs\0! ignored.log\0";
        let r = parse_status_v2(Path::new("/r"), out);
        let ren = r.group(Group::Staged).next().unwrap();
        assert_eq!(
            (ren.rel.as_str(), ren.orig_rel.as_deref(), ren.mark),
            ("new name.rs", Some("old.rs"), Mark::Renamed)
        );
        let untracked = r.group(Group::Changes).next().unwrap();
        assert_eq!((untracked.rel.as_str(), untracked.mark), ("notes/été.md", Mark::Untracked));
        assert_eq!(r.group(Group::Merge).next().unwrap().mark, Mark::Conflict);
        assert_eq!(r.entries.len(), 3, "ignored files are not listed");
    }

    /// A throwaway repository on branch `main` under the temp folder.
    struct TempRepo {
        top: PathBuf,
    }

    impl TempRepo {
        fn new(name: &str) -> TempRepo {
            let top = std::env::temp_dir().join(format!("oxishell-scm-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&top);
            std::fs::create_dir_all(&top).unwrap();
            let t = TempRepo { top };
            t.git(&["init", "-q", "-b", "main"]);
            t.git(&["config", "user.name", "Test"]);
            t.git(&["config", "user.email", "test@example.invalid"]);
            t.git(&["config", "commit.gpgsign", "false"]);
            t
        }
        fn git(&self, args: &[&str]) -> String {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&self.top)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
        fn write(&self, rel: &str, text: &str) {
            let p = self.top.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.top.join(rel)).unwrap()
        }
        fn commit_all(&self, msg: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", msg]);
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.top);
        }
    }

    #[test]
    fn stage_unstage_discard_and_commit_round_trip() {
        let t = TempRepo::new("round");
        t.write("a.txt", "1\n");
        t.commit_all("init");
        t.write("a.txt", "2\n");
        t.write("b.txt", "new\n");
        stage(&t.top, &["a.txt", "b.txt"]).unwrap();
        let r = status(&t.top).unwrap();
        assert_eq!(r.group(Group::Staged).count(), 2);
        unstage(&r, &["b.txt"]).unwrap();
        assert_eq!(status(&t.top).unwrap().group(Group::Changes).next().unwrap().mark, Mark::Untracked);
        let sha = commit(&t.top, "Change a\n\nBody", false).unwrap();
        assert!(!sha.is_empty());
        assert_eq!(t.git(&["log", "-1", "--format=%B"]).trim(), "Change a\n\nBody");
        t.write("a.txt", "3\n");
        discard(&t.top, &["a.txt"]).unwrap();
        assert_eq!(t.read("a.txt"), "2\n");
    }

    #[test]
    fn amend_replaces_the_last_commit_message() {
        let t = TempRepo::new("amend");
        t.write("a.txt", "1\n");
        t.commit_all("first");
        commit(&t.top, "better", true).unwrap();
        assert_eq!(t.git(&["log", "--format=%s"]).trim(), "better");
    }

    #[test]
    fn amend_with_an_empty_message_keeps_the_old_one() {
        let t = TempRepo::new("amend-keep");
        t.write("a.txt", "1\n");
        t.commit_all("keep me");
        t.write("b.txt", "2\n");
        stage(&t.top, &["b.txt"]).unwrap();
        commit(&t.top, "  ", true).unwrap();
        assert_eq!(t.git(&["log", "--format=%s"]).trim(), "keep me");
        assert!(t.git(&["show", "--name-only", "--format="]).contains("b.txt"));
    }

    #[test]
    fn set_index_text_stages_exactly_that_text() {
        let t = TempRepo::new("index");
        t.write("a.txt", "1\n2\n");
        t.commit_all("init");
        t.write("a.txt", "1\nTWO\nthree\n");
        set_index_text(&t.top, "a.txt", "100644", "1\nTWO\n").unwrap();
        assert_eq!(show(&t.top, "a.txt", Rev::Index).unwrap().as_deref(), Some("1\nTWO\n"));
        assert_eq!(t.read("a.txt"), "1\nTWO\nthree\n", "working tree untouched");
    }

    #[test]
    fn unborn_head_stage_unstage_and_first_commit() {
        let t = TempRepo::new("unborn");
        t.write("a.txt", "x\n");
        assert!(status(&t.top).unwrap().unborn);
        assert_eq!(show(&t.top, "a.txt", Rev::Head).unwrap(), None);
        stage(&t.top, &["a.txt"]).unwrap();
        let r = status(&t.top).unwrap();
        unstage(&r, &["a.txt"]).unwrap();
        assert_eq!(status(&t.top).unwrap().group(Group::Staged).count(), 0);
        stage(&t.top, &["a.txt"]).unwrap();
        commit(&t.top, "first", false).unwrap();
        assert!(!status(&t.top).unwrap().unborn);
    }

    #[test]
    fn status_from_a_subfolder_with_spaces_and_unicode() {
        let t = TempRepo::new("sub dir é");
        t.write("src/ui/x y.rs", "1\n");
        t.commit_all("init");
        t.write("src/ui/x y.rs", "2\n");
        let r = status(&t.top.join("src/ui")).unwrap();
        assert_eq!(r.top, t.top.canonicalize().unwrap());
        assert_eq!(r.entries[0].rel, "src/ui/x y.rs");
        assert_eq!(show(&r.top, "src/ui/x y.rs", Rev::Head).unwrap().as_deref(), Some("1\n"));
    }

    #[test]
    fn binary_files_are_reported_not_decoded() {
        let t = TempRepo::new("binary");
        t.write("b.bin", "a\0b");
        t.commit_all("init");
        assert_eq!(show(&t.top, "b.bin", Rev::Head).unwrap_err().message, "Binary file");
    }

    #[test]
    fn not_a_repo_and_missing_git_are_errors_not_panics() {
        let dir = std::env::temp_dir().join(format!("oxishell-scm-norepo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(status(&dir).unwrap_err().message, "Not a git repository");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(classify_error("Status", "xcrun: error: invalid active developer path")
            .message
            .starts_with("Git is not available"));
    }

    #[test]
    fn auth_prompts_need_a_terminal() {
        let e = classify_error(
            "Push",
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled\n",
        );
        assert!(e.needs_terminal);
        assert!(e.message.starts_with("Push failed: could not read Username"), "{}", e.message);
        assert!(!classify_error("Push", "error: failed to push some refs\n").needs_terminal);
    }

    #[test]
    fn push_without_a_reachable_remote_reports_a_short_message() {
        let t = TempRepo::new("push");
        t.write("a", "1\n");
        t.commit_all("init");
        t.git(&["remote", "add", "origin", "https://127.0.0.1:9/none.git"]);
        let e = remote(&t.top, RemoteOp::Push).unwrap_err();
        assert!(e.message.starts_with("Push failed"), "{}", e.message);
        assert!(!e.detail.is_empty());
        assert_eq!(command_line(RemoteOp::Sync), "git pull && git push");
    }
}
