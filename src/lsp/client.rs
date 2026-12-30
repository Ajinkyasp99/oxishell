//! One running language server: its process, and requests to it.
//!
//! Three parties: the caller waits for its answer with a timeout, a writer
//! thread feeds the server (so a server that stops reading never blocks the
//! caller), and a reader thread hands out answers and replies to the few things
//! servers ask of an editor.

use super::wire;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A file as the editor has it, which may differ from the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFile {
    pub path: PathBuf,
    /// The protocol's name of the language (`python`, `javascriptreact`…).
    pub language: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Created = 1,
    Changed = 2,
    Deleted = 3,
}

/// Answers not yet received. None once the server is gone.
type Pending = Arc<Mutex<Option<HashMap<i64, Sender<Result<Value, String>>>>>>;

const GONE: &str = "The language server stopped.";

pub struct Client {
    child: Child,
    out: Sender<Value>,
    pending: Pending,
    next_id: i64,
    open: HashMap<PathBuf, (i64, String)>,
}

impl Client {
    /// Start `argv` for the project at `root` (None: single files only) and
    /// introduce ourselves. `settings` answers its configuration questions.
    pub fn start(argv: &[String], root: Option<&Path>, settings: Value, timeout: Duration) -> Result<Client, String> {
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(root.unwrap_or(Path::new("/")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Couldn't start the language server: {e}"))?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (out, outbox): (Sender<Value>, Receiver<Value>) = channel();
        std::thread::spawn(move || {
            for message in outbox {
                if wire::write_message(&mut stdin, &message).is_err() {
                    break;
                }
            }
        });
        let folders = root.map(|r| json!([{"uri": wire::uri_of(r), "name": r.file_name().unwrap_or_default().to_string_lossy()}]));
        {
            let (pending, out, folders) = (pending.clone(), out.clone(), folders.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(message)) = wire::read_message(&mut reader) {
                    receive(message, &pending, &out, &settings, folders.as_ref());
                }
                // Everyone still waiting learns that no answer comes.
                pending.lock().unwrap().take();
            });
        }
        let mut client = Client {
            child,
            out,
            pending,
            next_id: 0,
            open: HashMap::new(),
        };
        client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": {"name": "oxishell"},
                "rootUri": root.map(wire::uri_of),
                "workspaceFolders": folders,
                "capabilities": {
                    "general": {"positionEncodings": ["utf-16"]},
                    "workspace": {
                        "configuration": true,
                        "workspaceFolders": true,
                        "didChangeWatchedFiles": {"dynamicRegistration": true},
                    },
                    "textDocument": {
                        "definition": {"linkSupport": true},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "completion": {"completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["markdown", "plaintext"],
                            "resolveSupport": {"properties": ["documentation", "detail"]},
                        }},
                    },
                },
            }),
            timeout,
        )?;
        client.notify("initialized", json!({}));
        Ok(client)
    }

    pub fn alive(&mut self) -> bool {
        self.pending.lock().unwrap().is_some() && matches!(self.child.try_wait(), Ok(None))
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self.out.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let (tx, rx) = channel();
        match self.pending.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(GONE.into()),
        };
        let _ = self
            .out
            .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        use std::sync::mpsc::RecvTimeoutError::*;
        match rx.recv_timeout(timeout) {
            Ok(answer) => answer,
            Err(Disconnected) => Err(GONE.into()),
            Err(Timeout) => {
                if let Some(waiting) = self.pending.lock().unwrap().as_mut() {
                    waiting.remove(&id);
                }
                Err("The language server took too long to answer.".into())
            }
        }
    }

    /// Make the server's open files exactly `files`: open new ones, send changed
    /// text, close the others (it reads those from the disk again).
    pub fn sync(&mut self, files: &[OpenFile]) {
        let gone: Vec<PathBuf> = self.open.keys().filter(|p| !files.iter().any(|f| f.path == **p)).cloned().collect();
        for path in gone {
            self.open.remove(&path);
            self.notify("textDocument/didClose", json!({"textDocument": {"uri": wire::uri_of(&path)}}));
        }
        for f in files {
            let uri = wire::uri_of(&f.path);
            match self.open.get_mut(&f.path) {
                Some((_, text)) if *text == f.text => {}
                Some((version, text)) => {
                    *version += 1;
                    text.clone_from(&f.text);
                    let version = *version;
                    self.notify(
                        "textDocument/didChange",
                        json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": f.text}]}),
                    );
                }
                None => {
                    self.open.insert(f.path.clone(), (1, f.text.clone()));
                    self.notify(
                        "textDocument/didOpen",
                        json!({"textDocument": {"uri": uri, "languageId": f.language, "version": 1, "text": f.text}}),
                    );
                }
            }
        }
    }

    /// Files that changed on disk since the last call.
    pub fn files_changed(&self, changes: &[(PathBuf, Change)]) {
        if changes.is_empty() {
            return;
        }
        let list: Vec<Value> = changes
            .iter()
            .map(|(p, c)| json!({"uri": wire::uri_of(p), "type": *c as u8}))
            .collect();
        self.notify("workspace/didChangeWatchedFiles", json!({"changes": list}));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Nothing to save, so no polite shutdown to wait for.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn receive(message: Value, pending: &Pending, out: &Sender<Value>, settings: &Value, folders: Option<&Value>) {
    let method = message.get("method").and_then(Value::as_str);
    match (method, message.get("id")) {
        (Some(method), Some(id)) => {
            let result = match method {
                "workspace/configuration" => message["params"]["items"]
                    .as_array()
                    .map(|items| items.iter().map(|i| setting(settings, i["section"].as_str())).collect())
                    .unwrap_or_default(),
                "workspace/workspaceFolders" => folders.cloned().unwrap_or(Value::Null),
                // Registrations and progress: accepted, nothing to do.
                _ => Value::Null,
            };
            let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        (None, Some(id)) => {
            let waiting = id
                .as_i64()
                .and_then(|id| pending.lock().unwrap().as_mut().and_then(|w| w.remove(&id)));
            if let Some(tx) = waiting {
                let _ = tx.send(match message.get("error") {
                    Some(e) => Err(e["message"].as_str().unwrap_or("The language server failed.").to_string()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                });
            }
        }
        // Diagnostics, logs.
        _ => {}
    }
}

/// `section` of `settings`: its own key, or a path through nested ones.
fn setting(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section else {
        return settings.clone();
    };
    settings
        .get(section)
        .or_else(|| section.split('.').try_fold(settings, |v, key| v.get(key)))
        .cloned()
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_by_section() {
        let s = json!({"python": {"analysis": {"a": 1}}, "js/ts": {"b": 2}});
        assert_eq!(setting(&s, Some("python.analysis")), json!({"a": 1}));
        assert_eq!(setting(&s, Some("js/ts")), json!({"b": 2}));
        assert_eq!(setting(&s, Some("editor")), Value::Null);
        assert_eq!(setting(&s, None), s);
    }
}
