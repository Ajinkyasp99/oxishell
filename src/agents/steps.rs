use serde_json::Value;
use std::path::Path;

pub fn sanitize_step(text: &str) -> Option<String> {
    let line = text
        .split(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'])
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let line = crate::notify::sanitize(line, 48);
    (!line.is_empty()).then_some(line)
}

pub(super) fn command_input(input: &Value) -> Option<&Value> {
    if input.is_string() || input.is_array() {
        Some(input)
    } else {
        ["command", "cmd"]
            .into_iter()
            .find_map(|key| input.get(key).filter(|value| !value.is_null()))
    }
}

/// Derive a label on the hook side. Only the label crosses IPC.
pub fn tool_step(agent: &str, payload: &Value) -> Option<String> {
    if !matches!(agent, "claude" | "codex" | "grok") {
        return None;
    }
    let (tool, input) = if agent == "grok" {
        let tool = payload["toolName"].as_str()?;
        (tool.strip_prefix("GrokBuild:").unwrap_or(tool), &payload["toolInput"])
    } else {
        (payload["tool_name"].as_str()?, &payload["tool_input"])
    };
    let file = || {
        input["file_path"]
            .as_str()
            .or_else(|| input["notebook_path"].as_str())
            .or_else(|| input["path"].as_str())
            .and_then(basename)
    };
    let step = match tool {
        "AskUserQuestion" | "request_user_input" | "ask_user_question" => return None,
        "Bash" | "shell" | "exec_command" | "local_shell" | "run_terminal_command" => command_input(input)
            .and_then(command_preview)
            .map_or_else(|| "Running a command".into(), |name| format!("Running {name}")),
        "Read" | "NotebookRead" | "read_file" => file().map_or_else(|| "Reading a file".into(), |file| format!("Reading {file}")),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "apply_patch" | "search_replace" | "write_file" => {
            let file = if tool == "apply_patch" {
                file().or_else(|| patch_file(input))
            } else {
                file()
            };
            file.map_or_else(|| "Editing a file".into(), |file| format!("Editing {file}"))
        }
        "Grep" | "Glob" | "grep" | "glob" | "rg" | "search" | "search_files" | "list_files" | "list_dir" => "Searching".into(),
        "WebFetch" | "WebSearch" | "web_search" => "Searching the web".into(),
        "Task" | "Agent" | "spawn_agent" | "spawn_subagent" => "Running a subagent".into(),
        "TodoWrite" | "update_plan" => "Planning".into(),
        other => {
            let name = other
                .strip_prefix("mcp__")
                .and_then(|s| s.split_once("__"))
                .map_or(other, |(server, _)| server);
            let name = sanitize_step(name.trim())?;
            format!("Using {name}")
        }
    };
    sanitize_step(&step)
}

fn basename(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|name| name.to_str())
}

fn patch_file(input: &Value) -> Option<&str> {
    let patch = input
        .as_str()
        .or_else(|| input.get("command").and_then(Value::as_str))
        .or_else(|| input.get("patch").and_then(Value::as_str))
        .or_else(|| input.get("input").and_then(Value::as_str))?;
    // Only read file headers. A context or added line can contain arbitrary text.
    patch.lines().find_map(|line| {
        ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix).and_then(|path| basename(path.trim())))
    })
}

