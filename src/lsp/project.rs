//! What a language server is told about a project: where it starts, which
//! files changed on disk, and which Python environment it uses.

use super::client::Change;
use super::{lang_of, Lang};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Folders of installed packages.
const LIBRARY_DIRS: &[&str] = &["node_modules", "site-packages", "dist-packages"];
/// Files besides sources that change what names mean.
const PROJECT_FILES: &[(&str, Lang)] = &[
    ("pyrightconfig.json", Lang::Python),
    ("pyproject.toml", Lang::Python),
    ("tsconfig.json", Lang::TypeScript),
    ("jsconfig.json", Lang::TypeScript),
    ("package.json", Lang::TypeScript),
];

/// The project that holds `file`: its Git repository, else the workspace's
/// folder. Never `$HOME` or `/`, which a server would read whole; None then.
pub fn root_of(file: &Path, workspace: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let fits = |d: &Path| d != home && d.parent().is_some() && !home.starts_with(d);
    let dir = file.parent()?;
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .filter(|d| fits(d))
        .or_else(|| workspace.filter(|w| file.starts_with(w) && fits(w)))
        .or_else(|| fits(dir).then_some(dir))
        .map(Path::to_path_buf)
}

/// Whether `file` belongs to an installed package or lies outside the project
/// (`root`), so a jump opens it read-only.
pub fn is_library(file: &Path, root: &Path) -> bool {
    !file.starts_with(root)
        || file
            .components()
            .any(|c| c.as_os_str().to_str().is_some_and(|c| LIBRARY_DIRS.contains(&c)))
}

/// Whether TypeScript knows all files of the project from a configuration
/// between `file` and `root`. Without one it knows only the open files.
pub fn has_ts_config(file: &Path, root: &Path) -> bool {
    file.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .any(|d| d.join("tsconfig.json").exists() || d.join("jsconfig.json").exists())
}

fn belongs(path: &Path, lang: Lang) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    lang_of(path).is_some_and(|(l, _)| l == lang) || PROJECT_FILES.iter().any(|(n, l)| *n == name && *l == lang)
}

/// The project's files as last seen, to tell the server what changed. Read
/// before a request, never on a timer.
pub struct Snapshot {
    lang: Lang,
    files: HashMap<PathBuf, (Option<SystemTime>, u64)>,
}

impl Snapshot {
    pub fn new(root: &Path, lang: Lang) -> Snapshot {
        Snapshot {
            lang,
            files: read(root, lang),
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.keys().map(PathBuf::as_path).filter(|p| lang_of(p).is_some())
    }

    /// Files made, changed and removed since the last look.
    pub fn refresh(&mut self, root: &Path) -> Vec<(PathBuf, Change)> {
        let now = read(root, self.lang);
        let mut changes: Vec<(PathBuf, Change)> = now
            .iter()
            .filter_map(|(p, stamp)| match self.files.get(p) {
                None => Some((p.clone(), Change::Created)),
                Some(old) => (old != stamp).then(|| (p.clone(), Change::Changed)),
            })
            .collect();
        changes.extend(
            self.files
                .keys()
                .filter(|p| !now.contains_key(*p))
                .map(|p| (p.clone(), Change::Deleted)),
        );
        self.files = now;
        changes
    }
}

fn read(root: &Path, lang: Lang) -> HashMap<PathBuf, (Option<SystemTime>, u64)> {
    crate::project_search::project_files(root)
        .into_iter()
        .filter(|p| belongs(p, lang))
        .filter_map(|p| {
            let path = root.join(p);
            let meta = std::fs::metadata(&path).ok()?;
            Some((path, (meta.modified().ok(), meta.len())))
        })
        .collect()
}

/// The Python that a project's imports are looked up in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PythonEnv {
    /// Run by Pyright to learn its folders: only one the user chose.
    pub interpreter: Option<PathBuf>,
    /// Packages folders of a virtualenv found in the project. Its interpreter is
    /// not run: a cloned repository could bring any program under that name.
    pub packages: Vec<PathBuf>,
}

/// `configured` (Settings: an interpreter or an environment's folder), else
/// `active` (the terminal's environment), else `.venv` or `venv` beside the file
/// or above it up to `root`, else neither: the system's Python.
pub fn python_env(configured: &str, active: Option<&Path>, file: &Path, root: Option<&Path>) -> PythonEnv {
    let interpreter_of = |p: &Path| {
        if p.is_dir() {
            ["bin/python", "bin/python3"].iter().map(|b| p.join(b)).find(|b| b.is_file())
        } else {
            p.is_file().then(|| p.to_path_buf())
        }
    };
    let configured = configured.trim();
    let configured = match configured.strip_prefix("~/") {
        Some(rest) => crate::paths::home().join(rest),
        None => PathBuf::from(configured),
    };
    let chosen = [Some(configured.as_path()), active]
        .into_iter()
        .flatten()
        .filter(|p| p.is_absolute())
        .find_map(interpreter_of);
    if chosen.is_some() {
        return PythonEnv {
            interpreter: chosen,
            packages: Vec::new(),
        };
    }
    let packages = file
        .ancestors()
        .skip(1)
        .take_while(|d| root.map_or(Some(*d) == file.parent(), |r| d.starts_with(r)))
        .flat_map(|d| [d.join(".venv"), d.join("venv")])
        .find(|v| v.join("pyvenv.cfg").is_file())
        .map(|v| packages_of(&v))
        .unwrap_or_default();
    PythonEnv {
        interpreter: None,
        packages,
    }
}

