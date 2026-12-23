"""A sandboxed OxiShell with demo projects and scripted agents, for screenshots.

Nothing here reaches the real home folder, a running OxiShell or Docker: HOME, XDG_*
and the control socket point into a temporary folder, and `claude`, `codex`, `grok`,
`cargo`, `npm` and `docker` are small scripts that print sample output.
"""
import json, math, os, pathlib, shutil, socket, subprocess, tempfile, threading, time, zipfile

from PIL import Image, ImageChops, ImageDraw, ImageGrab

REPO = pathlib.Path(__file__).resolve().parents[2]
BIN = REPO / "target/release"
BOLD, DIM, OK, WARN, INFO, PINK, BAD, END = (f"\x1b[{n}m" for n in (1, 2, 32, 33, 36, 35, 31, 0))

CLAUDE = f"""
{PINK}✻{END} {BOLD}Claude Code{END}  {DIM}~/projects/atlas-api{END}

{BOLD}> Add expiry to the cache, with tests{END}

{OK}●{END} Read {INFO}src/cache.rs{END}
  {DIM}⎿ 22 lines{END}
{OK}●{END} Update {INFO}src/cache.rs{END}
  {DIM}⎿{END} {OK}+8{END} {BAD}-4{END}
{OK}●{END} Write {INFO}tests/cache.rs{END}
  {DIM}⎿{END} {OK}+42{END}
"""
ASK = f"""
{WARN}?{END} {BOLD}Run this command?{END}
  cargo test --test cache

  {INFO}❯ 1. Yes{END}
    2. Yes, and don't ask again
    3. No, tell Claude what to change
"""
DONE = f"""
{OK}●{END} Bash {BOLD}cargo test --test cache{END}
  {DIM}⎿{END} {OK}5 passed{END}, 0 failed

Cached values now expire on time.
"""
CODEX = f"""
{BOLD}OpenAI Codex{END}  {DIM}~/projects{END}

{BOLD}› Review the token refresh path{END}

{INFO}•{END} Searched for {INFO}TokenStore{END}
{INFO}•{END} Edited {INFO}src/auth.rs{END} {OK}+3{END} {BAD}-1{END}
{INFO}•{END} Running {BOLD}cargo clippy{END}
"""
GROK = f"""
{BOLD}Grok Build{END}

{BOLD}› Update the compose health checks{END}

{OK}•{END} Edited {INFO}compose.yaml{END}
"""
TESTS = ["hit_returns_value", "miss_loads_store", "expired_reloads", "eviction_order", "concurrent_reads"]
CARGO = f"\n     {OK}{BOLD}Running{END} tests/cache.rs\n\nrunning 5 tests\n" + "".join(
    f"test {t:<24} ... {OK}ok{END}\n" for t in TESTS) + f"\ntest result: {OK}ok{END}. 5 passed; 0 failed\n"

HISTORY = ["git switch -c cache-expiry", "cargo add tokio --features full", "docker compose logs -f api", "cargo clippy --all-targets",
           "git log --oneline -10", "curl -s localhost:8080/health", "npm run build", "git diff --stat", "cargo test --test cache"]

OLD_CACHE = """use std::collections::HashMap;

pub struct Cache {
    entries: HashMap<String, Entry>,
}

struct Entry {
    value: String,
}

impl Cache {
    pub fn new() -> Self {
        Cache { entries: HashMap::new() }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|e| e.value.as_str())
    }

    pub fn put(&mut self, key: &str, value: &str) {
        let entry = Entry { value: value.into() };
        self.entries.insert(key.into(), entry);
    }
}
"""
NEW_CACHE = """use std::collections::HashMap;
use std::time::{Duration, Instant};

pub struct Cache {
    entries: HashMap<String, Entry>,
    ttl: Duration,
}

struct Entry {
    value: String,
    stored: Instant,
}

impl Cache {
    pub fn new(ttl: Duration) -> Self {
        Cache { entries: HashMap::new(), ttl }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        let entry = self.entries.get(key)?;
        let fresh = entry.stored.elapsed() < self.ttl;
        fresh.then_some(entry.value.as_str())
    }

    pub fn put(&mut self, key: &str, value: &str) {
        let stored = Instant::now();
        let entry = Entry { value: value.into(), stored };
        self.entries.insert(key.into(), entry);
    }
}
"""