fn command_preview(command: &Value) -> Option<String> {
    let words = if let Some(script) = command.as_str() {
        shell_words(script)?
    } else {
        command
            .as_array()?
            .iter()
            .map(|word| word.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?
    };
    preview_words(&words, 0)
}

fn preview_words(words: &[String], depth: u8) -> Option<String> {
    let mut words = words.iter().map(String::as_str).peekable();
    while let Some(word) = words.next() {
        if assignment(word) {
            continue;
        }
        // A dynamic command name could contain a secret after expansion.
        if word.contains(['$', '`', '~', '*', '?', '[', ']']) {
            return None;
        }
        let program = basename(word)?;
        if matches!(program, "sudo" | "env" | "time" | "nice" | "command") {
            while let Some(flag) = words.next_if(|word| word.starts_with('-')) {
                match (program, flag) {
                    (_, "--") => break,
                    ("sudo", "-u" | "--user" | "-g" | "--group") | ("env", "-u" | "--unset") | ("nice", "-n" | "--adjustment") => {
                        words.next()?;
                    }
                    ("sudo", "-n" | "--non-interactive" | "-E" | "--preserve-env" | "-H")
                    | ("env", "-i" | "--ignore-environment")
                    | ("time", "-p")
                    | ("command", "-p") => {}
                    _ => return None,
                }
            }
            continue;
        }
        let next = words.next();
        if matches!(program, "bash" | "sh" | "dash" | "zsh") && matches!(next, Some("-c" | "-lc" | "-cl")) {
            if depth == 2 {
                return None;
            }
            return preview_words(&shell_words(words.next()?)?, depth + 1);
        }
        if !program.as_bytes().first()?.is_ascii_alphanumeric()
            || !program.bytes().all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
        {
            return None;
        }
        return Some(match next.filter(|subcommand| known_subcommand(program, subcommand)) {
            Some(subcommand) => format!("{program} {subcommand}"),
            None => program.to_string(),
        });
    }
    None
}

fn assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    let mut name = name.bytes();
    name.next().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') && name.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Positional arguments often look like subcommands. Only show literal verbs
/// recognized for the specific program.
fn known_subcommand(program: &str, verb: &str) -> bool {
    let verbs: &[&str] = match program {
        "cargo" => &[
            "add", "bench", "build", "check", "clean", "clippy", "doc", "fetch", "fmt", "install", "run", "test", "update",
        ],
        "git" => &[
            "add",
            "branch",
            "checkout",
            "clone",
            "commit",
            "diff",
            "fetch",
            "log",
            "merge",
            "pull",
            "push",
            "rebase",
            "remote",
            "restore",
            "rev-parse",
            "show",
            "stash",
            "status",
            "switch",
            "worktree",
        ],
        "npm" | "pnpm" | "yarn" | "bun" => &["add", "build", "exec", "install", "lint", "run", "test", "typecheck", "update"],
        "docker" | "podman" => &[
            "build", "compose", "exec", "images", "inspect", "logs", "ps", "pull", "push", "run", "start", "stop",
        ],
        "go" => &["build", "fmt", "get", "list", "mod", "run", "test", "vet"],
        "pip" | "pip3" | "uv" => &[
            "add",
            "freeze",
            "install",
            "list",
            "pip",
            "run",
            "show",
            "sync",
            "uninstall",
            "venv",
        ],
        "kubectl" => &["apply", "describe", "exec", "get", "logs", "rollout"],
        _ => return false,
    };
    verbs.contains(&verb)
}

/// Tokenize the first simple command for display, without evaluating shell
/// syntax. Preserve a quoted script so an explicit shell -c can unwrap it.
fn shell_words(script: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = script.trim_start().chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some('\''), _) => word.push(c),
            (Some('"'), '\\') => {
                let escaped = chars.next()?;
                if !matches!(escaped, '"' | '\\' | '$' | '`' | '\n') {
                    word.push('\\');
                }
                if escaped != '\n' {
                    word.push(escaped);
                }
            }
            (Some(_), _) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                let escaped = chars.next()?;
                if escaped != '\n' {
                    word.push(escaped);
                    started = true;
                }
            }
            (None, '\n' | ';' | '|' | '&' | '<' | '>' | '(' | ')') => break,
            (None, '#') if !started => break,
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, _) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_previews_show_recognized_verbs_and_drop_arguments() {
        for (command, expected) in [
            (json!("cargo test --all"), "cargo test"),
            (
                json!("GIT_PAGER=cat sudo -u build env TOKEN='secret word' /usr/bin/git commit -m 'private message'"),
                "git commit",
            ),
            (json!("time nice -n 2 command bash -lc 'cargo test && echo secret'"), "cargo test"),
            (json!(["/bin/sh", "-c", "git status | head"]), "git status"),
            (json!(["/work/bin/cargo", "test", "--all"]), "cargo test"),
            (json!(r#""/some dir/git" show; echo secret"#), "git show"),
            (json!("curl -H 'Authorization: secret' https://example.com"), "curl"),
            (json!("python3 x.py"), "python3"),
            (json!("echo secret"), "echo"),
            (json!("git secret"), "git"),
            (json!("export TOKEN=secret"), "export"),
            (json!("ssh username"), "ssh"),
        ] {
            assert_eq!(command_preview(&command).as_deref(), Some(expected), "{command}");
        }
        for command in [
            json!(""),
            json!("sudo -u user"),
            json!("cargo 'unclosed"),
            json!("$PROGRAM test"),
            json!(["bash", "-lc"]),
            json!({}),
        ] {
            assert_eq!(command_preview(&command), None, "{command}");
        }
    }

    #[test]
    fn tool_labels_use_only_names_and_safe_verbs() {
        let patch = "*** Begin Patch\n*** Update File: /project/src/token.rs\n@@\n-old\n+secret\n*** Add File: /project/second.rs\n+x\n*** End Patch";
        let input = json!({"file_path": "/project/src/token.rs"});
        for (tool, input, expected) in [
            ("Bash", json!({"command": "cargo test --private"}), "Running cargo test"),
            ("exec_command", json!({"cmd": ["cargo", "test"]}), "Running cargo test"),
            ("shell", json!({"command": "git status -sb"}), "Running git status"),
            ("local_shell", json!({"command": ""}), "Running a command"),
            ("Read", input.clone(), "Reading token.rs"),
            (
                "NotebookRead",
                json!({"notebook_path": "/project/report.ipynb"}),
                "Reading report.ipynb",
            ),
            ("Edit", input.clone(), "Editing token.rs"),
            ("MultiEdit", input.clone(), "Editing token.rs"),
            ("Write", input.clone(), "Editing token.rs"),
            ("NotebookEdit", input, "Editing token.rs"),
            ("apply_patch", json!({"command": patch}), "Editing token.rs"),
            ("Grep", json!({}), "Searching"),
            ("Glob", json!({}), "Searching"),
            ("search_files", json!({}), "Searching"),
            ("WebFetch", json!({}), "Searching the web"),
            ("WebSearch", json!({}), "Searching the web"),
            ("web_search", json!({}), "Searching the web"),
            ("Task", json!({}), "Running a subagent"),
            ("Agent", json!({}), "Running a subagent"),
            ("spawn_agent", json!({}), "Running a subagent"),
            ("TodoWrite", json!({}), "Planning"),
            ("update_plan", json!({}), "Planning"),
            ("mcp__server-name__write", json!({}), "Using server-name"),
            ("Other", json!({}), "Using Other"),
        ] {
            assert_eq!(
                tool_step("codex", &json!({"tool_name": tool, "tool_input": input})).as_deref(),
                Some(expected),
                "{tool}"
            );
        }
        assert_eq!(tool_step("gemini", &json!({"tool_name": "Bash"})), None);
        assert_eq!(tool_step("claude", &json!({"tool_name": "AskUserQuestion"})), None);
        assert_eq!(
            sanitize_step(&format!("\n\x07{}\nprivate", "é".repeat(50)))
                .unwrap()
                .chars()
                .count(),
            48
        );
        assert_eq!(sanitize_step("hello\u{2028}world\nprivate").as_deref(), Some("hello"));
    }
}