fn packages_of(venv: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(venv.join("lib"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("python"))
        .map(|e| e.path().join("site-packages"))
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxishell-lsp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn file(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn the_root_is_the_repository_then_the_workspace_and_never_home() {
        let home = temp("root");
        let repo = home.join("code/app");
        file(&repo.join(".git/HEAD"), "");
        file(&repo.join("api/v1/x.py"), "");
        file(&home.join("notes/deep/y.py"), "");
        file(&home.join("z.py"), "");
        let root = |f: &str, w: Option<&Path>| root_of(&home.join(f), w, &home);
        assert_eq!(root("code/app/api/v1/x.py", Some(&repo.join("api"))), Some(repo.clone()));
        assert_eq!(root("notes/deep/y.py", Some(&home.join("notes"))), Some(home.join("notes")));
        assert_eq!(root("notes/deep/y.py", Some(&home)), Some(home.join("notes/deep")));
        assert_eq!(root("z.py", Some(&home)), None);
        // Dotfiles kept in a repository at $HOME.
        file(&home.join(".git/HEAD"), "");
        assert_eq!(root("notes/deep/y.py", None), Some(home.join("notes/deep")));
        assert_eq!(root("z.py", None), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn packages_and_files_outside_are_library_files() {
        let root = Path::new("/p");
        for lib in [
            "/usr/lib/python3.12/os.py",
            "/p/node_modules/x/i.js",
            "/p/.venv/lib/python3.12/site-packages/a.py",
        ] {
            assert!(is_library(Path::new(lib), root), "{lib}");
        }
        assert!(!is_library(Path::new("/p/src/a.py"), root));
    }

    #[test]
    fn a_snapshot_reports_what_changed_once() {
        let root = temp("snap");
        file(&root.join("a.py"), "a");
        file(&root.join("b.py"), "b");
        file(&root.join("c.js"), "c");
        let mut s = Snapshot::new(&root, Lang::Python);
        assert!(s.refresh(&root).is_empty());
        file(&root.join("a.py"), "longer");
        std::fs::remove_file(root.join("b.py")).unwrap();
        file(&root.join("d.py"), "d");
        file(&root.join("c.js"), "other language");
        file(&root.join("pyproject.toml"), "");
        let mut got = s.refresh(&root);
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let want = [
            ("a.py", Change::Changed),
            ("b.py", Change::Deleted),
            ("d.py", Change::Created),
            ("pyproject.toml", Change::Created),
        ];
        assert_eq!(got, want.map(|(p, c)| (root.join(p), c)));
        assert!(s.refresh(&root).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn python_comes_from_settings_then_terminal_then_project() {
        let base = temp("env");
        let root = base.join("repo");
        let src = root.join("backend/app/x.py");
        file(&src, "");
        for env in ["active", "configured", "repo/.venv", "repo/backend/venv"] {
            file(&base.join(env).join("bin/python"), "");
            file(&base.join(env).join("pyvenv.cfg"), "");
            file(&base.join(env).join("lib/python3.12/site-packages/p.py"), "");
        }
        let env = |c: &str, a: Option<&Path>| python_env(c, a, &src, Some(&root));
        let active = base.join("active");
        let configured = base.join("configured");
        let run = |p: PathBuf| PythonEnv {
            interpreter: Some(p),
            packages: Vec::new(),
        };
        assert_eq!(env(configured.to_str().unwrap(), Some(&active)), run(configured.join("bin/python")));
        let python = configured.join("bin/python");
        assert_eq!(env(python.to_str().unwrap(), None), run(python));
        assert_eq!(env("", Some(&active)), run(active.join("bin/python")));
        assert_eq!(env("/no/such/python", Some(&active)), run(active.join("bin/python")));
        // The project's own: the nearest one, and its interpreter is never run.
        let near = PythonEnv {
            interpreter: None,
            packages: vec![root.join("backend/venv/lib/python3.12/site-packages")],
        };
        assert_eq!(env("", None), near);
        assert_eq!(env("", Some(&base.join("deleted"))), near);
        // Never looked for above the project.
        file(&base.join("venv/pyvenv.cfg"), "");
        let bare = base.join("other/y.py");
        file(&bare, "");
        assert_eq!(python_env("", None, &bare, Some(&base.join("other"))), PythonEnv::default());
        assert_eq!(python_env("", None, &bare, None), PythonEnv::default());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn typescript_configuration_is_looked_for_up_to_the_root() {
        let root = temp("tsc");
        let f = root.join("web/src/a.js");
        file(&f, "");
        assert!(!has_ts_config(&f, &root));
        file(&root.join("web/jsconfig.json"), "{}");
        assert!(has_ts_config(&f, &root));
        assert!(!has_ts_config(&f, &root.join("web/src")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