def compose(*services):
    return "services:\n" + "".join(f"  {s}:\n    image: demo/{s}\n" for s in services)


COMPOSE = {
    "compose.yaml": compose("api", "web", "postgres", "redis"),
    "deploy/compose.staging.yaml": compose("api", "web", "redis"),
    "deploy/compose.workers.yaml": compose("worker", "scheduler", "redis"),
    "observability/compose.yaml": compose("grafana", "prometheus", "loki"),
}
DOCKER = r"""#!/bin/bash
# Sample Compose output. Never calls the real Docker.
state="$HOME/stack"
case " $* " in
  *" version "*) echo "Docker Compose version v2.40.0" ;;
  *" --services "*) printf 'api\nweb\npostgres\nredis\n' ;;
  *" ps "*)
    [ -e "$state" ] || exit 0
    for s in api:8080 web:5173 postgres:5432 redis:6379; do
      n=${s%:*}; p=${s#*:}
      echo "{\"Service\":\"$n\",\"State\":\"running\",\"Health\":\"healthy\",\"ExitCode\":0,\"Publishers\":[{\"URL\":\"0.0.0.0\",\"TargetPort\":$p,\"PublishedPort\":$p,\"Protocol\":\"tcp\"}]}"
    done ;;
  *" up "*)
    touch "$state"
    for s in postgres redis api web; do printf ' \e[32m✔\e[0m Container atlas-%s-1  \e[32mStarted\e[0m\n' $s; sleep .12; done
    printf '\e[36mpostgres-1 |\e[0m database system is ready to accept connections\n\e[33mredis-1    |\e[0m Ready to accept connections tcp\n\e[32mapi-1      |\e[0m listening on 0.0.0.0:8080\n\e[35mweb-1      |\e[0m Local: http://localhost:5173/\n\e[32mapi-1      |\e[0m GET /health 200 1ms\n'
    trap 'rm -f "$state"; exit 0' INT TERM
    case " $* " in *" -d "*) ;; *) while :; do sleep 1; done ;; esac ;;
esac
"""


def csv_rows(done):
    rows = ["endpoint,requests,p50 ms,p95 ms,errors,status"]
    base = [("GET /projects", 48210, 12, 41), ("GET /projects/:id", 35984, 9, 33), ("POST /projects", 6120, 28, 96),
            ("GET /search", 22875, 44, 180), ("POST /login", 9342, 61, 140), ("GET /health", 86400, 1, 3),
            ("PUT /projects/:id", 4418, 31, 102), ("DELETE /projects/:id", 512, 22, 74), ("GET /usage", 7731, 18, 58),
            ("POST /webhooks", 13306, 15, 49), ("GET /teams", 5120, 11, 38), ("POST /teams", 640, 26, 88)]
    for i, (name, n, p50, p95) in enumerate(base):
        if done and i in (3, 4):
            p50, p95 = p50 // 3, p95 // 3
        rows.append(f"{name},{n},{p50},{p95},{i % 4},{'slow' if p95 > 120 else 'ok'}")
    return "\n".join(rows) + "\n"


