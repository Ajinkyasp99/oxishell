#!/usr/bin/env python3
"""Screenshots and recordings for the website and README, taken from the release build.

    cargo build --release
    scripts/demo/capture.py OUT_DIR [scene ...]
    scripts/demo/capture.py --export OUT_DIR    # after checking them: update the site and docs/assets

Linux only (Xvfb, xdotool, dbus-run-session, Pillow). Each scene runs in its own sandbox.
"""
import concurrent.futures, os, pathlib, shutil, subprocess, sys, time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True


def agents(out):
    from stage import Demo
    with Demo() as d:
        a, *_, infra = d.projects()
        time.sleep(1.2)
        d.grab().save(out / "agents.png")
        d.ask(a)
        d.hook("grok", infra, hook_event_name="Stop")
        time.sleep(1.2)
        d.grab().save(out / "needs-input.png")
        d.grab_popover(lambda: d.key("ctrl+shift+i", 1)).save(out / "notifications.png")


def review(out):
    from stage import Demo
    with Demo() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Cache expiry")
        d.run(d.first, "cargo test", "5 passed")
        d.key("ctrl+shift+g", 1.5)
        d.click(1150, 319, 1.5, twice=True)
        d.park()
        time.sleep(0.5)
        d.grab().save(out / "source-control.png")
        d.click(1417, 54, 1.2)
        d.park()
        time.sleep(0.5)
        d.grab().save(out / "diff.png")


def compose(out):
    from stage import Demo
    with Demo() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Local stack")
        right = d.split(d.first, "right")
        d.run(right, "codex", "clippy")
        d.hook("codex", right, hook_event_name="UserPromptSubmit", prompt="Review token refresh", turn_id="t1")
        d.call("pane.focus", pane=d.first)
        time.sleep(3.5)  # the folder scan runs in the background
        d.grab_popover(lambda: d.key("ctrl+shift+l", 1)).save(out / "compose-picker.png")
        d.key("Escape", 1)
        d.grab_popover(lambda: (d.key("ctrl+shift+l", 0.8), d.type("redis"), time.sleep(0.6))).save(out / "compose-search.png")
        d.key("Return", 5)
        d.park()
        time.sleep(0.5)
        d.grab().save(out / "compose-running.png")


def files(out):
    from stage import Demo, write_xlsx
    with Demo() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Reports")
        d.key("ctrl+shift+F9", 1.5)
        d.click(1146, 246)
        for y, name in ((270, "image"), (294, "table"), (318, "sheet")):
            d.click(1190, y, 1.2, twice=True)
            d.park()
            time.sleep(0.3)
            d.grab().save(out / f"viewer-{name}.png")
        d.click(1146, 342)
        d.click(1190, 390, 1.2, twice=True)
        d.park()
        time.sleep(0.3)
        d.grab().save(out / "editor.png")


def explorer(out):
    from stage import Demo
    with Demo() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Cache expiry")
        d.key("ctrl+shift+F9", 1.5)
        d.click(1141, 294)  # bottom folder first, so the rows above keep their place
        d.click(1141, 270)
        d.click(1190, 318, 1.2, twice=True)
        d.park()
        time.sleep(0.5)
        d.grab().save(out / "explorer.png")


def tools(out):
    from stage import Demo
    with Demo() as d:
        d.projects()
        time.sleep(1)
        before = d.grab()
        d.click(488, 55, 0.8)
        d.click(860, 292, 0.8)
        d.park()
        time.sleep(0.8)
        d.uncover(before, d.grab()).save(out / "launcher.png")
        d.key("Escape", 0.4)
        d.key("Escape", 1)
        d.park()
        time.sleep(1)
        d.grab_popover(lambda: (d.click(70, 881, 0.8), d.park(), time.sleep(0.8))).save(out / "limits.png")
        d.key("Escape", 1)
        d.key("ctrl+shift+h", 1)
        d.grab().save(out / "history.png")
        d.key("Escape", 0.5)
        d.key("ctrl+shift+p", 1)
        d.grab().save(out / "palette.png")
        d.key("Escape", 0.5)
        d.key("ctrl+comma", 1.2)
        d.park()
        time.sleep(0.3)
        d.grab().save(out / "settings.png")
        d.click(71, 449, 1.5)
        d.grab().save(out / "stats.png")


