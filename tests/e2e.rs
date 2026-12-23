//! End-to-end tests against the real GTK app, real PTYs and real shells.
//!
//! Needs a display. Run with:  xvfb-run -a cargo test --test e2e -- --nocapture
//! Without DISPLAY/WAYLAND_DISPLAY the tests are skipped (and say so).
// Linux only: needs X11/Xvfb, xdotool and /proc.
#![cfg(target_os = "linux")]

use oxishell::ipc::call_at;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Env {
    root: PathBuf,
    socket: PathBuf,
    /// App processes to kill if a test panics before stopping them.
    apps: std::cell::RefCell<Vec<u32>>,
}

impl Env {
    fn new(name: &str) -> Env {
        // Keep paths short: Unix socket paths are limited to 108 bytes.
        let root = PathBuf::from(format!("/tmp/oxishell-e2e-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["config/oxishell", "state", "run", "home"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::set_permissions(root.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("run/oxishell/oxishell.sock");
        let e = Env {
            root,
            socket,
            apps: Default::default(),
        };
        e.write_config("allow_send = true");
        e
    }

    fn write_config(&self, ipc_extra: &str) {
        std::fs::write(
            self.root.join("config/oxishell/config.toml"),
            format!(
                "[ipc]\n{ipc_extra}\n[notifications]\ndesktop = false\n[terminal]\nshell = \"/bin/bash\"\n[session]\nreplay_lines = 200\n"
            ),
        )
        .unwrap();
    }

    fn start(&self) -> Child {
        let child = Command::new(env!("CARGO_BIN_EXE_oxishell"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("HOME", self.root.join("home"))
            .env("OXISHELL_NON_UNIQUE", "1")
            .env("GSETTINGS_BACKEND", "memory")
            .env("PS1", "$ ")
            .env_remove("OXISHELL_SOCKET")
            .env_remove("OXISHELL_PANE_ID")
            .current_dir(self.root.join("home"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.apps.borrow_mut().push(child.id());
        let t = Instant::now();
        while call_at(&self.socket, "ping", json!({})).is_err() {
            // Generous: the first GTK start in a fresh D-Bus session may wait on portal activation.
            assert!(t.elapsed() < Duration::from_secs(40), "app did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        child
    }

    fn call(&self, m: &str, p: Value) -> Result<Value, String> {
        call_at(&self.socket, m, p)
    }

    fn ok(&self, m: &str, p: Value) -> Value {
        self.call(m, p).unwrap_or_else(|e| panic!("{m} failed: {e}"))
    }

    fn cli(&self, args: &[&str], pane: Option<u64>) -> (bool, String) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_oxi"));
        c.args(args).env("OXISHELL_SOCKET", &self.socket).env_remove("OXISHELL_PANE_ID");
        if let Some(p) = pane {
            c.env("OXISHELL_PANE_ID", p.to_string());
        }
        let o = c.output().unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr),
        )
    }

    fn start_agent_fixture(&self, pane: u64, agent: &str) {
        let bin = self.root.join(agent);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let ready = format!("fixture started {nonce}");
        std::fs::write(
            &bin,
            format!("#!/bin/bash\nprintf '%s\\n' '{ready}'\nwhile read -r line && [[ $line == bell ]]; do printf '\\a'; done\n"),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        self.ok("pane.send", json!({"pane": pane, "text": format!("{}\r", bin.display())}));
        self.wait_text(pane, &format!("\n{ready}"));
    }

    fn hook_stdout(&self, command: &str, pane: Option<u64>, payload: Value) -> String {
        use std::io::Write;
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command])
            .env("OXISHELL_SOCKET", &self.socket)
            .env("CODEX_HOME", self.root.join("home/custom-codex"))
            .env_remove("OXISHELL_PANE_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(pane) = pane {
            cmd.env("OXISHELL_PANE_ID", pane.to_string());
        }
        let mut child = cmd.spawn().unwrap();
        // Outside oxishell the hook can exit before reading stdin.
        let _ = child.stdin.take().unwrap().write_all(payload.to_string().as_bytes());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn hook(&self, command: &str, pane: Option<u64>, payload: Value) {
        let stdout = self.hook_stdout(command, pane, payload);
        assert!(stdout.is_empty(), "unexpected stdout: {stdout:?}");
    }

    fn wait_notifications(&self, count: usize) -> Value {
        let start = Instant::now();
        loop {
            let notes = self.ok("notification.list", json!({}));
            if notes.as_array().unwrap().len() >= count {
                return notes;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "waiting for {count} notifications: {notes}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn read(&self, pane: u64) -> String {
        self.ok("pane.read", json!({"pane": pane, "lines": 500}))["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Wait until the pane's text contains `needle`.
    fn wait_text(&self, pane: u64, needle: &str) -> String {
        self.wait_text_for(pane, needle, 10)
    }

    fn wait_text_for(&self, pane: u64, needle: &str, secs: u64) -> String {
        let t = Instant::now();
        loop {
            let text = self.read(pane);
            if text.contains(needle) {
                return text;
            }
            assert!(
                t.elapsed() < Duration::from_secs(secs),
                "pane {pane} never showed {needle:?}; text:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn panes(&self) -> Vec<Value> {
        self.ok("pane.list", json!({})).as_array().unwrap().clone()
    }

    fn pid_of(&self, pane: u64) -> i32 {
        let t = Instant::now();
        loop {
            if let Some(pid) = self.panes().iter().find(|p| p["id"] == pane).and_then(|p| p["pid"].as_i64()) {
                return pid as i32;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "pane {pane} has no pid");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&self, mut child: Child) {
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "app ignored SIGTERM");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for pid in self.apps.borrow().iter() {
            unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn alive(pid: i32) -> bool {
    // Zombies count as dead.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| !s.rsplit_once(')').is_some_and(|(_, r)| r.trim_start().starts_with('Z')))
}

fn wait_dead(pid: i32) -> bool {
    let t = Instant::now();
    while alive(pid) {
        if t.elapsed() > Duration::from_secs(6) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn have_display() -> bool {
    let ok = std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if !ok {
        eprintln!("SKIPPED: no display; run under `xvfb-run -a cargo test --test e2e`");
    }
    ok
}

fn first_pane(e: &Env) -> u64 {
    e.panes()[0]["id"].as_u64().unwrap()
}

#[test]
fn terminal_workspaces_splits_notifications_and_restore() {
    if !have_display() {
        return;
    }
    let e = Env::new("main");
    let app = e.start();

    // Socket is private.
    let mode = std::fs::metadata(&e.socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let dmode = std::fs::metadata(e.socket.parent().unwrap()).unwrap().permissions().mode() & 0o777;
    assert_eq!(dmode, 0o700);

    // --- Phase 2: a real shell; input sent before the PTY exists is not lost.
    let p1 = first_pane(&e);
    e.ok(
        "pane.send",
        json!({"pane": p1, "text": "echo RESULT=$((6*7)) PANE=$OXISHELL_PANE_ID\r"}),
    );
    e.wait_text(p1, &format!("RESULT=42 PANE={p1}"));
    e.ok(
        "pane.send",
        json!({"pane": p1, "text": "printf '\\033[31mred\\033[0m \\u00e9\\u4e2d\\n'\r"}),
    );
    let t = e.wait_text(p1, "red é中");
    assert!(!t.contains('\u{1b}'), "read text must be plain");
    // Tab completion through the real readline.
    e.ok("pane.send", json!({"pane": p1, "text": "ech\t COMPLETED\r"}));
    e.wait_text(p1, "\nCOMPLETED");

    // --- Phase 4: splits with independent shells.
    let p2 = e.ok("pane.split", json!({"pane": p1, "direction": "right"}))["pane"]
        .as_u64()
        .unwrap();
    let p3 = e.ok("pane.split", json!({"pane": p2, "direction": "down"}))["pane"]
        .as_u64()
        .unwrap();
    let (pid1, pid2, pid3) = (e.pid_of(p1), e.pid_of(p2), e.pid_of(p3));
    assert!(pid1 != pid2 && pid2 != pid3);
    let ws = e.ok("workspace.list", json!({}));
    assert_eq!(ws[0]["panes"], json!([p1, p2, p3]));
    assert_eq!(ws[0]["layout"]["type"], "split");
    e.ok("pane.send", json!({"pane": p3, "text": "echo in-p3\r"}));
    e.wait_text(p3, "\nin-p3");
    assert!(!e.read(p2).contains("in-p3"));
    assert!(e.call("pane.split", json!({"pane": p1, "direction": "diagonal"})).is_err());

    // --- Phase 2.9 / 4.7: running programs block close without force; force cleans up.
    e.ok("pane.send", json!({"pane": p3, "text": "sleep 300\r"}));
    std::thread::sleep(Duration::from_millis(500));
    let err = e.call("pane.close", json!({"pane": p3})).unwrap_err();
    assert!(err.contains("running"), "{err}");
    e.ok("pane.close", json!({"pane": p3, "force": true}));
    assert!(wait_dead(pid3), "shell of closed pane still alive");
    // Shell exiting on its own closes its pane.
    e.ok("pane.send", json!({"pane": p2, "text": "exit\r"}));
    let t = Instant::now();
    while e.panes().iter().any(|p| p["id"] == p2) {
        assert!(t.elapsed() < Duration::from_secs(5), "pane did not close after exit");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(wait_dead(pid2));

    // --- Phase 3: workspaces stay alive in the background.
    let w1 = ws[0]["id"].as_u64().unwrap();
    let created = e.ok("workspace.create", json!({"name": "Frontend", "cwd": "/tmp"}));
    let (w2, p4) = (created["workspace"].as_u64().unwrap(), created["pane"].as_u64().unwrap());
    // Regression: right after switching workspaces, a notification for a pane in the
    // now-hidden workspace must stay unread (stale GTK focus events used to mark it read).
    e.ok("notify", json!({"pane": p1, "title": "background", "body": ""}));
    std::thread::sleep(Duration::from_millis(800));
    assert!(e.panes().into_iter().find(|p| p["id"] == p1).unwrap()["unread"].as_u64().unwrap() >= 1);
    e.ok("pane.send", json!({"pane": p1, "text": "echo background-ok\r"}));
    e.wait_text(p1, "\nbackground-ok");
    e.ok("pane.send", json!({"pane": p4, "text": "pwd\r"}));
    e.wait_text(p4, "\n/tmp");
    e.ok("workspace.rename", json!({"workspace": w1, "name": "Backend"}));
    assert!(e.call("workspace.rename", json!({"workspace": w1, "name": "   "})).is_err());
    e.ok("workspace.move", json!({"workspace": w2, "index": 0}));
    let ws = e.ok("workspace.list", json!({}));
    assert_eq!(ws[0]["name"], "Frontend");
    assert_eq!(ws[1]["name"], "Backend");
    e.ok("workspace.select", json!({"workspace": w1}));
    assert_eq!(e.ok("workspace.list", json!({}))[1]["active"], true);
    let w3 = e.ok("workspace.create", json!({"name": "Temp"}))["workspace"].as_u64().unwrap();
    e.ok("workspace.close", json!({"workspace": w3}));
    assert_eq!(e.ok("workspace.list", json!({})).as_array().unwrap().len(), 2);

    // --- Phases 7/8: notifications and agent events via the real CLI.
    let (ok, out) = e.cli(&["notify", "-t", "Build done", "-b", "all green"], Some(p4));
    assert!(ok, "{out}");
    let (ok, out) = e.cli(
        &["agent-event", "--agent", "claude", "--state", "waiting", "--message", "Permission"],
        Some(p4),
    );
    assert!(ok, "{out}");
    let (ok, _) = e.cli(
        &["agent-event", "--agent", "codex", "--state", "idle", "--message", "done"],
        Some(p1),
    );
    assert!(ok);
    // Outside oxishell the hook is a silent success.
    let (ok, out) = e.cli(&["agent-event", "--agent", "claude", "--state", "idle"], None);
    assert!(ok && out.is_empty());
    let notes = e.ok("notification.list", json!({}));
    let titles: Vec<&str> = notes.as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap()).collect();
    assert!(
        titles.contains(&"Build done") && titles.contains(&"Claude Code needs input") && titles.contains(&"Codex finished"),
        "{titles:?}"
    );
    let p4info = e.panes().into_iter().find(|p| p["id"] == p4).unwrap();
    assert_eq!(p4info["agent"]["state"], "waiting");
    // p4 is not focused (Backend is active), so it has unread items.
    assert!(p4info["unread"].as_u64().unwrap() >= 1);
    // Jump goes to the newest unread notification's pane and marks it read.
    // (Whether the focused pane's own notification is unread depends on window focus.)
    let expected = notes
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|n| n["read"] == false && n["pane"].is_u64())
        .unwrap()["pane"]
        .clone();
    assert_eq!(e.ok("notification.jump", json!({}))["pane"], expected);
    assert_eq!(e.panes().into_iter().find(|p| p["id"] == expected).unwrap()["unread"], 0);

    // --- Phase 6: metadata (port of a listening process in the pane).
    e.ok(
        "pane.send",
        json!({"pane": p4, "text": "python3 -m http.server 38419 --bind 127.0.0.1\r"}),
    );
    let t = Instant::now();
    loop {
        let ports = e.panes().into_iter().find(|p| p["id"] == p4).unwrap()["ports"].clone();
        if ports.as_array().is_some_and(|a| a.contains(&json!(38419))) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "port never detected: {ports}");
        std::thread::sleep(Duration::from_millis(250));
    }
    e.ok("pane.send", json!({"pane": p4, "text": "\u{3}"})); // Ctrl+C

    // The checks below are about the visible workspace (3 s cadence); background
    // workspaces are refreshed on the 15 s pass. Which workspace is shown here
    // depends on the notification jump above, so pick p4's explicitly.
    e.ok("workspace.select", json!({"workspace": w2}));
    e.ok("pane.send", json!({"pane": p4, "text": "echo FG-SERVER-GONE\r"}));
    e.wait_text(p4, "\nFG-SERVER-GONE");
    let pane_info = |key: &str| e.panes().into_iter().find(|p| p["id"] == p4).unwrap()[key].clone();
    // A server started in the background from an idle prompt shows up quickly.
    e.ok(
        "pane.send",
        json!({"pane": p4, "text": "python3 -m http.server 38420 --bind 127.0.0.1 &\r"}),
    );
    let t = Instant::now();
    loop {
        let ports = pane_info("ports");
        if ports.as_array().is_some_and(|a| a.contains(&json!(38420))) {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(8),
            "background server port not detected in 8 s: {ports}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    e.ok("pane.send", json!({"pane": p4, "text": "kill %1\r"}));

    // Git status does not lag after a command, even after a long idle stretch
    // (the cached result's lifetime has grown to its cap by then).
    let repo = e.root.join("home/gitrepo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let st = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("README"), "e2e\n").unwrap();
    git(&["add", "README"]);
    git(&[
        "-c",
        "user.name=e2e",
        "-c",
        "user.email=e2e@example.com",
        "commit",
        "-q",
        "-m",
        "init",
    ]);
    e.ok("pane.send", json!({"pane": p4, "text": format!("cd {}\r", repo.display())}));
    let t = Instant::now();
    while pane_info("git")["changes"] != json!(0) {
        assert!(t.elapsed() < Duration::from_secs(10), "clean repo not seen: {}", pane_info("git"));
        std::thread::sleep(Duration::from_millis(250));
    }
    // With 3 s ticks the lookups back off at about 0, 6, 18 and 39 s; from
    // there the 30 s cap holds until about 69 s. (35 s would still be inside
    // the 20 s step, whose expiry at 39 s would hide a missed prompt signal.)
    std::thread::sleep(Duration::from_secs(45));
    e.ok("pane.send", json!({"pane": p4, "text": "touch newfile\r"}));
    let t = Instant::now();
    while pane_info("git")["changes"] != json!(1) {
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "git change not shown within 4 s: {}",
            pane_info("git")
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // Back to /tmp, as the restore check below expects.
    e.ok("pane.send", json!({"pane": p4, "text": "cd /tmp\r"}));
    let t = Instant::now();
    while !pane_info("git").is_null() {
        assert!(t.elapsed() < Duration::from_secs(10), "pane stayed in the repo");
        std::thread::sleep(Duration::from_millis(250));
    }

    // --- Phase 10: SIGTERM saves; restart restores layout, names, scrollback, agent session.
    e.ok("pane.send", json!({"pane": p1, "text": "echo SAVED-MARKER\r"}));
    e.wait_text(p1, "\nSAVED-MARKER");
    let p1_pid = e.pid_of(p1);
    e.stop(app);
    assert!(wait_dead(p1_pid), "shell survived app exit");
    assert!(!e.socket.exists(), "socket left behind");
    let app = e.start();
    let ws = e.ok("workspace.list", json!({}));
    let names: Vec<&str> = ws.as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Frontend", "Backend"]);
    let text = e.wait_text(p1, "restored output above");
    assert!(text.contains("SAVED-MARKER"), "{text}");
    // The restored text is display-only: the old command did not re-run.
    assert_eq!(text.matches("SAVED-MARKER").count(), 2, "echo line + output, once each:\n{text}");
    e.ok("pane.send", json!({"pane": p4, "text": "pwd\r"}));
    e.wait_text(p4, "\n/tmp");

    // --- Phase 9.8: send can be disabled.
    e.stop(app);
    e.write_config("allow_send = false");
    let app = e.start();
    let err = e.call("pane.send", json!({"pane": p1, "text": "x"})).unwrap_err();
    assert!(err.contains("disabled"), "{err}");
    e.stop(app);

    // --- Phase 10.10: corrupt session file -> fresh start, file set aside.
    let sess = e.root.join("state/oxishell/session.json");
    std::fs::write(&sess, "{\"version\":1,\"state\":{\"worksp").unwrap();
    let app = e.start();
    assert_eq!(e.ok("workspace.list", json!({})).as_array().unwrap().len(), 1);
    assert!(e.root.join("state/oxishell/session.json.corrupt").exists());
    e.stop(app);
}

#[test]
fn codex_tool_step_ipc_drops_command_arguments_and_times_out_silently() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;

    let e = Env::new("stepwire");
    std::fs::create_dir_all(e.socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&e.socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("step connection: {e}"),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        // A busy desktop leaves the request unanswered. The hook must close
        // the connection well before the normal IPC timeout.
        assert_eq!(reader.read_line(&mut String::new()).unwrap(), 0);
        line
    });
    let mut hooks = json!({});
    oxishell::agents::install_nested(&mut hooks, "codex", env!("CARGO_BIN_EXE_oxi")).unwrap();
    let command = hooks["hooks"]["PreToolUse"][1]["hooks"][0]["command"].as_str().unwrap();
    e.hook(
        command,
        Some(1),
        json!({
            "hook_event_name": "PreToolUse", "session_id": "s1", "turn_id": "t1", "tool_name": "Bash",
            "tool_input": {"command": "git status -- fixture-secret", "description": "fixture-secret"},
            "message": "fixture-secret", "prompt": "fixture-secret"
        }),
    );
    let line = server.join().unwrap();
    assert!(!line.contains("fixture-secret"));
    let request: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(request["method"], "agent.event");
    assert_eq!(request["params"]["hook_event"], "tool_start");
    assert_eq!(request["params"]["step"], "Running git status");
    assert!(request["params"]["message"].is_null());
}

#[test]
fn codex_sessions_report_to_their_own_panes() {
    if !have_display() {
        return;
    }
    let e = Env::new("codex-panes");
    let home = e.root.join("home");
    let cli = env!("CARGO_BIN_EXE_oxi");
    let settings = oxishell::agents::install_codex("", cli).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(home.join(".codex/config.toml"), &settings).unwrap();
    let hooks: toml::Table = toml::from_str(&settings).unwrap();
    let hook = |event: &str| hooks["hooks"][event][0]["hooks"][0]["command"].as_str().unwrap();
    std::fs::write(home.join(".bashrc"), "export PATH=\"$HOME:$PATH\"\n").unwrap();
    let bin = home.join("codex");
    std::fs::write(
        &bin,
        format!(
            r#"#!/bin/bash
if [[ $1 == --help ]]; then echo '  --no-daemon'; exit; fi
[[ $1 == --no-daemon ]] || exit 1
printf '{{"hook_event_name":"UserPromptSubmit","session_id":"session-%s","turn_id":"1"}}' "$OXISHELL_PANE_ID" | {}
echo fixture-running
read -r
printf '{{"hook_event_name":"Stop","session_id":"session-%s","turn_id":"1"}}' "$OXISHELL_PANE_ID" | {}
echo fixture-done
read -r
"#,
            hook("UserPromptSubmit"),
            hook("Stop")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let app = e.start();
    let first = first_pane(&e);
    let second = e.ok("pane.split", json!({"pane": first, "direction": "right"}))["pane"]
        .as_u64()
        .unwrap();
    let state = |pane: u64| e.panes().into_iter().find(|p| p["id"] == pane).unwrap()["agent"]["state"].clone();
    for (pane, command) in [(first, "codex"), (second, "codex resume session-2")] {
        e.ok("pane.send", json!({"pane": pane, "text": format!("{command}\r")}));
        e.wait_text(pane, "fixture-running");
        assert_eq!(state(pane), "running");
    }
    e.ok("pane.send", json!({"pane": first, "text": "\r"}));
    e.wait_text(first, "fixture-done");
    assert_eq!(state(first), "idle");
    assert_eq!(state(second), "running");
    e.stop(app);
}

#[test]
fn codex_hooks_install_lifecycle_and_uninstall() {
    if !have_display() {
        return;
    }
    let e = Env::new("codex");
    let codex_dir = e.root.join("home/custom-codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let config = codex_dir.join("config.toml");
    let original = "model = \"custom-model\"\nnotify = [\"user-notifier\"]\n";
    std::fs::write(&config, original).unwrap();
    let manage = |action: &str| {
        Command::new(env!("CARGO_BIN_EXE_oxi"))
            .args(["hooks", action, "codex"])
            .env("CODEX_HOME", &codex_dir)
            .output()
            .unwrap()
    };
    let installed = manage("install");
    assert!(installed.status.success(), "{:?}", installed);
    let report: Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert!(report["installed"][0]["note"].as_str().unwrap().contains("/hooks"));
    assert_eq!(report["installed"][0]["file"], config.to_string_lossy().as_ref());
    assert_eq!(
        std::fs::read_to_string(config.with_extension("toml.oxishell.bak")).unwrap(),
        original
    );
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(manage("install").status.success());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    let doc: toml::Table = toml::from_str(&text).unwrap();

    let app = e.start();
    let pane = first_pane(&e);
    e.start_agent_fixture(pane, "codex");
    e.ok("workspace.create", json!({"name": "Other workspace"}));
    let send = |event: &str, extra: Value, inside: bool| {
        let command = doc["hooks"][event][0]["hooks"][0]["command"].as_str().unwrap();
        let mut payload = json!({"session_id": "codex-session-42", "hook_event_name": event, "turn_id": "turn-1"});
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.hook(command, inside.then_some(pane), payload);
    };
    let assert_state = |state: &str| {
        let info = e.panes().into_iter().find(|p| p["id"] == pane).unwrap();
        assert_eq!(info["agent"]["agent"], "codex");
        assert_eq!(info["agent"]["state"], state);
    };

    send("SessionStart", json!({"source": "startup"}), true);
    assert_state("idle");
    send("UserPromptSubmit", json!({}), true);
    assert_state("running");
    assert!(e.ok("notification.list", json!({})).as_array().unwrap().is_empty());
    send(
        "PermissionRequest",
        json!({"tool_name": "Bash", "tool_use_id": "bash-1", "tool_input": {"description": "Allow this command?"}}),
        true,
    );
    assert_state("running");
    assert_eq!(e.ok("notification.list", json!({})), json!([]));
    let notes = e.wait_notifications(1);
    assert_state("waiting");
    assert_eq!(notes[0]["title"], "Codex needs input");
    assert_eq!(notes[0]["body"], "Allow this command?");
    assert_eq!(notes[0]["read"], false);
    send("PermissionRequest", json!({"tool_name": "Bash", "tool_use_id": "bash-1"}), true);
    send("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "other-tool"}), true);
    send("PreModelRequest", json!({"agent_id": "subagent-1"}), true);
    assert_state("waiting");
    assert_eq!(e.ok("notification.list", json!({})).as_array().unwrap().len(), 1);
    send("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "bash-1"}), true);
    assert_state("running");
    assert_eq!(e.ok("notification.list", json!({}))[0]["read"], true);
    send("PreToolUse", json!({"tool_name": "Bash"}), true);
    assert_state("running");
    send(
        "PreToolUse",
        json!({"tool_name": "request_user_input", "tool_input": {"questions": [{"question": "Which option?"}]}}),
        true,
    );
    assert_eq!(e.wait_notifications(2)[1]["body"], "Which option?");
    assert_state("waiting");
    send("PreModelRequest", json!({}), true);
    assert_state("running");
    send("Stop", json!({"last_assistant_message": "Implemented the change"}), true);
    send("PostToolUse", json!({"tool_name": "Bash"}), true);
    send("PreModelRequest", json!({}), true);
    send("Stop", json!({"last_assistant_message": "Duplicate completion"}), true);
    assert_state("idle");
    let notes = e.ok("notification.list", json!({}));
    assert_eq!(notes.as_array().unwrap().len(), 3);
    assert_eq!(notes[2]["title"], "Codex finished");
    assert_eq!(notes[2]["body"], "Implemented the change");
    send("UserPromptSubmit", json!({}), false);
    assert_state("idle");
    send("UserPromptSubmit", json!({}), true);
    send("Interrupt", json!({}), true);
    assert_state("ended");
    send("SessionEnd", json!({}), true);
    assert_state("ended");
    assert_eq!(e.ok("notification.list", json!({})).as_array().unwrap().len(), 3);

    // Codex can disconnect without SessionEnd. The shell regains the PTY even
    // though the detached thread can still emit hooks with the old pane id.
    send("UserPromptSubmit", json!({"turn_id": "turn-2"}), true);
    let command = "printf fixture-secret";
    send(
        "PermissionRequest",
        json!({"turn_id": "turn-2", "tool_name": "Bash",
            "tool_input": {"command": command, "description": format!("Allow {command}?")}}),
        true,
    );
    let notes = e.wait_notifications(4);
    assert_eq!(notes[3]["title"], "Codex needs input");
    assert_eq!(notes[3]["body"], "");
    assert!(!notes.to_string().contains("fixture-secret"));
    assert!(!e.panes().iter().any(|p| p.to_string().contains("fixture-secret")));
    assert_state("waiting");
    e.ok("pane.send", json!({"pane": pane, "text": "\r"}));
    wait_field(&e, pane, "agent", &Value::Null);
    wait_field(&e, pane, "detected_agent", &Value::Null);
    send("PermissionRequest", json!({"turn_id": "turn-2"}), true);
    send("Stop", json!({"turn_id": "turn-2"}), true);
    e.ok(
        "agent.event",
        json!({"pane": pane, "agent": "codex", "session": "codex-session-42", "state": "waiting"}),
    );
    assert_eq!(e.panes().into_iter().find(|p| p["id"] == pane).unwrap()["agent"], Value::Null);
    let notes = e.ok("notification.list", json!({}));
    assert_eq!(notes.as_array().unwrap().len(), 4);
    assert_eq!(notes[3]["read"], true);

    e.start_agent_fixture(pane, "codex");
    let (ok, out) = e.cli(
        &[
            "agent-event",
            "--agent",
            "codex",
            "--codex-json",
            r#"{"type":"agent-turn-complete","thread-id":"codex-session-42","last-assistant-message":"Legacy completion"}"#,
        ],
        Some(pane),
    );
    assert!(ok && out.is_empty());
    assert_state("idle");
    assert_eq!(e.ok("notification.list", json!({}))[4]["body"], "Legacy completion");
    e.stop(app);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(e.root.join("state/oxishell/session.json")).unwrap()).unwrap();
    assert_eq!(saved["panes"][pane.to_string()]["agent_session"], "codex-session-42");

    assert!(manage("uninstall").status.success());
    assert_eq!(
        toml::from_str::<toml::Table>(&std::fs::read_to_string(&config).unwrap()).unwrap(),
        toml::from_str::<toml::Table>(original).unwrap()
    );
    std::fs::write(&config, "{broken").unwrap();
    assert!(!manage("install").status.success());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "{broken");
}

#[test]
fn codex_background_threads_do_not_take_over_the_pane() {
    if !have_display() {
        return;
    }
    let e = Env::new("codex-background");
    let settings = oxishell::agents::install_codex("", env!("CARGO_BIN_EXE_oxi")).unwrap();
    let doc: toml::Table = toml::from_str(&settings).unwrap();
    let app = e.start();
    let pane = first_pane(&e);
    e.start_agent_fixture(pane, "codex");
    let send = |event: &str, session: &str, turn: &str, transcript: Value| {
        let command = doc["hooks"][event][0]["hooks"][0]["command"].as_str().unwrap();
        e.hook(
            command,
            Some(pane),
            json!({"session_id": session, "hook_event_name": event, "turn_id": turn, "source": "startup", "transcript_path": transcript}),
        );
    };
    let state = || e.panes().into_iter().find(|p| p["id"] == pane).unwrap()["agent"]["state"].clone();
    let saved = json!("/home/u/.codex/sessions/rollout.jsonl");
    // Codex's memory writer starts a thread of its own inside the same
    // process. It is never saved, and never reports that it stopped.
    let memory_writer = || {
        send("SessionStart", "memory", "memory-1", Value::Null);
        send("UserPromptSubmit", "memory", "memory-1", Value::Null);
    };
    send("SessionStart", "main", "turn-1", saved.clone());
    send("UserPromptSubmit", "main", "turn-1", saved.clone());
    memory_writer();
    assert_eq!(state(), "running");
    send("Stop", "main", "turn-1", saved.clone());
    assert_eq!(state(), "idle", "the turn's own Stop still counts");
    memory_writer();
    assert_eq!(state(), "idle", "a finished turn stays finished");
    // A new conversation in the same Codex process does take over.
    send("SessionStart", "second", "turn-2", saved.clone());
    send("UserPromptSubmit", "second", "turn-2", saved.clone());
    assert_eq!(state(), "running");
    send("Stop", "second", "turn-2", saved);
    assert_eq!(state(), "idle");
    e.stop(app);
}

#[test]
fn codex_automatic_review_waits_for_a_terminal_prompt() {
    if !have_display() {
        return;
    }
    let e = Env::new("codexreview");
    let codex = e.root.join("home/custom-codex");
    let sessions = codex.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let transcript = sessions.join("rollout-fixture.jsonl");
    // A per-turn override wins over the configured default reviewer.
    std::fs::write(codex.join("config.toml"), "approvals_reviewer = 'user'\n").unwrap();
    std::fs::write(
        &transcript,
        concat!(
            "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"review-turn\",\"approvals_reviewer\":\"auto_review\"}}\n",
            "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"other-turn\",\"approvals_reviewer\":\"user\"}}\n"
        ),
    )
    .unwrap();
    let app = e.start();
    let pane = first_pane(&e);
    e.start_agent_fixture(pane, "codex");
    e.ok("workspace.create", json!({"name": "Other workspace"}));
    let command = format!(
        "{} agent-event --agent codex --stdin-json",
        oxishell::agents::shell_quote(env!("CARGO_BIN_EXE_oxi"))
    );
    let send = |event, tool| {
        e.hook(
            &command,
            Some(pane),
            json!({
                "hook_event_name": event, "session_id": "test-session", "turn_id": "review-turn",
                "transcript_path": transcript, "tool_name": "Bash", "tool_use_id": tool,
                "tool_input": {"description": "Permission for the operation"}
            }),
        );
    };

    send("UserPromptSubmit", "");
    send("PermissionRequest", "automatic");
    // An automatic review can take longer than the grace period for a prompt.
    std::thread::sleep(Duration::from_millis(2250));
    assert_eq!(e.ok("notification.list", json!({})), json!([]));
    assert_eq!(e.panes().iter().find(|p| p["id"] == pane).unwrap()["agent"]["state"], "running");
    send("PostToolUse", "automatic");

    // Codex's terminal bell marks a prompt routed to the user during auto-review.
    send("PermissionRequest", "human-checkpoint");
    e.ok("pane.send", json!({"pane": pane, "text": "bell\r"}));
    let notes = e.wait_notifications(1);
    assert_eq!(notes[0]["title"], "Codex needs input");
    assert_eq!(notes[0]["body"], "Permission for the operation");
    send("PostToolUse", "human-checkpoint");
    assert_eq!(e.ok("notification.list", json!({}))[0]["read"], true);
    e.stop(app);
}

#[test]
fn claude_hooks_only_alert_for_input_and_completion() {
    if !have_display() {
        return;
    }
    let e = Env::new("claudeevents");
    let app = e.start();
    let pane = first_pane(&e);
    e.start_agent_fixture(pane, "claude");
    e.ok("workspace.create", json!({"name": "Other workspace"}));
    let mut settings = json!({});
    oxishell::agents::install_nested(&mut settings, "claude", env!("CARGO_BIN_EXE_oxi")).unwrap();
    let send = |event: &str, extra: Value| {
        let command = settings["hooks"][event][0]["hooks"][0]["command"].as_str().unwrap();
        let mut payload = json!({"session_id": "claude-session-1", "hook_event_name": event});
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.hook(command, Some(pane), payload);
    };
    let notes = || e.ok("notification.list", json!({})).as_array().unwrap().clone();
    let state = || e.panes().into_iter().find(|p| p["id"] == pane).unwrap()["agent"]["state"].clone();

    send("UserPromptSubmit", json!({}));
    for kind in ["idle_prompt", "auth_success", "agent_completed", "plugin_notification"] {
        send(
            "Notification",
            json!({"notification_type": kind, "message": "Skipped notification"}),
        );
    }
    assert_eq!(state(), "running");
    assert!(notes().is_empty());
    send(
        "Notification",
        json!({"notification_type": "permission_prompt", "message": "Permission needed"}),
    );
    send(
        "Notification",
        json!({"notification_type": "permission_prompt", "message": "Permission needed"}),
    );
    assert_eq!(state(), "waiting");
    assert_eq!(notes().len(), 1);
    assert_eq!(notes()[0]["read"], false);
    send("PostToolUseFailure", json!({"tool_name": "Bash"}));
    assert_eq!(state(), "running");
    assert_eq!(notes()[0]["read"], true);

    send(
        "PreToolUse",
        json!({"tool_name": "AskUserQuestion", "tool_use_id": "blocked-question"}),
    );
    send("PostToolUseFailure", json!({"tool_use_id": "blocked-question"}));
    assert_eq!(state(), "running");
    assert_eq!(notes().len(), 1);

    send(
        "PreToolUse",
        json!({"tool_name": "AskUserQuestion", "tool_use_id": "question-1",
        "tool_input": {"questions": [{"question": "Which branch?"}]}}),
    );
    assert_eq!(e.wait_notifications(2)[1]["body"], "Which branch?");
    assert_eq!(state(), "waiting");
    send(
        "Stop",
        json!({"session_id": "another-session", "last_assistant_message": "Wrong session"}),
    );
    assert_eq!(state(), "waiting");
    send("PostToolUse", json!({"tool_use_id": "question-1"}));
    send("Stop", json!({"last_assistant_message": "Completed the task"}));
    send("Notification", json!({"notification_type": "idle_prompt"}));
    assert_eq!(state(), "idle");
    assert_eq!(notes().len(), 3);
    assert_eq!(notes()[2]["title"], "Claude Code finished");
    assert_eq!(notes()[2]["body"], "Completed the task");

    send("UserPromptSubmit", json!({}));
    send("StopFailure", json!({"error": "rate_limit"}));
    assert_eq!(notes().len(), 3);
    e.stop(app);
}

#[test]
fn grok_hooks_follow_the_foreground_session() {
    if !have_display() {
        return;
    }
    let e = Env::new("grok");
    let grok_home = e.root.join("home/custom-grok");
    let hook_dir = grok_home.join("hooks");
    std::fs::create_dir_all(&hook_dir).unwrap();
    let hook_path = hook_dir.join("oxishell.json");
    let original = json!({"hooks": {"SessionEnd": [{"hooks": [{"type": "command", "command": "./cleanup.sh"}]}]}});
    std::fs::write(&hook_path, original.to_string()).unwrap();
    std::fs::write(hook_dir.join("another.json"), "{}").unwrap();
    let manage = |action: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_oxi"))
            .args(["--json", "hooks", action, "grok"])
            .env("HOME", e.root.join("home"))
            .env("GROK_HOME", &grok_home)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(manage("install")["installed"][0]["file"], hook_path.to_str().unwrap());
    let text = std::fs::read_to_string(&hook_path).unwrap();
    manage("install");
    assert_eq!(std::fs::read_to_string(&hook_path).unwrap(), text);
    assert_eq!(
        std::fs::read_to_string(hook_path.with_extension("json.oxishell.bak")).unwrap(),
        original.to_string()
    );
    let doc: Value = serde_json::from_str(&text).unwrap();

    let app = e.start();
    let pane = first_pane(&e);
    let info = || e.panes().into_iter().find(|p| p["id"] == pane).unwrap();
    let notes = || e.ok("notification.list", json!({}));
    let send = |event: &str, extra: Value| {
        let command = doc["hooks"][event]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|group| group["hooks"][0]["command"].as_str())
            .find(|command| command.contains("oxishell-hook"))
            .unwrap();
        let mut payload = json!({"hook_event_name": event, "sessionId": "grok-session-1", "promptId": "turn-1"});
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.hook(command, Some(pane), payload);
    };
    send("SessionStart", json!({}));
    assert!(info()["agent"].is_null(), "a Grok hook in the shell must be ignored");
    e.start_agent_fixture(pane, "grok");
    wait_field(&e, pane, "detected_agent", &json!("grok"));
    e.ok("workspace.create", json!({"name": "Other workspace"}));
    send("SessionStart", json!({"modelId": "grok-4.7"}));
    assert_eq!(info()["agent"]["agent"], "grok");
    assert!(notes().as_array().unwrap().is_empty());
    send("UserPromptSubmit", json!({"prompt": "Fix tests"}));
    assert_eq!(info()["agent_summary"], "Fix tests");
    assert_eq!(info()["agent_model"], "grok-4.7");
    send(
        "Notification",
        json!({"notificationType": "permission_prompt", "toolUseId": "tool-1", "message": "private command"}),
    );
    assert_eq!(info()["agent"]["state"], "waiting");
    assert_eq!(notes()[0]["title"], "Grok Build needs input");
    assert!(!notes()[0]["body"].as_str().unwrap_or_default().contains("private"));
    send("PostToolUse", json!({"toolUseId": "tool-1"}));
    assert_eq!(info()["agent"]["state"], "running");
    assert_eq!(notes()[0]["read"], true);
    send(
        "PreToolUse",
        json!({
            "toolName": "ask_user_question", "toolUseId": "tool-2",
            "toolInput": {"questions": [{"question": "Which option?"}]}
        }),
    );
    let question = e.wait_notifications(2);
    assert_eq!(question[1]["body"], "Which option?");
    assert_eq!(info()["agent"]["state"], "waiting");
    send("PostToolUse", json!({"toolUseId": "tool-2"}));
    assert_eq!(info()["agent"]["state"], "running");

    send("Stop", json!({"subagentType": "explore", "reason": "end_turn"}));
    send("Stop", json!({"reason": "shutdown"}));
    assert_eq!(info()["agent"]["state"], "running");
    send("Notification", json!({"notificationType": "idle_prompt", "promptId": null}));
    assert_eq!(notes().as_array().unwrap().len(), 2);
    send("Stop", json!({"reason": "end_turn", "lastAssistantMessage": "Tests passed"}));
    send("Stop", json!({"reason": "end_turn", "lastAssistantMessage": "Tests passed"}));
    assert_eq!(info()["agent"]["state"], "idle");
    assert_eq!(notes().as_array().unwrap().len(), 3);
    assert_eq!(notes()[2]["title"], "Grok Build finished");
    assert_eq!(notes()[2]["body"], "Tests passed");

    send("UserPromptSubmit", json!({"promptId": "turn-2"}));
    send("StopCancelled", json!({"reason": "user_interrupt"}));
    assert_eq!(info()["agent"]["state"], "running");
    send("StopFailure", json!({"promptId": "turn-2", "error": "rate_limit"}));
    assert_eq!(info()["agent"]["state"], "ended");
    send("Notification", json!({"notificationType": "idle_prompt", "promptId": null}));
    assert_eq!(notes().as_array().unwrap().len(), 3);

    send("SessionEnd", json!({"promptId": null}));
    e.ok("pane.send", json!({"pane": pane, "text": "exit-fixture\r"}));
    wait_field(&e, pane, "agent", &Value::Null);
    e.stop(app);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(e.root.join("state/oxishell/session.json")).unwrap()).unwrap();
    assert_eq!(saved["panes"][pane.to_string()]["agent"], "grok");
    assert_eq!(saved["panes"][pane.to_string()]["agent_session"], "grok-session-1");

    manage("uninstall");
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(hook_path).unwrap()).unwrap(),
        original
    );
    assert_eq!(std::fs::read_to_string(hook_dir.join("another.json")).unwrap(), "{}");
}

#[test]
fn agy_hooks_install_lifecycle_and_uninstall() {
    if !have_display() {
        return;
    }
    let e = Env::new("agy");
    let config_dir = e.root.join("home/.gemini/config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let hooks_path = config_dir.join("hooks.json");
    let original = json!({
        "lint-checker": {
            "PostToolUse": [{"matcher": "run_command", "hooks": [{"type": "command", "command": "./lint.sh"}]}]
        }
    });
    std::fs::write(&hooks_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();
    let manage = |action: &str| {
        Command::new(env!("CARGO_BIN_EXE_oxi"))
            .args(["hooks", action, "agy"])
            .env("HOME", e.root.join("home"))
            .output()
            .unwrap()
    };
    let installed = manage("install");
    assert!(installed.status.success(), "{:?}", installed);
    let report: Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert_eq!(report["installed"][0]["file"], hooks_path.to_string_lossy().as_ref());
    assert!(hooks_path.with_extension("json.oxishell.bak").exists());
    let text = std::fs::read_to_string(&hooks_path).unwrap();
    assert!(manage("install").status.success());
    assert_eq!(std::fs::read_to_string(&hooks_path).unwrap(), text);
    let doc: Value = serde_json::from_str(&text).unwrap();

    let app = e.start();
    let pane = first_pane(&e);
    e.start_agent_fixture(pane, "agy");
    e.ok("workspace.create", json!({"name": "Other workspace"}));
    let send = |event: &str, extra: Value, inside: bool| -> String {
        let command = match event {
            "PreToolUse" | "PostToolUse" => doc["oxishell"][event][0]["hooks"][0]["command"].as_str().unwrap(),
            _ => doc["oxishell"][event][0]["command"].as_str().unwrap(),
        };
        let mut payload = json!({"conversationId": "agy-conv-1", "hookEventName": event, "executionId": "exec-1"});
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.hook_stdout(command, inside.then_some(pane), payload)
    };
    let assert_state = |state: &str| {
        let info = e.panes().into_iter().find(|p| p["id"] == pane).unwrap();
        assert_eq!(info["agent"]["agent"], "agy");
        assert_eq!(info["agent"]["state"], state);
    };

    assert_eq!(
        send("SessionStart", json!({"modelName": "gemini-4-hydrogen-high"}), true).trim(),
        "{}"
    );
    assert_state("idle");
    assert_eq!(
        send("PreInvocation", json!({"invocationNum": 0, "lastUserInput": "Fix tests"}), true).trim(),
        "{}"
    );
    assert_state("running");
    assert_eq!(
        send(
            "PreToolUse",
            json!({"toolCall": {"id": "call-1", "name": "ask_question", "args": {"questions": [{"question": "Which option?"}]}}}),
            true,
        ),
        ""
    );
    let notes = e.wait_notifications(1);
    assert_state("waiting");
    assert_eq!(notes[0]["title"], "Antigravity needs input");
    assert_eq!(notes[0]["body"], "Which option?");
    assert_eq!(
        send("PostToolUse", json!({"toolCall": {"id": "call-1", "name": "ask_question"}}), true).trim(),
        "{}"
    );
    assert_state("running");
    assert_eq!(e.ok("notification.list", json!({}))[0]["read"], true);
    // Subagent stop is ignored; parent stop notifies and emits {"decision":""}.
    assert_eq!(
        send(
            "Stop",
            json!({"parentConversationId": "agy-conv-1", "terminationReason": "NO_TOOL_CALL"}),
            true
        )
        .trim(),
        "{\"decision\":\"\"}"
    );
    assert_state("running");
    assert_eq!(
        send("Stop", json!({"terminationReason": "NO_TOOL_CALL"}), true).trim(),
        "{\"decision\":\"\"}"
    );
    assert_state("idle");
    let notes = e.ok("notification.list", json!({}));
    assert_eq!(notes.as_array().unwrap().len(), 2);
    assert_eq!(notes[1]["title"], "Antigravity finished");
    // Outside oxishell: still emits valid JSON reply and skips IPC.
    assert_eq!(send("PreInvocation", json!({"invocationNum": 0}), false).trim(), "{}");
    assert_eq!(
        send("Stop", json!({"terminationReason": "NO_TOOL_CALL"}), false).trim(),
        "{\"decision\":\"\"}"
    );
    assert_state("idle");

    e.stop(app);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(e.root.join("state/oxishell/session.json")).unwrap()).unwrap();
    assert_eq!(saved["panes"][pane.to_string()]["agent"], "agy");
    assert_eq!(saved["panes"][pane.to_string()]["agent_session"], "agy-conv-1");

    assert!(manage("uninstall").status.success());
    let after: Value = serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(after, original);
    std::fs::write(&hooks_path, "{broken").unwrap();
    assert!(!manage("install").status.success());
    assert_eq!(std::fs::read_to_string(&hooks_path).unwrap(), "{broken");
}

#[test]
fn claude_usage_bridge_preserves_output_and_does_not_post_notifications() {
    if !have_display() {
        return;
    }
    let e = Env::new("usage");
    let claude_dir = e.root.join("home/custom-claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let settings = claude_dir.join("settings.json");
    let original = json!({"model": "custom", "statusLine": {"type": "command", "command": "cat\nprintf ''", "padding": 2}});
    std::fs::write(&settings, original.to_string()).unwrap();
    let manage = |action: &str| {
        Command::new(env!("CARGO_BIN_EXE_oxi"))
            .args(["hooks", action, "claude"])
            .env("CLAUDE_CONFIG_DIR", &claude_dir)
            .output()
            .unwrap()
    };
    assert!(manage("install").status.success());
    let installed: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    let command = installed["statusLine"]["command"].as_str().unwrap();
    let app = e.start();
    let pane = first_pane(&e);
    let payload = json!({"model": {"display_name": "Claude"}, "rate_limits": {
        "five_hour": {"used_percentage": 25.5, "resets_at": oxishell::usage::now() + 3600},
        "seven_day": {"used_percentage": 70, "resets_at": oxishell::usage::now() + 86400}
    }})
    .to_string();
    for inside in [false, true] {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command])
            .env("OXISHELL_SOCKET", &e.socket)
            .env_remove("OXISHELL_PANE_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if inside {
            cmd.env("OXISHELL_PANE_ID", pane.to_string());
        }
        let mut child = cmd.spawn().unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, payload.as_bytes());
        assert!(result.stderr.is_empty());
    }
    assert!(e.ok("notification.list", json!({})).as_array().unwrap().is_empty());
    assert!(e.panes()[0]["agent"].is_null(), "usage must not change lifecycle state");
    assert!(e
        .call("agent.usage", json!({"pane": 999999, "rate_limits": {}}))
        .unwrap_err()
        .contains("no such pane"));
    e.ok("agent.usage", json!({"pane": pane, "rate_limits": null}));
    e.stop(app);
    assert!(manage("uninstall").status.success());
    let restored: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(restored, original);
}

#[test]
fn usage_forwarder_preserves_exit_status_without_a_running_app() {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxi"))
        .args(["agent-usage", "--forward-command", "cat; exit 7"])
        .env_remove("OXISHELL_PANE_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{\"rate_limits\":null}\n").unwrap();
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(7));
    assert_eq!(result.stdout, b"{\"rate_limits\":null}\n");
    assert!(result.stderr.is_empty());
}

#[test]
fn usage_forwarder_keeps_status_line_responsive_when_app_stalls() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    let e = Env::new("usage-timeout");
    std::fs::create_dir_all(e.socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&e.socket).unwrap();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (_connection, _) = listener.accept().unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(10));
    });
    let start = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxi"))
        .args(["agent-usage", "--forward-command", "cat"])
        .env("OXISHELL_SOCKET", &e.socket)
        .env("OXISHELL_PANE_ID", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = b"{\"rate_limits\":null}\n";
    child.stdin.take().unwrap().write_all(input).unwrap();
    let result = child.wait_with_output().unwrap();
    let elapsed = start.elapsed();
    let _ = release.send(());
    server.join().unwrap();
    assert!(elapsed < Duration::from_secs(3), "status line delayed by {elapsed:?}");
    assert!(result.status.success());
    assert_eq!(result.stdout, input);
    assert!(result.stderr.is_empty());
}

#[test]
fn keyboard_and_ctrl_wheel_zoom_resize_terminal_grid() {
    if !have_display() || std::env::var_os("DISPLAY").is_none() || Command::new("xdotool").arg("version").output().is_err() {
        eprintln!("skipped zoom input test: requires X11 and xdotool");
        return;
    }
    let e = Env::new("zoom");
    let app = e.start();
    let pane = first_pane(&e);
    let output = Command::new("xdotool")
        .args(["search", "--sync", "--onlyvisible", "--pid", &app.id().to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    let window = String::from_utf8(output.stdout).unwrap().lines().next().unwrap().to_string();
    let xdo = |args: &[&str]| {
        let result = Command::new("xdotool").args(args).output().unwrap();
        assert!(result.status.success(), "xdotool {args:?}: {result:?}");
    };
    xdo(&["windowfocus", "--sync", &window]);
    let mut sequence = 0;
    let mut grid = || -> (u32, u32) {
        sequence += 1;
        let marker = format!("ZOOM-SIZE-{sequence}");
        e.ok(
            "pane.send",
            json!({"pane": pane, "text": format!("printf '\\n{marker} '; stty size\r")}),
        );
        let start = Instant::now();
        loop {
            for line in e.read(pane).lines() {
                if let Some(size) = line.trim().strip_prefix(&format!("{marker} ")) {
                    let numbers: Vec<u32> = size.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    if numbers.len() == 2 && numbers[0] > 0 && numbers[1] > 0 {
                        return (numbers[0], numbers[1]);
                    }
                }
            }
            assert!(start.elapsed() < Duration::from_secs(5), "terminal grid probe timed out");
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let original = grid();
    let mut wait_grid = |check: &dyn Fn((u32, u32)) -> bool| {
        let start = Instant::now();
        loop {
            let size = grid();
            if check(size) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "zoom did not resize grid: {size:?}, original {original:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    xdo(&["key", "ctrl+shift+equal"]);
    wait_grid(&|size| size.0 < original.0);
    xdo(&["key", "ctrl+0"]);
    wait_grid(&|size| size == original);
    xdo(&["key", "ctrl+minus"]);
    wait_grid(&|size| size.0 > original.0);
    xdo(&["key", "ctrl+equal"]);
    wait_grid(&|size| size == original);
    xdo(&[
        "mousemove",
        "--window",
        &window,
        "500",
        "300",
        "keydown",
        "ctrl",
        "click",
        "4",
        "keyup",
        "ctrl",
    ]);
    wait_grid(&|size| size.0 < original.0);
    xdo(&["key", "ctrl+0"]);
    wait_grid(&|size| size == original);
    xdo(&["keydown", "ctrl", "click", "5", "keyup", "ctrl"]);
    wait_grid(&|size| size.0 > original.0);
    xdo(&["key", "ctrl+0"]);
    wait_grid(&|size| size == original);
    xdo(&["click", "4"]);
    assert_eq!(grid(), original, "ordinary scrolling must not zoom");
    e.stop(app);
}

#[test]
fn stress_many_panes_and_heavy_output() {
    if !have_display() {
        return;
    }
    let e = Env::new("stress");
    let app = e.start();
    let first = first_pane(&e);
    // 16 panes across 4 workspaces.
    let mut panes = vec![first];
    for i in 0..3 {
        let c = e.ok("workspace.create", json!({"name": format!("WS{i}")}));
        panes.push(c["pane"].as_u64().unwrap());
    }
    for base in panes.clone() {
        for dir in ["right", "down", "right"] {
            let p = e.ok("pane.split", json!({"pane": base, "direction": dir}))["pane"]
                .as_u64()
                .unwrap();
            panes.push(p);
        }
    }
    assert_eq!(e.panes().len(), 16);
    let pids: Vec<i32> = panes.iter().map(|p| e.pid_of(*p)).collect();

    // Heavy output in every pane at once; the app must stay responsive.
    for p in &panes {
        e.ok("pane.send", json!({"pane": p, "text": "seq 1 200000; echo FLOOD-DONE\r"}));
    }
    let t = Instant::now();
    for p in &panes {
        e.wait_text_for(*p, "\nFLOOD-DONE", 180);
    }
    eprintln!("16 panes x 200k lines finished in {:?}", t.elapsed());
    let t = Instant::now();
    e.ok("workspace.list", json!({}));
    assert!(t.elapsed() < Duration::from_secs(2), "app unresponsive after flood");

    // Rapid workspace switching.
    let ws: Vec<u64> = e
        .ok("workspace.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["id"].as_u64().unwrap())
        .collect();
    for i in 0..200 {
        e.ok("workspace.select", json!({"workspace": ws[i % ws.len()]}));
    }
    // Repeated pane creation/destruction.
    for _ in 0..30 {
        let p = e.ok("pane.split", json!({"pane": first, "direction": "down"}))["pane"]
            .as_u64()
            .unwrap();
        let pid = e.pid_of(p);
        e.ok("pane.close", json!({"pane": p, "force": true}));
        assert!(wait_dead(pid), "leaked shell {pid}");
    }
    assert_eq!(e.panes().len(), 16);
    e.stop(app);
    for pid in pids {
        assert!(wait_dead(pid), "shell {pid} survived shutdown");
    }
}

#[test]
fn usage_limit_alerts_notify_once_per_threshold_and_survive_a_restart() {
    if !have_display() {
        return;
    }
    let e = Env::new("usage-alerts");
    let reset = oxishell::usage::now() + 3600;
    let send = |pane: u64, used: f64, resets_at: i64| {
        e.ok(
            "agent.usage",
            json!({"pane": pane, "rate_limits": {"five_hour": {"used_percentage": used, "resets_at": resets_at}}}),
        );
    };
    let titles = || -> Vec<String> {
        let mut t: Vec<String> = e
            .ok("notification.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["title"].as_str().unwrap().to_string())
            .collect();
        t.sort();
        t
    };

    let app = e.start();
    let pane = first_pane(&e);
    send(pane, 50.0, reset);
    assert!(titles().is_empty(), "below 80% nothing is posted");
    send(pane, 85.0, reset);
    assert_eq!(titles(), ["Claude Code usage at 80%"]);
    send(pane, 86.0, reset);
    assert_eq!(titles(), ["Claude Code usage at 80%"], "80% is announced once");
    send(pane, 96.0, reset);
    assert_eq!(titles(), ["Claude Code usage at 80%", "Claude Code usage at 95%"]);
    e.stop(app);

    // After a restart the same window does not alert again.
    let app = e.start();
    let pane = first_pane(&e);
    send(pane, 97.0, reset);
    assert!(titles().is_empty(), "already announced before the restart");
    e.stop(app);

    // Turned off: a new window past 80% stays quiet.
    std::fs::write(
        e.root.join("config/oxishell/config.toml"),
        "[notifications]\ndesktop = false\nusage_alerts = false\n[terminal]\nshell = \"/bin/bash\"\n",
    )
    .unwrap();
    let app = e.start();
    let pane = first_pane(&e);
    send(pane, 85.0, reset + 5 * 3600);
    assert!(titles().is_empty(), "alerts are off");
    e.stop(app);
}

#[test]
fn workspace_colour_and_icon_are_set_from_the_cli_and_restored() {
    if !have_display() {
        return;
    }
    let e = Env::new("ws-look");
    let app = e.start();
    let ws = e.ok("workspace.list", json!({}))[0]["id"].as_u64().unwrap();
    let id = ws.to_string();
    let (ok, out) = e.cli(&["workspace", "set", &id, "--color", "red", "--icon", "server"], None);
    assert!(ok, "{out}");
    let list = e.ok("workspace.list", json!({}));
    assert_eq!(list[0]["color"], "red");
    assert_eq!(list[0]["icon"], "server");

    let (ok, out) = e.cli(&["workspace", "set", &id, "--color", "chartreuse"], None);
    assert!(!ok);
    assert!(out.contains("red, yellow, green"), "{out}");
    let (ok, out) = e.cli(&["workspace", "set", &id, "--icon", "unicorn"], None);
    assert!(!ok);
    assert!(out.contains("terminal"), "{out}");
    assert_eq!(
        e.ok("workspace.list", json!({}))[0]["color"],
        "red",
        "a refused change keeps the old colour"
    );
    e.stop(app);

    let app = e.start();
    let list = e.ok("workspace.list", json!({}));
    assert_eq!(list[0]["color"], "red", "restored after restart");
    assert_eq!(list[0]["icon"], "server");
    let ws = list[0]["id"].as_u64().unwrap().to_string();
    let (ok, out) = e.cli(&["workspace", "set", &ws, "--color", "none"], None);
    assert!(ok, "{out}");
    let list = e.ok("workspace.list", json!({}));
    assert!(list[0]["color"].is_null());
    assert_eq!(list[0]["icon"], "server", "only the given option changes");
    e.stop(app);
}

#[test]
fn pane_split_cwd_is_relative_to_the_caller_and_must_exist() {
    if !have_display() {
        return;
    }
    let e = Env::new("split-cwd");
    let app = e.start();
    let p1 = first_pane(&e);
    let project = e.root.join("project");
    std::fs::create_dir_all(project.join("deploy")).unwrap();

    // `oxi` run from `project`: a relative --cwd names `project/deploy`, not a
    // folder next to the app's own working directory.
    let o = Command::new(env!("CARGO_BIN_EXE_oxi"))
        .args(["pane", "split", "--cwd", "deploy"])
        .env("OXISHELL_SOCKET", &e.socket)
        .env("OXISHELL_PANE_ID", p1.to_string())
        .current_dir(&project)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{out}");
    let new = e
        .panes()
        .iter()
        .map(|p| p["id"].as_u64().unwrap())
        .find(|&id| id != p1)
        .expect("new pane");
    e.ok("pane.send", json!({"pane": new, "text": "echo AT=$(pwd)\r"}));
    let deploy = std::fs::canonicalize(project.join("deploy")).unwrap();
    e.wait_text(new, &format!("AT={}", deploy.display()));

    // A folder that does not exist is refused, and the layout is unchanged.
    let before = e.panes().len();
    let (ok, out) = e.cli(&["pane", "split", "--cwd", "/no/such/dir"], Some(p1));
    assert!(!ok, "{out}");
    assert!(out.contains("not a directory"), "{out}");
    let err = e.call("pane.split", json!({"pane": p1, "cwd": "relative/dir"})).unwrap_err();
    assert!(err.contains("not a directory") || err.contains("absolute"), "{err}");
    assert_eq!(e.panes().len(), before);
    e.stop(app);
}

/// Polls `pane.list` until `field` of `pane` equals `want`.
fn wait_field(e: &Env, pane: u64, field: &str, want: &Value) -> Value {
    let t = Instant::now();
    loop {
        let p = e.panes().into_iter().find(|p| p["id"] == pane).unwrap();
        if &p[field] == want {
            return p;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "pane {pane} {field} never became {want}; got {p}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn agent_prompt_title_and_model_reach_pane_list() {
    if !have_display() {
        return;
    }
    let e = Env::new("agentinfo");
    let app = e.start();
    let p = first_pane(&e);
    e.ok("pane.send", json!({"pane": p, "text": "echo ready\r"}));
    e.wait_text(p, "ready");

    // A shell title with no agent is never a summary.
    e.ok("pane.send", json!({"pane": p, "text": "printf '\\033]0;user@host: ~\\007'\r"}));
    wait_field(&e, p, "title", &json!("user@host: ~"));
    assert_eq!(e.panes()[0]["agent_summary"], Value::Null);

    // The prompt is the summary until the agent sets a title; the model is shortened.
    e.ok(
        "agent.event",
        json!({"pane": p, "agent": "claude", "state": "running",
               "prompt": "Fix the login bug\nmore detail", "model": "claude-opus-5-5"}),
    );
    let info = wait_field(&e, p, "agent_summary", &json!("Fix the login bug"));
    assert_eq!(info["agent_model"], json!("opus"));

    // A title the shell itself sets (bash's PROMPT_COMMAND after the agent
    // exited, while a stale hook state still says running) is not a summary.
    e.ok("pane.send", json!({"pane": p, "text": "printf '\\033]0;user@host: ~/leak\\007'\r"}));
    wait_field(&e, p, "title", &json!("user@host: ~/leak"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(e.panes()[0]["agent_summary"], json!("Fix the login bug"), "shell title leaked");

    // A title set by the program in the foreground (the agent) wins over the prompt.
    e.ok(
        "pane.send",
        json!({"pane": p, "text": "sh -c \"printf '\\033]0;\\342\\234\\263 Fix token refresh\\007'; sleep 2\"\r"}),
    );
    wait_field(&e, p, "agent_summary", &json!("Fix token refresh"));

    // Waiting is prefixed.
    e.ok(
        "agent.event",
        json!({"pane": p, "agent": "claude", "state": "waiting", "message": "permission"}),
    );
    wait_field(&e, p, "agent_summary", &json!("Needs input: Fix token refresh"));

    // title_cleared_when_agent_ends: the title outlives the agent but is no longer a summary.
    e.ok("agent.event", json!({"pane": p, "agent": "claude", "state": "ended"}));
    let gone = wait_field(&e, p, "agent_summary", &Value::Null);
    assert_eq!(gone["agent_model"], Value::Null);
    assert_eq!(gone["agent_title"], Value::Null);
    e.stop(app);
}

fn tabs(e: &Env) -> Vec<Value> {
    e.ok("tab.list", json!({})).as_array().unwrap().clone()
}

fn tab_ids(e: &Env) -> Vec<u64> {
    tabs(e).iter().map(|t| t["id"].as_u64().unwrap()).collect()
}

fn shown_tab(e: &Env) -> u64 {
    tabs(e).iter().find(|t| t["active"] == true).unwrap()["id"].as_u64().unwrap()
}

#[test]
fn tabs_via_ipc_survive_restart() {
    if !have_display() {
        return;
    }
    let e = Env::new("tabs");
    let app = e.start();
    let p = first_pane(&e);
    let first = tab_ids(&e)[0];
    let r1 = e.ok("tab.new", json!({}));
    let (t1, q1) = (r1["tab"].as_u64().unwrap(), r1["pane"].as_u64().unwrap());
    let r2 = e.ok("tab.new", json!({}));
    let t2 = r2["tab"].as_u64().unwrap();
    assert_eq!(tab_ids(&e), vec![first, t1, t2]);
    assert_eq!(shown_tab(&e), t2);
    let pane = |id: u64| e.panes().into_iter().find(|x| x["id"] == id).unwrap();
    assert_eq!(pane(q1)["tab"], t1);
    assert_eq!(pane(q1)["visible"], false);
    assert_eq!(pane(p)["tab_index"], 0);

    // A split stays inside its tab.
    let s = e.ok("pane.split", json!({"pane": q1}))["pane"].as_u64().unwrap();
    assert_eq!(pane(s)["tab"], t1);
    assert_eq!(shown_tab(&e), t1, "splitting a hidden tab's pane shows that tab");
    assert_eq!(tab_ids(&e).len(), 3, "a split adds no tab");

    // A hidden tab keeps running.
    e.ok("tab.select", json!({"tab": first}));
    assert_eq!(pane(q1)["visible"], false);
    e.ok("pane.send", json!({"pane": q1, "text": "echo hidden-$((40+2))\r"}));
    e.wait_text(q1, "hidden-42");

    e.ok("tab.move", json!({"tab": t2, "index": 0}));
    assert_eq!(tab_ids(&e), vec![t2, first, t1]);
    assert_eq!(shown_tab(&e), first, "moving keeps the shown tab");
    assert!(e.call("tab.move", json!({"tab": 999, "index": 0})).is_err());
    assert!(e.call("tab.select", json!({"tab": 999})).is_err());

    // Renaming: the name labels the tab; an empty name clears it.
    e.ok("tab.rename", json!({"tab": t2, "name": "api server"}));
    let named = |id: u64| tabs(&e).into_iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(named(t2)["name"], "api server");
    assert_eq!(named(t2)["label"], "api server");
    assert!(e.call("tab.rename", json!({"tab": t2, "name": "bad\u{7}name"})).is_err());
    let (ok, out) = e.cli(&["tab", "rename", &t1.to_string(), "scratch"], None);
    assert!(ok, "oxi tab rename: {out}");
    assert_eq!(named(t1)["name"], "scratch");
    let (ok, out) = e.cli(&["tab", "rename", &t1.to_string()], None);
    assert!(ok, "oxi tab rename without a name clears it: {out}");
    assert_eq!(named(t1)["name"], Value::Null);

    // pane.focus shows the pane's tab.
    e.ok("pane.focus", json!({"pane": s}));
    assert_eq!(shown_tab(&e), t1);

    let (ok, out) = e.cli(&["tab", "new"], Some(p));
    assert!(ok, "oxi tab new: {out}");
    let (ok, out) = e.cli(&["tab", "list"], None);
    assert!(
        ok && out.contains(&format!(" {t1}  ws=")) && out.contains("api server"),
        "oxi tab list: {out}"
    );
    assert_eq!(tab_ids(&e).len(), 4);
    let ws = &e.ok("workspace.list", json!({}))[0];
    assert_eq!(ws["tabs"].as_array().unwrap().len(), 4);
    let before: Vec<Value> = tabs(&e)
        .iter()
        .map(|t| json!([t["id"], t["panes"], t["active"], t["name"]]))
        .collect();
    assert!(before.iter().any(|t| t[3] == "api server"));
    e.stop(app);

    let app = e.start();
    let t = Instant::now();
    while tab_ids(&e).len() < 4 {
        assert!(t.elapsed() < Duration::from_secs(10), "tabs were not restored");
        std::thread::sleep(Duration::from_millis(100));
    }
    let after: Vec<Value> = tabs(&e)
        .iter()
        .map(|t| json!([t["id"], t["panes"], t["active"], t["name"]]))
        .collect();
    assert_eq!(after, before, "tabs, their panes, names and the shown tab survive a restart");

    // Closing a tab with a running program needs force; closing the last pane
    // of a tab closes the tab; the last tab closes the workspace.
    e.ok("pane.send", json!({"pane": q1, "text": "sleep 30\r"}));
    std::thread::sleep(Duration::from_millis(500));
    assert!(e.call("tab.close", json!({"tab": t1})).is_err(), "refuses with a running program");
    e.ok("tab.close", json!({"tab": t1, "force": true}));
    assert!(!tab_ids(&e).contains(&t1));
    assert!(e.panes().iter().all(|x| x["id"] != q1 && x["id"] != s));
    for id in tab_ids(&e)[1..].to_vec() {
        e.ok("tab.close", json!({"tab": id, "force": true}));
    }
    assert_eq!(tab_ids(&e).len(), 1);
    assert_eq!(e.ok("workspace.list", json!({})).as_array().unwrap().len(), 1);
    e.stop(app);
}