def write_xlsx(path):
    def sheet(rows):
        cells = "".join("<row>" + "".join(
            f"<c><v>{v}</v></c>" if isinstance(v, (int, float)) else f'<c t="inlineStr"><is><t>{v}</t></is></c>' for v in r)
            + "</row>" for r in rows)
        return f'<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{cells}</sheetData></worksheet>'
    names = ["Plan", "Hosts"]
    plan = [["Task", "Owner", "Days", "State"], ["Cache expiry", "API", 2, "Review"], ["Checkout form", "Web", 3, "Building"],
            ["Health checks", "Infra", 1, "Done"], ["Search index", "API", 5, "Next"], ["Usage export", "Web", 2, "Next"]]
    hosts = [["Host", "Region", "Cores"], ["atlas-1", "eu-west", 8], ["atlas-2", "us-east", 8]]
    rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    pkg = "http://schemas.openxmlformats.org/package/2006"
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("[Content_Types].xml", f'<Types xmlns="{pkg}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>' + "".join(f'<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' for i in (1, 2)) + "</Types>")
        z.writestr("_rels/.rels", f'<Relationships xmlns="{pkg}/relationships"><Relationship Id="r1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>')
        z.writestr("xl/workbook.xml", f'<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{rel}"><sheets>' + "".join(f'<sheet name="{n}" sheetId="{i}" r:id="r{i}"/>' for i, n in enumerate(names, 1)) + "</sheets></workbook>")
        z.writestr("xl/_rels/workbook.xml.rels", f'<Relationships xmlns="{pkg}/relationships">' + "".join(f'<Relationship Id="r{i}" Type="{rel}/worksheet" Target="worksheets/sheet{i}.xml"/>' for i in (1, 2)) + "</Relationships>")
        z.writestr("xl/worksheets/sheet1.xml", sheet(plan))
        z.writestr("xl/worksheets/sheet2.xml", sheet(hosts))


def write_image(path):
    im = Image.new("RGB", (1200, 700), "#0b1f3a")
    d = ImageDraw.Draw(im)
    for i, colour in enumerate(("#14506b", "#1b7f8c", "#39b8a4", "#a7e8c4")):
        pts = [(x, 260 + i * 95 + (70 - i * 9) * math.sin(x / 150 + i * 1.7)) for x in range(0, 1201, 8)]
        d.polygon(pts + [(1200, 700), (0, 700)], fill=colour)
    d.ellipse((840, 70, 1000, 230), fill="#ffe9b0")
    im.save(path)


