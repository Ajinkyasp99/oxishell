//! Go to definition with the real language servers. Downloads them (about
//! 80 MB on disk) into a temporary folder, so it runs only when asked:
//!
//!     cargo test --test lsp_real -- --ignored
//!
//! Runs on Linux and macOS; needs Node.js and the npm registry.

use oxishell::completion;
use oxishell::lsp::client::OpenFile;
use oxishell::lsp::service::{Answer, Query, Service};
use oxishell::lsp::{install, lang_of, project, Lang};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Ask about `name` where `context` first occurs in `file`.
fn ask(s: &Service, file: &Path, context: &str, name: &str, active: Option<&Path>, root: &Path) -> (Vec<String>, String) {
    let text = std::fs::read_to_string(file).unwrap();
    let at = text.find(context).unwrap() + context.find(name).unwrap();
    let line = text[..at].matches('\n').count();
    let col = text[..at].rsplit('\n').next().unwrap().chars().count();
    let (lang, language) = lang_of(file).unwrap();
    let query = Query {
        lang,
        file: OpenFile {
            path: file.into(),
            language,
            text,
        },
        line,
        col,
        name: name.into(),
        root: Some(root.into()),
        env: project::python_env("", active, file, Some(root)),
        unsaved: Vec::new(),
    };
    let start = Instant::now();
    let answer = s.go(&query).unwrap();
    let (kind, found) = match answer {
        Answer::Definition(t) => ("defined", t),
        Answer::Uses(t) => ("used", t),
    };
    let hover = s.hover(&query).unwrap().0.unwrap_or_default();
    let found: Vec<String> = found
        .iter()
        .map(|t| format!("{kind} {}:{}", t.path.file_name().unwrap().to_string_lossy(), t.line))
        .collect();
    println!(
        "{context:32} {:>5} ms  {found:?}  {:?}",
        start.elapsed().as_millis(),
        hover.signature
    );
    (found, hover.signature)
}

/// The names offered at the end of `text`, best first, as `file` with that text.
fn suggested(s: &Service, file: &Path, text: &str, root: &Path) -> Vec<String> {
    let line = text.rsplit('\n').next().unwrap();
    let typed = line.rsplit(|c: char| !completion::in_word(c)).next().unwrap();
    let (lang, language) = lang_of(file).unwrap();
    let query = Query {
        lang,
        file: OpenFile {
            path: file.into(),
            language,
            text: text.into(),
        },
        line: text.matches('\n').count(),
        col: line.chars().count(),
        name: typed.into(),
        root: Some(root.into()),
        env: project::python_env("", None, file, Some(root)),
        unsaved: Vec::new(),
    };
    let start = Instant::now();
    let (items, all) = s.complete(&query).unwrap();
    let best = completion::rank(&items, typed);
    let took = start.elapsed().as_millis();
    let names: Vec<String> = best.iter().map(|(i, _)| items[*i].label.clone()).collect();
    println!(
        "{line:32} {took:>5} ms  {} names, all: {all}  {:?}",
        items.len(),
        &names[..names.len().min(9)]
    );
    if let Some((first, _)) = best.first() {
        println!("{:42}  {:?}", "", s.details(&query, &items[*first].raw).unwrap());
    }
    names
}