def small():
    from stage import Demo
    return Demo(scale=1, size=(1200, 750))


def rec_ask(out):
    from stage import Recorder
    with small() as d:
        a, *_ = d.projects()
        time.sleep(1)
        with Recorder(d, 0.2) as rec:
            time.sleep(1.5)
            d.ask(a)
            time.sleep(2)
            d.key("ctrl+shift+u", 1.5)
            d.key("1", 0.3)
            d.hook("claude", a, hook_event_name="Stop")
            time.sleep(1.5)
        rec.save(out / "agent-asks", 880)


def rec_review(out):
    from stage import Recorder
    with small() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Cache expiry")
        d.run(d.first, "cargo test", "5 passed")
        time.sleep(1)
        with Recorder(d) as rec:
            time.sleep(0.8)
            d.key("ctrl+shift+g", 1.6)
            d.click(910, 319, 1.2, twice=True)
            d.click(1177, 54, 1)
            for _ in range(4):
                d.key("F7", 0.8)
        rec.save(out / "review-diff", 960)


def rec_compose(out):
    from stage import Recorder
    with small() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Local stack")
        right = d.split(d.first, "right")
        d.run(right, "codex", "clippy")
        d.call("pane.focus", pane=d.first)
        time.sleep(3.5)
        before = d.grab()
        with Recorder(d) as rec:
            time.sleep(0.8)
            d.key("ctrl+shift+l", 1.2)
            d.type("redis", 160)
            time.sleep(1)
            d.key("Return", 5)
        rec.frames = [(t, im and d.uncover(before, im)) for t, im in rec.frames]
        rec.save(out / "compose-up", 960)


def rec_launcher(out):
    from stage import Recorder
    with small() as d:
        d.projects()
        time.sleep(1)
        before = d.grab()
        with Recorder(d, 0.2) as rec:
            time.sleep(0.8)
            d.click(488, 55, 1.4)
            d.click(860, 292, 1.6)
            d.click(680, 600, 0.2)
            d.park()
            time.sleep(2.2)
        rec.frames = [(t, im and d.uncover(before, im)) for t, im in rec.frames]
        rec.save(out / "launch-agent", 960)


def rec_table(out):
    from stage import Recorder, csv_rows
    with small() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Reports")
        d.key("ctrl+shift+F9", 1.5)
        with Recorder(d) as rec:
            time.sleep(0.5)
            d.click(906, 246, 0.7)
            d.click(950, 294, 0.1, twice=True)
            d.park()
            time.sleep(1.8)
            (d.home / "projects/atlas-api/reports/latency.csv").write_text(csv_rows(True))
            time.sleep(4.5)
        rec.save(out / "live-table", 960)


def rec_explorer(out):
    from stage import Recorder
    with small() as d:
        d.oxi("workspace", "rename", d.call("workspace.list")[0]["id"], "Cache expiry")
        d.key("ctrl+shift+F9", 1.5)
        with Recorder(d) as rec:
            time.sleep(0.5)
            d.click(901, 270, 0.9)
            d.click(950, 294, 1.2)
            d.click(950, 318, 1.4)
            d.click(1105, 100, 0.7)
            d.click(1000, 136, 0.3)
            d.type("ttl", 160)
            time.sleep(1.4)
            d.key("Return", 2)
        rec.save(out / "find-file", 960)


def theme(name):
    def scene(out):
        from stage import Demo
        with Demo(appearance=f'theme="{name}"') as d:
            d.projects()
            time.sleep(1.8)
            d.grab().save(out / f"theme-{name}.png")
    return scene


THEMES = ["tokyo_night", "dracula", "github_light", "willow_dream", "synthwave_84", "gruvbox_dark"]
SCENES = {f.__name__: f for f in (agents, review, compose, files, explorer, tools, rec_ask, rec_review, rec_compose, rec_launcher, rec_table, rec_explorer)} | {f"theme-{t}": theme(t) for t in THEMES}