class Demo:
    def __init__(self, scale=2, size=(1440, 900), config="", appearance=""):
        self.scale, self.size, self.t0 = scale, size, time.time()
        # Short path: Unix socket paths are limited to 108 bytes.
        self.home = pathlib.Path(tempfile.mkdtemp(prefix="oxidemo-"))
        h = self.home
        for d in ("bin", "projects", ".config/oxishell", "s", "r"):
            (h / d).mkdir(parents=True)
        (h / "r").chmod(0o700)
        (h / ".hushlogin").touch()
        (h / ".sudo_as_admin_successful").touch()
        (h / ".bashrc").write_text('export PATH="$HOME/bin:$PATH"\n')
        (h / ".bash_history").write_text("\n".join(HISTORY) + "\n")
        (h / ".gitconfig").write_text("[user]\nname=Demo\nemail=demo@example.com\n[init]\ndefaultBranch=main\n")
        (h / ".config/oxishell/config.toml").write_text(
            f"[appearance]\nsidebar_width=250\nwatermark=false\n{appearance}\n[ipc]\nallow_send=true\n[notifications]\ndesktop=false\nsound=false\n"
            f'[terminal]\nshell="/bin/bash"\ncursor_blink=false\n[shortcuts]\nexplore-project="<Ctrl><Shift>F9"\n{config}')
        self.script("claude", CLAUDE, f'while [ ! -e "$HOME/ask" ]; do sleep .05; done\ncat "$HOME/bin/.ask"\nread -rsn1 _\ncat "$HOME/bin/.done"\nread -r _\n')
        (h / "bin/.ask").write_text(ASK)
        (h / "bin/.done").write_text(DONE)
        for name, body in (("codex", CODEX), ("grok", GROK)):
            self.script(name, body, "read -r _\n")
        self.script("cargo", CARGO)
        (h / "bin/docker").write_text(DOCKER)
        (h / "bin/docker").chmod(0o755)
        self.usage()
        env = {k: v for k, v in os.environ.items() if not k.startswith(("OXISHELL", "XDG_", "WAYLAND", "CLAUDE", "CODEX", "GROK"))}
        self.env = env | dict(
            HOME=str(h), PATH=f"{h}/bin:{env['PATH']}", XDG_CONFIG_HOME=str(h / ".config"), XDG_STATE_HOME=str(h / "s"),
            XDG_RUNTIME_DIR=str(h / "r"), XDG_DATA_HOME=str(h / "d"), XDG_CACHE_HOME=str(h / "k"), OXISHELL_NON_UNIQUE="1",
            GSETTINGS_BACKEND="memory", GDK_BACKEND="x11", GDK_SCALE=str(scale), GSK_RENDERER="cairo", SHELL="/bin/bash")
        self.api = self.repo("atlas-api", {
            "src/cache.rs": OLD_CACHE, "src/auth.rs": "pub struct TokenStore;\n", "src/main.rs": "mod auth;\nmod cache;\n\nfn main() {}\n",
            "Cargo.toml": '[package]\nname = "atlas-api"\n', "README.md": "# Atlas API\n", "reports/latency.csv": csv_rows(False),
            **COMPOSE}, {"src/cache.rs": NEW_CACHE, "src/auth.rs": "pub struct TokenStore {\n    pub token: String,\n}\n",
                         "tests/cache.rs": "#[test]\nfn expired_reloads() {}\n"},
            lambda d: (write_xlsx(d / "reports/plan.xlsx"), write_image(d / "reports/banner.png")))
        self.web = self.repo("atlas-web", {"package.json": "{}\n"}, {"package.json": '{ "name": "atlas-web" }\n'})
        self.infra = self.repo("dev-infra", {"notes.md": "# Infra\n"})
        self.sock = str(h / "r/oxishell/oxishell.sock")
        self.app = subprocess.Popen([BIN / "oxishell"], env=self.env, cwd=self.api, stdout=open(h / "app.log", "w"), stderr=subprocess.STDOUT)

    def __enter__(self):
        self.until(lambda: self.call("ping"), 45, "the app to start")
        self.win = self.until(lambda: self.x("search", "--onlyvisible", "--name", "oxishell").split(), 20, "the window")[-1]
        w, h = (n * self.scale for n in self.size)
        self.x("windowmove", self.win, 0, 0)
        self.x("windowsize", self.win, w, h)
        self.first = self.pane_ids()[0]
        self.wait_text(self.first, "❯")
        return self

    def __exit__(self, *_):
        self.app.terminate()
        self.app.wait(10)
        shutil.rmtree(self.home, ignore_errors=True)

    def script(self, name, text, then=""):
        (self.home / "bin" / f".{name}").write_text(text)
        p = self.home / "bin" / name
        p.write_text(f'#!/bin/bash\ncat "$HOME/bin/.{name}"\n{then}')
        p.chmod(0o755)

    def usage(self):
        now = int(time.time())
        d = self.home / ".codex/sessions/2026/12/23"
        d.mkdir(parents=True)
        limits = {"plan_type": "plus", "primary": {"used_percent": 46, "window_minutes": 300, "resets_at": now + 7900},
                  "secondary": {"used_percent": 31, "window_minutes": 10080, "resets_at": now + 300000}}
        event = {"timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "type": "event_msg",
                 "payload": {"type": "token_count", "info": {"total_token_usage": {"total_tokens": 184000}}, "rate_limits": limits}}
        (d / "rollout-demo.jsonl").write_text(json.dumps(event) + "\n")

    def repo(self, name, files, edits=None, extra=None):
        d = self.home / "projects" / name

        def write(items):
            for f, t in items.items():
                (d / f).parent.mkdir(parents=True, exist_ok=True)
                (d / f).write_text(t)
        write(files)
        if extra:
            extra(d)
        for a in (["init", "-q"], ["add", "."], ["commit", "-qm", f"Start {name}"]):
            subprocess.run(["git", *a], cwd=d, env=self.env, check=True)
        write(edits or {})
        return str(d)

    def until(self, f, seconds=15, what="a condition"):
        end = time.time() + seconds
        while time.time() < end:
            try:
                if v := f():
                    return v
            except (OSError, RuntimeError):
                pass
            time.sleep(0.05)
        raise SystemExit(f"timed out waiting for {what}")

    def call(self, method, **params):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(self.sock)
            s.sendall((json.dumps({"id": 1, "method": method, "params": params}) + "\n").encode())
            r = json.loads(s.makefile().readline())
        if not r["ok"]:
            raise RuntimeError(f"{method}: {r}")
        return r["result"]

    def oxi(self, *a, pane=None, stdin=None):
        env = self.env | {"OXISHELL_SOCKET": self.sock} | ({"OXISHELL_PANE_ID": str(pane)} if pane else {})
        return subprocess.run([BIN / "oxi", *map(str, a)], env=env, input=stdin, text=True, capture_output=True, check=True).stdout

    def hook(self, agent, pane, **payload):
        self.oxi("agent-event", "--agent", agent, "--stdin-json", pane=pane, stdin=json.dumps({"session_id": f"demo-{agent}-{pane}", **payload}))

    def claude_usage(self, pane):
        now = int(time.time())
        self.oxi("agent-usage", pane=pane, stdin=json.dumps({"rate_limits": {
            "five_hour": {"used_percentage": 32, "resets_at": now + 9200}, "seven_day": {"used_percentage": 57, "resets_at": now + 260000}}}))

    def x(self, *a):
        return subprocess.run(["xdotool", *map(str, a)], env=self.env, capture_output=True, text=True).stdout

    def key(self, k, wait=0.5):
        self.x("key", k)
        time.sleep(wait)

    def type(self, text, delay=60):
        self.x("type", "--delay", delay, text)

    def click(self, x, y, wait=0.6, button=1, twice=False):
        self.x("mousemove", int(x * self.scale), int(y * self.scale))
        time.sleep(0.15)
        self.x("click", *(["--repeat", 2, "--delay", 90] if twice else []), button)
        time.sleep(wait)

    def park(self):
        self.x("mousemove", self.size[0] * self.scale - 3, self.size[1] * self.scale // 2)

    def pane_ids(self):
        return [p["id"] for p in self.call("pane.list")]

    def workspace(self, name, cwd):
        before = set(self.pane_ids())
        self.oxi("workspace", "new", "--name", name, "--cwd", cwd)
        pane = (set(self.pane_ids()) - before).pop()
        self.wait_text(pane, "❯")
        return pane

    def split(self, pane, direction):
        new = self.call("pane.split", pane=pane, direction=direction)["pane"]
        self.wait_text(new, "❯")
        return new

    def run(self, pane, command, expect):
        self.call("pane.send", pane=pane, text=command + "\r")
        self.wait_text(pane, expect)

    def wait_text(self, pane, text):
        self.until(lambda: text in json.dumps(self.call("pane.read", pane=pane, lines=60), ensure_ascii=False), 15, repr(text))

    def grab(self):
        w, h = (n * self.scale for n in self.size)
        return ImageGrab.grab(bbox=(0, 0, w, h), xdisplay=os.environ["DISPLAY"]).convert("RGB")

    def grab_popover(self, open_it):
        """Popovers are drawn on opaque black here because Xvfb has no compositor.
        Put the window back where a desktop would show it through the popover's margin."""
        before = self.grab()
        open_it()
        return self.uncover(before, self.grab())

    @staticmethod
    def uncover(before, after):
        r, g, b = after.split()
        black = ImageChops.lighter(ImageChops.lighter(r, g), b).point(lambda v: 255 if v == 0 else 0)
        return Image.composite(before, after, black)

    def projects(self):
        """Three projects: Claude Code and Codex here, Codex and Grok in the background."""
        self.oxi("workspace", "rename", self.call("workspace.list")[0]["id"], "Cache expiry")
        web, infra = self.workspace("Checkout page", self.web), self.workspace("Health checks", self.infra)
        self.oxi("workspace", "select", self.call("workspace.list")[0]["id"])
        a = self.first
        b = self.split(a, "right")
        c = self.split(b, "down")
        self.run(b, "cargo test", "5 passed")
        self.run(a, "claude", "tests/cache.rs")
        self.run(c, "codex", "clippy")
        self.run(web, "codex", "clippy")
        self.run(infra, "grok", "compose.yaml")
        self.hook("claude", a, hook_event_name="UserPromptSubmit", prompt="Add expiry to the cache")
        self.hook("claude", a, hook_event_name="PreToolUse", tool_name="Bash", tool_use_id="b1", tool_input={"command": "cargo test"})
        for p, prompt, cmd in ((c, "Review token refresh", "cargo clippy"), (web, "Fix the checkout form", "npm test")):
            self.hook("codex", p, hook_event_name="UserPromptSubmit", prompt=prompt, turn_id="t1")
            self.hook("codex", p, hook_event_name="PreToolUse", turn_id="t1", tool_name="Bash", tool_use_id="c1", tool_input={"command": cmd})
        self.hook("grok", infra, hook_event_name="UserPromptSubmit", prompt="Update health checks")
        self.claude_usage(a)
        self.call("pane.focus", pane=c)
        self.park()
        return a, b, c, web, infra

    def ask(self, pane):
        (self.home / "ask").touch()
        self.oxi("agent-event", "--agent", "claude", "--state", "waiting", "--message", "Run cargo test?", pane=pane)


class Recorder:
    """Grabs frames while the scene runs; identical frames become longer pauses."""

    def __init__(self, demo, every=0.1):
        self.demo, self.every, self.frames, self.stop = demo, every, [], threading.Event()

    def __enter__(self):
        self.thread = threading.Thread(target=self.loop)
        self.thread.start()
        return self

    def loop(self):
        while not self.stop.is_set():
            t = time.time()
            self.frames.append((t, self.demo.grab()))
            time.sleep(max(0, self.every - (time.time() - t)))
        self.frames.append((time.time(), None))

    def __exit__(self, *_):
        self.stop.set()
        self.thread.join()

    @staticmethod
    def fill(colours, size):
        im = Image.new("RGB", size)
        count = size[0] * size[1]
        im.putdata((colours * (count // len(colours) + 1))[:count])
        return im

    def save(self, path, width, hold=1800):
        images, times = [], []
        for (t, im), (nxt, _) in zip(self.frames, self.frames[1:]):
            ms = int((nxt - t) * 1000)
            if images and im.tobytes() == images[-1].tobytes():
                times[-1] += ms
            else:
                images.append(im)
                times.append(ms)
        times[-1] += hold
        h = round(images[0].height * width / images[0].width)
        images = [i.resize((width, h), Image.LANCZOS) for i in images]
        images[0].save(f"{path}.webp", save_all=True, append_images=images[1:], duration=times, loop=0, quality=72, method=4)
        # One palette from the whole clip keeps colours steady and the GIF small.
        # The window is mostly dark teal, so half the sample is its vivid colours and
        # whites. Without them, coloured text turns grey and white text yellow.
        strip = Image.new("RGB", (width, h * 8))
        vivid = set()
        for n in range(4):
            im = images[n * (len(images) - 1) // 3]
            strip.paste(im, (0, h * n))
            vivid |= {c for _, c in im.getcolors(1 << 24) if max(c) > 120 and max(c) - min(c) > 70}
        whites = [(v, v, v) for v in range(140, 256, 5)]
        strip.paste(self.fill(sorted(vivid) or whites, (width, h * 3)), (0, h * 4))
        strip.paste(self.fill(whites, (width, h)), (0, h * 7))
        pal = strip.quantize(200, method=Image.Quantize.MEDIANCUT)
        gif = [i.quantize(palette=pal, dither=Image.Dither.NONE) for i in images]
        gif[0].save(f"{path}.gif", save_all=True, append_images=gif[1:], duration=times, loop=0, optimize=False, disposal=1)
