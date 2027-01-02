"""Runs BUA Dive's benchmarks and writes one summary. See README.md.

    python benchmarks/run.py [suite ...]    web games pages reflex engine sites driver desktop android
                                            (default: web games pages reflex desktop)

Results go to %LOCALAPPDATA%\\BUADive-Computer\\bench-results\\<time>\\summary.md.
Keep your hands off the mouse and keyboard while it runs.
"""
import json
import os
import re
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

import agent_task

here = Path(__file__).resolve().parent
local = Path(os.environ["LOCALAPPDATA"]) / "BUADive-Computer"
rtbench = Path(os.environ.get("BUADIVE_RTBENCH", local / "RealtimeBench"))
stamp = time.strftime("%Y%m%d-%H%M%S")
out = local / "bench-results" / stamp
provider = os.environ.get("TASK_PROVIDER", "codex")
model = os.environ.get("TASK_MODEL", "gpt-6.1-terra")
GAMES = ["clickgrid", "aim", "moles", "fruit", "breakout", "birds", "runner"]
PLAY = "Play the game in this window. Click it to start and get the best score you can; the window title shows the result when it ends."
RUNNER = "Play the game in this window. Space starts it and jumps; get the best score you can; the window title shows the score."
PAGES = [
    ("wizard", "bua-wizard",
     "Run the setup: start it, pick the Pro plan, enter the name Sam Lee, sign up for the newsletter, continue and finish the setup.",
     r"done plan=Pro name=Sam Lee news=true"),
    ("flights", "bua-flights",
     "On the Flight search page, search direct flights to Dubai, then search flights to London with the direct box unticked.",
     r"all=Dubai\+direct,London(\s|$)"),
]
SITES = [
    ("human-benchmark-aim", "https://humanbenchmark.com/tests/aim", "Human Benchmark",
     "Do the aim trainer test on this page: click the target to start, then hit all 30 targets as fast as possible until the average time per target is shown. Report that average."),
    ("aimtrainer-challenge", "https://aimtrainer.io/challenge", "Challenge - Aim Trainer",
     "Play the aim challenge on this page: press PLAY and hit every target until the game ends (three lives are lost). Then report the hits and speed shown."),
    ("fruit-ninja", "https://www.gamepix.com/play/fruit-ninja", "Fruit Ninja",
     "Play Fruit Ninja on this page: click Play now, get past any advert without clicking it, start a Classic game, slice as many fruits as you can and never slice bombs, until the game ends or about 60 seconds of play. Then report the score."),
    ("google-snake", "https://www.google.com/fbx?fbx=snake_arcade", "Snake",
     "Play the snake game on this page: press Play and eat as many apples as you can without crashing. Stop after about 60 seconds or when the game ends, then report the score."),
    ("dino", "https://chromedino.com/", "Dinosaur Game",
     "Play the dinosaur game on this page: press space to start, jump over the cacti and duck under the birds, and get the highest score you can until you crash or about 60 seconds pass. Then report the score."),
    ("subway-surfers", "https://poki.com/en/g/subway-surfers", "Subway Surfers",
     "Play Subway Surfers on this page: start the game, get past any advert without clicking on it, then run as far as you can, changing lanes with left and right, jumping with up and rolling with down, until you crash or about 60 seconds pass. Then report the score."),
]


def write(title, headers, rows, note=""):
    """Appends one table to the summary as soon as its suite is done."""
    lines = [f"## {title}", "", "| " + " | ".join(headers) + " |", "|" + "---|" * len(headers)]
    lines += ["| " + " | ".join(str(cell).replace("|", "/") for cell in row) + " |" for row in rows]
    if note:
        lines += ["", "```", note.strip(), "```"]
    with open(out / "summary.md", "a", encoding="utf-8") as summary:
        summary.write("\n".join(lines) + "\n\n")
    print("\n".join(lines), flush=True)


