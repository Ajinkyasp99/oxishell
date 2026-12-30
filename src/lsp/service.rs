//! Definitions, uses, hover texts and suggestions, from the right server for a file.
//!
//! One server per language and project, started by the first question and
//! stopped when idle. Calls block; questions to one server wait for each other.

use super::client::{Client, OpenFile};
use super::install::{self, Missing};
use super::project::{self, PythonEnv, Snapshot};
use super::{wire, Hover, Lang, Target};
use crate::completion::Item;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The first answer includes reading the project.
const TIMEOUT: Duration = Duration::from_secs(45);
/// While typing, files changed on disk are looked for this often at most: it
/// reads the times of the whole project.
const LOOK_WHILE_TYPING: Duration = Duration::from_secs(5);
/// Files opened for one "where is this used" without a `tsconfig.json`.
const MAX_CANDIDATES: usize = 100;
/// Largest file read to show a result's line.
const MAX_READ: u64 = 16 << 20;

/// A question about the name at a place in a file.
#[derive(Debug, Clone)]
pub struct Query {
    pub lang: Lang,
    pub file: OpenFile,
    /// From 0, in characters. For suggestions the cursor, else the name's start.
    pub line: usize,
    pub col: usize,
    /// For suggestions, the letters of it before the cursor.
    pub name: String,
    pub root: Option<PathBuf>,
    pub env: PythonEnv,
    /// Other open files with unsaved edits.
    pub unsaved: Vec<OpenFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Where the name is defined.
    Definition(Vec<Target>),
    /// The name is defined right here: where it is used.
    Uses(Vec<Target>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Missing(Missing),
    Failed(String),
}

impl From<String> for Error {
    fn from(e: String) -> Self {
        Error::Failed(e)
    }
}

/// The command that starts a server (replaced in tests).
type CommandOf = Box<dyn Fn(Lang) -> Result<Vec<String>, Missing> + Send + Sync>;

struct Running {
    client: Client,
    env: PythonEnv,
    seen: Option<Snapshot>,
    /// When `seen` was last compared with the disk.
    looked: Instant,
    used: Instant,
}

type Slot = Arc<Mutex<Option<Running>>>;

pub struct Service {
    command: CommandOf,
    timeout: Duration,
    slots: Mutex<HashMap<(Lang, Option<PathBuf>), Slot>>,
}

impl Default for Service {
    fn default() -> Self {
        Self::with(Box::new(install::command), TIMEOUT)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Service {
    fn with(command: CommandOf, timeout: Duration) -> Self {
        Service {
            command,
            timeout,
            slots: Mutex::default(),
        }
    }

    /// The hover text, and whether there is a definition to go to.
    pub fn hover(&self, q: &Query) -> Result<(Option<Hover>, bool), Error> {
        self.ask(q, Duration::ZERO, |s, r| {
            let found = !s.locate(r, q, "textDocument/definition")?.is_empty();
            let hover = r.client.request("textDocument/hover", position(q), s.timeout)?;
            Ok((wire::hover(&hover), found))
        })
    }

    /// Where the name leads: its definition or, on the definition, its uses.
    pub fn go(&self, q: &Query) -> Result<Answer, Error> {
        self.ask(q, Duration::ZERO, |s, r| {
            let found = s.locate(r, q, "textDocument/definition")?;
            let (line, col) = (q.line as u32 + 1, q.col as u32 + 1);
            let here = |t: &Target| t.path == q.file.path && t.line == line && (t.col..=t.end_col).contains(&col);
            if !found.iter().any(here) {
                return Ok(Answer::Definition(wire::tidy(found)));
            }
            let candidates = s.candidates(r, q);
            if !candidates.is_empty() {
                let mut files = open_files(q);
                files.extend(candidates);
                r.client.sync(&files);
            }
            let mut uses = s.locate(r, q, "textDocument/references")?;
            uses.retain(|t| !here(t));
            uses.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
            Ok(Answer::Uses(uses))
        })
    }

    /// The names that can follow the letters typed at `q`, and whether they are
    /// all there are: else more letters need another question.
    pub fn complete(&self, q: &Query) -> Result<(Vec<Item>, bool), Error> {
        self.ask(q, LOOK_WHILE_TYPING, |s, r| {
            let result = r.client.request("textDocument/completion", position(q), s.timeout)?;
            let line = q.file.text.split('\n').nth(q.line).unwrap_or("");
            let start = q.col.saturating_sub(q.name.chars().count());
            Ok(wire::completion(&result, wire::to_utf16(line, start)))
        })
    }

    /// Signature and documentation of a name from [`Self::complete`].
    pub fn details(&self, q: &Query, raw: &Value) -> Result<Option<Hover>, Error> {
        self.ask(q, LOOK_WHILE_TYPING, |s, r| {
            let item = r.client.request("completionItem/resolve", raw.clone(), s.timeout)?;
            Ok(wire::details(&item))
        })
    }

    /// Stop servers not used for `idle`. Returns whether any is still running.
    pub fn stop_idle(&self, idle: Duration) -> bool {
        lock(&self.slots).retain(|_, slot| match slot.try_lock() {
            Ok(mut running) => {
                if running.as_ref().is_some_and(|r| r.used.elapsed() >= idle) {
                    running.take();
                }
                running.is_some()
            }
            Err(_) => true,
        });
        !lock(&self.slots).is_empty()
    }

    /// Run `f` with the server for `q`, which knows the open files as they are
    /// now and the others as they were at most `age` ago.
    fn ask<T>(&self, q: &Query, age: Duration, f: impl FnOnce(&Self, &mut Running) -> Result<T, String>) -> Result<T, Error> {
        let slot = lock(&self.slots).entry((q.lang, q.root.clone())).or_default().clone();
        let mut slot = lock(&slot);
        if slot.as_mut().is_some_and(|r| r.env != q.env || !r.client.alive()) {
            slot.take();
        }
        if let Some(r) = slot.as_mut() {
            if let (Some(seen), Some(root)) = (r.seen.as_mut(), q.root.as_deref()) {
                if r.looked.elapsed() >= age {
                    r.client.files_changed(&seen.refresh(root));
                    r.looked = Instant::now();
                }
            }
        } else {
            let argv = (self.command)(q.lang).map_err(Error::Missing)?;
            // Looked at before the server starts, so no change is missed.
            let looked = Instant::now();
            let seen = q.root.as_deref().map(|r| Snapshot::new(r, q.lang));
            let client = Client::start(&argv, q.root.as_deref(), settings(q.lang, &q.env), self.timeout)?;
            *slot = Some(Running {
                client,
                env: q.env.clone(),
                seen,
                looked,
                used: Instant::now(),
            });
        }
        let running = slot.as_mut().expect("just started");
        running.client.sync(&open_files(q));
        let result = f(self, running);
        running.used = Instant::now();
        if result.is_err() {
            // Gone, or not answering: the next question gets a new one.
            slot.take();
        }
        Ok(result?)
    }

    fn locate(&self, r: &mut Running, q: &Query, method: &str) -> Result<Vec<Target>, String> {
        let mut params = position(q);
        if method.ends_with("references") {
            params["context"] = json!({"includeDeclaration": false});
        }
        let result = r.client.request(method, params, self.timeout)?;
        Ok(wire::locations(&result, |path| {
            let open = std::iter::once(&q.file).chain(&q.unsaved).find(|f| f.path == path);
            open.map(|f| f.text.clone()).or_else(|| read(path))
        }))
    }

    /// Files that may use the name but that TypeScript doesn't know about.
    fn candidates(&self, r: &Running, q: &Query) -> Vec<OpenFile> {
        let (Some(root), Some(seen)) = (&q.root, &r.seen) else {
            return Vec::new();
        };
        if q.lang != Lang::TypeScript || project::has_ts_config(&q.file.path, root) {
            return Vec::new();
        }
        let mut paths: Vec<&Path> = seen
            .files()
            .filter(|p| *p != q.file.path && !q.unsaved.iter().any(|f| f.path == *p))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .filter_map(|p| {
                let text = read(p).filter(|t| t.contains(&q.name))?;
                Some(OpenFile {
                    path: p.to_path_buf(),
                    language: super::lang_of(p)?.1,
                    text,
                })
            })
            .take(MAX_CANDIDATES)
            .collect()
    }
}

fn read(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_READ {
        return None;
    }
    Some(String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned())
}

fn open_files(q: &Query) -> Vec<OpenFile> {
    let mut files = vec![q.file.clone()];
    files.extend(q.unsaved.iter().filter(|f| f.path != q.file.path).cloned());
    files
}

fn position(q: &Query) -> Value {
    let line = q.file.text.split('\n').nth(q.line).unwrap_or("");
    json!({
        "textDocument": {"uri": wire::uri_of(&q.file.path)},
        "position": {"line": q.line, "character": wire::to_utf16(line, q.col)},
    })
}

/// What the servers ask for with `workspace/configuration`.
fn settings(lang: Lang, env: &PythonEnv) -> Value {
    match lang {
        Lang::Python => {
            let mut python = json!({"analysis": {
                "extraPaths": env.packages,
                // Only names are looked up: no error checking to pay for.
                "typeCheckingMode": "off",
                "diagnosticMode": "openFilesOnly",
                // Suggestions insert a name, never an import.
                "autoImportCompletions": false,
            }});
            if let Some(interpreter) = &env.interpreter {
                python["pythonPath"] = json!(interpreter);
            }
            json!({ "python": python })
        }
        // Without this, TypeScript downloads type packages by itself.
        Lang::TypeScript => json!({
            "js/ts": {
                "tsserver": {"automaticTypeAcquisition": {"enabled": false}},
                "suggest": {"autoImports": false},
            },
            "typescript": {"disableAutomaticTypeAcquisition": true, "suggest": {"autoImports": false}},
            "javascript": {"suggest": {"autoImports": false}},
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small server in Node: see `tests/fixtures/fake-lsp.js`.
    fn fake() -> Option<Service> {
        let node = install::find_tool("node")?;
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake-lsp.js");
        let argv = vec![node.to_string_lossy().into_owned(), script.to_string()];
        Some(Service::with(Box::new(move |_| Ok(argv.clone())), Duration::from_secs(4)))
    }

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str) -> Project {
            let dir = std::env::temp_dir().join(format!("oxishell-service-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let p = Project(dir.canonicalize().unwrap());
            p.write("lib.js", "function helper() {}\n");
            p.write("main.js", "helper();\n/* 😀 */ helper(); missing(); crash(); hang();\n");
            p
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }

        /// Ask about the first `name` on `line` of `file`.
        fn at(&self, file: &str, line: usize, name: &str) -> Query {
            let path = self.0.join(file);
            let text = std::fs::read_to_string(&path).unwrap();
            let l = text.lines().nth(line).unwrap();
            let col = l[..l.find(name).unwrap()].chars().count();
            Query {
                lang: Lang::TypeScript,
                file: OpenFile {
                    path,
                    language: "javascript",
                    text,
                },
                line,
                col,
                name: name.into(),
                root: Some(self.0.clone()),
                env: PythonEnv::default(),
                unsaved: Vec::new(),
            }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn places(a: &[Target]) -> Vec<(String, u32, u32)> {
        a.iter()
            .map(|t| (t.path.file_name().unwrap().to_string_lossy().into_owned(), t.line, t.col))
            .collect()
    }

    #[test]
    fn a_name_leads_to_its_definition_and_the_definition_to_its_uses() {
        let Some(s) = fake() else { return };
        let p = Project::new("go");
        // Behind an emoji: columns are converted.
        for line in [0, 1] {
            let Answer::Definition(found) = s.go(&p.at("main.js", line, "helper")).unwrap() else {
                panic!("a definition")
            };
            assert_eq!(places(&found), [("lib.js".into(), 1, 10)]);
        }
        let Answer::Uses(uses) = s.go(&p.at("lib.js", 0, "helper")).unwrap() else {
            panic!("uses")
        };
        assert_eq!(places(&uses), [("main.js".into(), 1, 1), ("main.js".into(), 2, 9)]);
        assert_eq!(s.go(&p.at("main.js", 1, "missing")).unwrap(), Answer::Definition(vec![]));
        let (hover, found) = s.hover(&p.at("main.js", 0, "helper")).unwrap();
        assert!(found);
        assert_eq!(hover.unwrap().signature, "function helper()");
        assert_eq!(s.hover(&p.at("main.js", 1, "missing")).unwrap(), (None, false));
    }

    #[test]
    fn unsaved_edits_and_files_changed_on_disk_count() {
        let Some(s) = fake() else { return };
        let p = Project::new("edits");
        let line = |a: Answer| match a {
            Answer::Definition(t) => t[0].line,
            Answer::Uses(_) => panic!("a definition"),
        };
        let mut q = p.at("main.js", 0, "helper");
        assert_eq!(line(s.go(&q).unwrap()), 1);
        p.write("lib.js", "// moved by an agent\n\nfunction helper() {}\n");
        assert_eq!(line(s.go(&q).unwrap()), 3);
        q.unsaved.push(OpenFile {
            path: p.0.join("lib.js"),
            language: "javascript",
            text: "\nfunction helper() {}\n".into(),
        });
        assert_eq!(line(s.go(&q).unwrap()), 2);
        q.unsaved.clear();
        assert_eq!(line(s.go(&q).unwrap()), 3, "edits thrown away");
    }

    #[test]
    fn a_dead_or_silent_server_is_reported_and_replaced() {
        let Some(s) = fake() else { return };
        let p = Project::new("dead");
        let good = p.at("main.js", 0, "helper");
        s.go(&good).unwrap();
        let Err(Error::Failed(e)) = s.go(&p.at("main.js", 1, "crash")) else {
            panic!("an error")
        };
        assert!(e.contains("stopped"), "{e}");
        assert!(s.go(&good).is_ok());
        let Err(Error::Failed(e)) = s.go(&p.at("main.js", 1, "hang")) else {
            panic!("an error")
        };
        assert!(e.contains("too long"), "{e}");
        assert!(s.go(&good).is_ok());
    }

    #[test]
    fn idle_servers_stop_and_missing_ones_are_named() {
        let Some(s) = fake() else { return };
        let p = Project::new("idle");
        let q = p.at("main.js", 0, "helper");
        s.go(&q).unwrap();
        assert!(s.stop_idle(Duration::from_secs(60)), "in use");
        assert!(!s.stop_idle(Duration::ZERO));
        assert!(s.go(&q).is_ok(), "starts again");
        let none = Service::with(Box::new(|_| Err(Missing::Server)), Duration::from_secs(1));
        assert_eq!(none.go(&q), Err(Error::Missing(Missing::Server)));
        let broken = Service::with(Box::new(|_| Ok(vec!["/no/such/server".into()])), Duration::from_secs(1));
        assert!(matches!(broken.go(&q), Err(Error::Failed(_))));
    }

    /// Typing at the end of `line`, the last line of main.js.
    fn typing(p: &Project, line: &str) -> Query {
        let mut q = p.at("main.js", 0, "helper");
        q.file.text = format!("helper();\n{line}");
        q.line = 1;
        q.col = line.chars().count();
        let name = line.rsplit(|c: char| !crate::completion::in_word(c)).next().unwrap();
        q.name = name.into();
        q
    }

    fn labels(s: &Service, q: &Query) -> Vec<String> {
        s.complete(q).unwrap().0.into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn suggestions_of_a_server() {
        use crate::completion::Kind;
        let Some(s) = fake() else { return };
        let p = Project::new("complete");
        for before in ["", "/* 😀 */ "] {
            let q = typing(&p, &format!("{before}hel"));
            let (items, all) = s.complete(&q).unwrap();
            assert!(!all, "ask again for more letters");
            // The half-typed word is TypeScript's; `completion::drop_echo` removes it.
            let found: Vec<_> = items.iter().map(|i| (i.insert.as_str(), i.kind)).collect();
            let wanted = [("hel", Kind::Word), ("helper", Kind::Function)];
            assert_eq!(found, wanted, "no imports, no edits before the word");
            let hover = s.details(&q, &items[1].raw).unwrap().unwrap();
            assert_eq!(hover.signature, "function helper()");
        }
        assert_eq!(labels(&s, &typing(&p, "obj.")), ["alpha", "beta"]);
        assert_eq!(labels(&s, &typing(&p, "nothing")), ["nothing"]);
    }

    #[test]
    fn typing_does_not_scan_the_project() {
        let Some(s) = fake() else { return };
        let p = Project::new("scan");
        assert_eq!(labels(&s, &typing(&p, "hel")), ["hel", "helper"]);
        p.write("lib.js", "function helium() {}\n");
        assert_eq!(labels(&s, &typing(&p, "hel")), ["hel", "helper"], "looked a moment ago");
        s.go(&p.at("main.js", 0, "helper")).unwrap();
        assert_eq!(labels(&s, &typing(&p, "hel")), ["hel", "helium"]);
    }

    #[test]
    fn suggestions_never_add_imports() {
        let py = settings(Lang::Python, &PythonEnv::default());
        assert_eq!(py["python"]["analysis"]["autoImportCompletions"], false);
        let ts = settings(Lang::TypeScript, &PythonEnv::default());
        for section in ["js/ts", "typescript", "javascript"] {
            assert_eq!(ts[section]["suggest"]["autoImports"], false, "{section}");
        }
    }

    #[test]
    fn typescript_never_downloads_types_by_itself() {
        let s = settings(Lang::TypeScript, &PythonEnv::default());
        assert_eq!(s["js/ts"]["tsserver"]["automaticTypeAcquisition"]["enabled"], false);
        assert_eq!(s["typescript"]["disableAutomaticTypeAcquisition"], true);
    }
}