def export(out):
    """Write the web and README sizes used by the site and docs."""
    from PIL import Image
    site, docs = HERE.parents[1] / "marketing-website/assets", HERE.parents[1] / "docs/assets"
    for name in [*TOUR_SHOTS, *(f"theme-{t}" for t in THEMES)]:
        im = Image.open(out / f"{name}.png").convert("RGB")
        width = 1100 if name.startswith("theme-") else 1600
        im.resize((width, width * im.height // im.width), Image.LANCZOS).save(site / f"{name}.webp", quality=84, method=6)
    for name, (shot, x, y, width) in CARDS.items():
        box = [2 * n for n in (x, y, x + width, y + width * 10 // 17)]
        Image.open(out / f"{shot}.png").convert("RGB").crop(box).resize((1190, 700), Image.LANCZOS).save(
            site / f"card-{name}.webp", quality=84, method=6)
    for name in RECORDINGS:
        shutil.copy(out / f"{name}.webp", site / f"{name}-clip.webp")
        shutil.copy(out / f"{name}.gif", docs / f"{name}.gif")
    grid = Image.new("RGB", (1440, 600))
    for n, theme_name in enumerate(THEMES):
        tile = Image.open(out / f"theme-{theme_name}.png").convert("RGB").resize((480, 300), Image.LANCZOS)
        grid.paste(tile, (n % 3 * 480, n // 3 * 300))
    grid.quantize(256, dither=Image.Dither.NONE).save(docs / "themes.png", optimize=True)
    for shot, name in README_SHOTS.items():
        im = Image.open(out / f"{shot}.png").convert("RGB").resize((1440, 900), Image.LANCZOS)
        im.quantize(256, dither=Image.Dither.NONE).save(docs / f"{name}.png", optimize=True)


TOUR_SHOTS = ["agents", "launcher", "needs-input", "limits", "diff", "compose-search", "compose-running", "explorer", "viewer-table"]
# Feature cards show the part that matters: screenshot, left, top and width in window pixels.
CARDS = {"workspaces": ("agents", 0, 36, 860), "agents": ("notifications", 270, 0, 780), "compose": ("compose-picker", 400, 40, 760),
         "usage": ("stats", 420, 375, 860), "source-control": ("source-control", 580, 30, 860), "editor": ("explorer", 580, 30, 860),
         "palette": ("palette", 290, 200, 860), "themes": ("settings", 420, 110, 860)}
RECORDINGS = ["agent-asks", "review-diff", "compose-up", "launch-agent", "live-table", "find-file"]
README_SHOTS = {"needs-input": "hero", "notifications": "notifications", "palette": "palette", "compose-search": "compose-picker",
                "compose-running": "compose-running", "launcher": "launcher", "limits": "usage", "diff": "diff",
                "viewer-table": "table-viewer", "editor": "editor", "settings": "theme-gallery", "history": "history"}


def sandboxed(scene, out):
    run = out / f".run-{scene}"
    run.mkdir(mode=0o700, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if k not in ("WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS")} | {"XDG_RUNTIME_DIR": str(run)}
    cmd = ["dbus-run-session", f"--config-file={HERE / 'bus.conf'}", "--", "xvfb-run", "-a", "-s", "-screen 0 2880x1800x24",
           sys.executable, __file__, "--scene", scene, str(out)]
    t = time.time()
    try:
        r = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=90)
        code, text = r.returncode, r.stdout + r.stderr
    except subprocess.TimeoutExpired:
        code, text = 1, "took longer than 90 s"
    print(f"{'ok  ' if code == 0 else 'FAIL'} {scene} {time.time() - t:.1f}s" + ("" if code == 0 else "\n" + text[-400:]), flush=True)
    subprocess.run(["rm", "-rf", str(run)])
    return code


def main():
    if sys.argv[1:2] == ["--scene"]:
        SCENES[sys.argv[2]](pathlib.Path(sys.argv[3]))
        return 0
    if sys.argv[1:2] == ["--export"]:
        export(pathlib.Path(sys.argv[2]))
        return 0
    if len(sys.argv) < 2:
        print(__doc__, "Scenes:", " ".join(SCENES))
        return 2
    out = pathlib.Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        return max(pool.map(lambda s: sandboxed(s, out), sys.argv[2:] or SCENES))


if __name__ == "__main__":
    sys.exit(main())