#[test]
#[ignore = "downloads the language servers"]
fn the_real_servers_answer() {
    let base = std::env::temp_dir().join(format!("oxishell-lsp-real-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let base = base.canonicalize().unwrap();
    std::env::set_var("XDG_DATA_HOME", base.join("data"));
    std::env::set_var("XDG_CACHE_HOME", base.join("cache"));
    std::thread::scope(|s| {
        for lang in [Lang::Python, Lang::TypeScript] {
            s.spawn(move || install::install(lang).unwrap());
        }
    });

    // As in a Django repository: packages in backend/, a virtualenv elsewhere.
    let repo = base.join("repo");
    write(repo.join("backend/accounts/__init__.py"), "");
    write(
        repo.join("backend/accounts/public.py"),
        "class Device:\n    def save(self):\n        \"\"\"Save it.\"\"\"\n\n\ndef get_device_model():\n    return Device()\n",
    );
    let api = repo.join("backend/readings/api.py");
    write(
        api.clone(),
        "import os\nfrom accounts import public as accounts_public\nfrom fakelib import transaction\n\n\ndef go():\n    device = accounts_public.get_device_model()\n    device.save()\n    transaction.set_rollback(True)\n    os.getenv('X')\n",
    );
    for env in [base.join("envs/Common"), repo.join(".venv")] {
        write(env.join("pyvenv.cfg"), "home = /usr/bin\nversion = 3.12\n");
        write(
            env.join("lib/python3.12/site-packages/fakelib/transaction.py"),
            "import os\n\n\ndef set_rollback(rollback, using=None):\n    pass\n",
        );
        write(env.join("lib/python3.12/site-packages/fakelib/__init__.py"), "");
    }
    let s = Service::default();
    let py = |c: &str, n: &str| ask(&s, &api, c, n, None, &repo);
    assert_eq!(
        py("accounts_public.get_device_model", "get_device_model").0,
        ["defined public.py:6"]
    );
    let (save, signature) = py("device.save", "save");
    assert_eq!(save, ["defined public.py:2"], "a method, by the object's type");
    assert!(signature.contains("def save()"), "{signature}");
    assert_eq!(py("transaction.set_rollback", "set_rollback").0, ["defined transaction.py:4"]);
    let (getenv, _) = py("os.getenv", "getenv");
    assert!(
        getenv.len() == 1 && getenv[0].starts_with("defined os.py:"),
        "not the stub: {getenv:?}"
    );
    let public = repo.join("backend/accounts/public.py");
    assert_eq!(
        ask(&s, &public, "def get_device_model", "get_device_model", None, &repo).0,
        ["used api.py:7"]
    );
    // A server told about a change on disk.
    write(public, "# moved\n\n\ndef get_device_model():\n    return 1\n");
    assert_eq!(
        py("accounts_public.get_device_model", "get_device_model").0,
        ["defined public.py:4"]
    );

    // JavaScript without any configuration.
    let web = base.join("web");
    write(web.join("package.json"), "{\"dependencies\": {\"express\": \"*\"}}");
    write(
        web.join("src/store.js"),
        "export class Store {\n  /** Saves it. */\n  save() { return 1; }\n}\nexport function makeStore() { return new Store(); }\n",
    );
    write(web.join("src/common.js"), "function other() {}\nmodule.exports = { other };\n");
    let main = web.join("src/main.js");
    write(
        main.clone(),
        "import { makeStore } from \"./store\";\nconst { other } = require(\"./common\");\nconst s = makeStore();\ns.save();\nother();\n",
    );
    let app = web.join("src/App.jsx");
    write(
        app.clone(),
        "import { makeStore } from \"./store\";\nexport const App = () => <b onClick={() => makeStore()}>x</b>;\n",
    );
    let js = |f: &Path, c: &str, n: &str| ask(&s, f, c, n, None, &web);
    assert_eq!(js(&main, "= makeStore", "makeStore").0, ["defined store.js:5"]);
    let (save, signature) = js(&main, "s.save", "save");
    assert_eq!(
        (save, signature.as_str()),
        (vec!["defined store.js:3".to_string()], "(method) Store.save(): number")
    );
    assert_eq!(js(&main, "\nother", "other").0, ["defined common.js:1"]);
    assert_eq!(js(&app, "=> makeStore", "makeStore").0, ["defined store.js:5"]);
    let (mut uses, _) = js(&web.join("src/store.js"), "function makeStore", "makeStore");
    uses.dedup();
    assert!(
        uses.iter().any(|u| u == "used App.jsx:2") && uses.iter().any(|u| u == "used main.js:3"),
        "files that were never opened: {uses:?}"
    );

    // Suggestions, as in VS Code; nothing that would need an import.
    let typed = "broken = (1, 2)\n\ndef after(value):\n    return value\n\n";
    let py = |end: &str| suggested(&s, &api, &format!("{typed}{end}"), &repo);
    assert_eq!(py("br")[..4], ["break", "breakpoint", "broken", "BrokenPipeError"]);
    assert_eq!(py("broken.")[..3], ["count", "index", "__add__"]);
    assert_eq!(py("broken.se")[0], "__setattr__");
    assert_eq!(py("get_dev"), Vec::<String>::new(), "defined in a file that is not imported");
    assert_eq!(py("# br"), Vec::<String>::new());
    let ts = |end: &str| suggested(&s, &web.join("src/new.ts"), &format!("const items = [1];\n{end}"), &web);
    assert!(ts("items.pu").contains(&"push".to_string()));
    assert_eq!(ts("ite")[0], "items");
    assert!(!ts("makeS").contains(&"makeStore".to_string()), "not imported");
    let js = suggested(&s, &main, "import { makeStore } from \"./store\";\nmakeStore().", &web);
    assert!(js.contains(&"save".to_string()), "{js:?}");

    assert!(!base.join("cache/typescript").join("node_modules").exists());
    let downloaded: Vec<_> = std::fs::read_dir(base.join("cache/typescript"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("node_modules").exists())
        .collect();
    assert!(downloaded.is_empty(), "types were downloaded without asking");
    assert!(!s.stop_idle(std::time::Duration::ZERO));
    std::fs::remove_dir_all(&base).unwrap();
}