def realtime(label, indices, effort):
    """Realtime-Bench through its own runner; only the web tasks need its server."""
    python = rtbench / "bench/.venv/Scripts/python.exe"
    folder = f"{stamp}-{label}"
    env = dict(os.environ, BUADIVE_BENCH_PROVIDER=provider, BUADIVE_BENCH_MODEL=model,
               BUADIVE_BENCH_EFFORT=effort, BUADIVE_BENCH_EXE=str(agent_task.exe))
    env.pop("CLAUDECODE", None)
    server = None
    if label == "web":
        server = subprocess.Popen([python, "-m", "realtime_tasks.web.app"], cwd=rtbench / "bench",
                                  env=dict(env, RT_SUITE_PORT="15093"), stdin=subprocess.DEVNULL,
                                  stdout=open(out / "web-server.log", "wb"), stderr=subprocess.STDOUT)
    try:
        if server:
            for _ in range(60):
                try:
                    urllib.request.urlopen("http://127.0.0.1:15093/", timeout=2)
                    break
                except OSError:
                    time.sleep(1)
        with open(out / f"{label}.log", "wb") as log:
            subprocess.run([python, "tools/round.py", folder, *map(str, indices)], cwd=rtbench, env=env,
                           stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    finally:
        if server:
            server.terminate()
    rows = []
    for path in sorted((rtbench / folder).glob("*/result.json")):
        r = json.loads(path.read_text(encoding="utf-8"))
        passed = "pass" if r["evaluation"].get("resolved") else "FAIL"
        rows.append((r["task"], passed, f"{r['seconds']:.0f} s", r["reason"]))
    stats = subprocess.run([python, "tools/bench_stats.py", folder], cwd=rtbench, env=env,
                           capture_output=True, text=True, encoding="utf-8", errors="replace").stdout
    total = f"{sum(row[1] == 'pass' for row in rows)}/{len(indices)}"
    write(f"Realtime-Bench {label}: {total} ({effort})", ["task", "result", "time", "reason"], rows, stats)


def own_page(name, page, word, goal, **env):
    """One run of the agent on a page, with extra environment for it."""
    saved = dict(os.environ)
    os.environ.setdefault("TASK_EFFORT", "app")
    os.environ.update(env)
    try:
        return agent_task.run(out / name, page, word, goal)
    except RuntimeError as error:
        return {"seconds": None, "titles": [str(error)], "log": str(out / name)}
    finally:
        os.environ.clear()
        os.environ.update(saved)


def pages():
    rows = []
    variants = [("", {"DIVE": "0"})]
    if os.environ.get("BUADIVE_DRIVER_LORA"):
        variants.append((" (drive)", {"DIVE": "1"}))
    for suffix, env in variants:
        for name, word, goal, passes in PAGES:
            r = own_page(f"{name}{suffix.strip()}", here / f"pages/{name}.html", word, goal, **env)
            title = " ".join(r["titles"])
            rows.append((name + suffix, "pass" if re.search(passes, title) else "FAIL", f"{r['seconds']} s", title))
    write("Form and wizard pages", ["page", "result", "time", "title"], rows)


def reflex():
    rows = []
    for game in GAMES:
        r = own_page(f"reflex-{game}", here / f"reflex/{game}.html", "bua-", RUNNER if game == "runner" else PLAY, SHOT="1")
        title = next((t for t in r["titles"] if t.startswith("bua-")), " ".join(r["titles"]))
        rows.append((game, title, f"{r['seconds']} s"))
    write("Reflex games (the model writes the script)", ["game", "result", "time"], rows)


def engine():
    """The same games with hand-written scripts: what the engine can do without a model."""
    env = dict(os.environ, AGENT_EXE=str(agent_task.exe))
    rows = []
    for game in GAMES[:-1]:
        p = subprocess.run([sys.executable, "-X", "utf8", here / "reflex/ceiling.py", game], env=env,
                           capture_output=True, text=True, encoding="utf-8", errors="replace")
        title = next((line.split("TITLE", 1)[1].strip() for line in p.stdout.splitlines() if "TITLE" in line), p.stderr[-200:])
        rows.append((game, title))
    write("Engine limit (hand-written scripts)", ["game", "result"], rows)


def sites():
    """Real sites. The result is on the page: check end.png in each run's folder."""
    rows = []
    only = os.environ.get("BENCH_SITES")  # names, comma separated
    for name, url, word, goal in SITES:
        if only and name not in only.split(","):
            continue
        r = own_page(name, url, word, goal, MAX="1", SHOT="1", TASK_SECONDS="240")
        trace = Path(r["log"]) / "trace.md"
        text = trace.read_text(encoding="utf-8", errors="replace") if trace.exists() else ""
        summary = re.search(r"\*\*Summary\*\*: (.*)", text)
        rows.append((name, summary.group(1) if summary else " ".join(r["titles"]), f"{r['seconds']} s", r["log"]))
    write("Real sites", ["site", "agent's report", "time", "folder"], rows)


def desktop():
    """Dragging files and placing windows, judged from where they end up."""
    import desktop_tasks

    write("Desktop: files and windows", ["task", "result", "time", "what happened"],
          [desktop_tasks.run(name, out / name) for name in desktop_tasks.TASKS])


def android():
    """Tasks on an Android emulator, judged from the phone's own state."""
    import android_tasks

    write("Android emulator", ["task", "result", "time", "what happened"], android_tasks.run_all(out))


def driver():
    """The trained drive adapter on held-out examples, through the app."""
    folder = Path(os.environ["BUADIVE_DRIVER_VALS"])
    rows = []
    for name in ("val_seen", "val_unseen"):
        env = dict(os.environ, BUADIVE_DRIVER_EVAL=str(folder / f"{name}.jsonl"))
        env.setdefault("BUADIVE_DRIVER_LIMIT", "100")
        p = subprocess.run(["cargo", "test", "--release", "-p", "buadive-agent", "--lib", "driver_on_examples",
                            "--", "--ignored", "--nocapture"], cwd=here.parent, env=env, capture_output=True,
                           text=True, encoding="utf-8", errors="replace")
        (out / f"driver-{name}.log").write_text(p.stdout + p.stderr, encoding="utf-8")
        line = next((line for line in p.stdout.splitlines() if line.startswith("exact ")), "no result: see the log")
        rows.append((name, os.environ.get("BUADIVE_DRIVER_LORA", "?"), line))
    write("Drive adapter", ["examples", "adapter", "result"], rows)


if __name__ == "__main__":
    suites = {"web": lambda: realtime("web", range(10), os.environ.get("BENCH_EFFORT", "off")),
              "games": lambda: realtime("games", range(10, 15), os.environ.get("BENCH_EFFORT", "adaptive")),
              "pages": pages, "reflex": reflex, "engine": engine, "sites": sites, "driver": driver,
              "desktop": desktop, "android": android}
    chosen = sys.argv[1:] or ["web", "games", "pages", "reflex", "desktop"]
    unknown = [name for name in chosen if name not in suites]
    if unknown:
        sys.exit(f"unknown suite {unknown[0]}; choose from {', '.join(suites)}")
    out.mkdir(parents=True)
    build = subprocess.run(["git", "log", "-1", "--format=%h %s"], cwd=here.parent, capture_output=True, text=True).stdout
    with open(out / "summary.md", "w", encoding="utf-8") as summary:
        summary.write(f"# Benchmarks {stamp}\n\nModel {provider}/{model}. Build: {build.strip()}\n\n")
    for name in chosen:
        try:
            suites[name]()
        except Exception as error:  # one broken suite must not lose the others
            write(f"{name}: did not run", ["error"], [(f"{type(error).__name__}: {error}",)])
    print("summary:", out / "summary.md")
