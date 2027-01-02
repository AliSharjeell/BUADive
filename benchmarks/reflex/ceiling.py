"""The speed limit of `play` on the reflex games: hand-written scripts, no model.

Usage: ceiling.py [game ...]   (default: all)
Runs each page in a private Chrome window, takes a screenshot and plays through
`buadive mcp`, then reads the result from the window title. Only processes started here
are closed.
"""
import ctypes
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

here = Path(__file__).resolve().parent
exe = Path(os.environ.get("AGENT_EXE", here.parents[1] / "target/release/buadive.exe"))
work = Path(tempfile.gettempdir()) / "bua-reflex"
user32 = ctypes.windll.user32
front = user32.GetForegroundWindow()

# Each script starts the game itself and ends when the title says done or time runs out.
START = "click(width() / 2, height() / 2); "
CLICK_NEW = """
let lx = -99; let ly = -99; let at = 0;
loop {
  look();
  let t = find(COLOUR, 0, 0, width(), height(), 55);
  if t.len > 0 {
    let x = t[0].x; let y = t[0].y;
    if (x - lx).abs() > 6 || (y - ly).abs() > 6 || now() - at > 250 { click(x, y); lx = x; ly = y; at = now(); }
  }
}
"""
SCRIPTS = {
    "clickgrid": START + CLICK_NEW.replace("COLOUR", "0x38bdf8"),
    "aim": START + CLICK_NEW.replace("COLOUR", "0xef4444"),
    "moles": START + """
let seen = [];
loop {
  look();
  let t = now(); let keep = [];
  for s in seen { if t - s.at < 500 { keep.push(s); } }
  seen = keep;
  for m in find(0x8b5a2b, 0, 0, width(), height(), 45) {
    if m.n < 200 { continue; }
    let fresh = true;
    for s in seen { if (s.x - m.x).abs() < 40 && (s.y - m.y).abs() < 60 { fresh = false; } }
    if fresh { click(m.x, m.y); seen.push(#{x: m.x, y: m.y, at: t}); }
  }
}
""",
    "fruit": START + """
let colours = [0xdc2626, 0xf97316, 0x84cc16, 0xfacc15];
let last = []; let prev_t = now();
loop {
  look();
  let t = now(); let dt = t - prev_t; prev_t = t;
  let bombs = find(0x111111, 0, 0, width(), height(), 30);
  let found = [];
  for c in colours { for f in find(c, 0, 0, width(), height(), 45) { if f.n > 300 { found.push(f); } } }
  for f in found {
    let vx = 0; let vy = 0;
    for p in last { if (p.x - f.x).abs() < 50 && (p.y - f.y).abs() < 50 && dt > 0 { vx = (f.x - p.x) * 25 / dt; vy = (f.y - p.y) * 25 / dt; } }
    let x = f.x + vx; let y = f.y + vy;
    if y > height() - 10 { continue; }
    let safe = true;
    for b in bombs { if b.n > 300 && (b.y - y).abs() < 45 && (b.x - x).abs() < 90 { safe = false; } }
    if safe { drag(x - 40, y, x + 40, y, 20); break; }
  }
  last = found;
}
""",
    "breakout": START + """
let px = width() / 2; let py = height() - (height() * 18 / 440);
let bx = -1.0; let by = -1.0;
loop {
  look();
  let t = find(0xffffff, 0, 0, width(), height() - 20, 25);
  if t.len > 0 {
    let x = t[0].x.to_float(); let y = t[0].y.to_float();
    let target = x;
    if by >= 0.0 && y > by + 0.5 {
      let vx = x - bx; let vy = y - by;
      let steps = (py.to_float() - y) / vy;
      target = x + vx * steps;
      let w = width().to_float();
      while target < 0.0 || target > w { if target < 0.0 { target = -target; } else { target = 2.0 * w - target; } }
    }
    bx = x; by = y;
    hover(target, py);
  }
}
""",
    "birds": START + """
let shot = [];
loop {
  look();
  let t = now(); let keep = [];
  for s in shot { if t - s.at < 250 { keep.push(s); } }
  shot = keep;
  for b in find(0x292524, 0, 0, width(), height(), 28) {
    if b.n < 150 { continue; }
    let fresh = true;
    for s in shot { if (s.x - b.x).abs() < 50 && (s.y - b.y).abs() < 40 { fresh = false; } }
    if fresh { click(b.x, b.y); shot.push(#{x: b.x, y: b.y, at: t}); break; }
  }
}
""",
}
SECONDS = {"clickgrid": 22, "aim": 30, "moles": 25, "fruit": 25, "breakout": 32, "birds": 35}


def titles(word):
    found = []

    def collect(hwnd, _):
        text = ctypes.create_unicode_buffer(300)
        user32.GetWindowTextW(ctypes.c_void_p(hwnd), text, 300)
        if word in text.value and user32.IsWindowVisible(ctypes.c_void_p(hwnd)):
            found.append(text.value)
        return True

    proc = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    user32.EnumWindows(proc(collect), 0)
    return found


def run(game):
    config = work / "appdata" / "BUADive-Computer"
    config.mkdir(parents=True, exist_ok=True)
    # A config without provider, model and effort does not load, so start from the user's.
    raw = json.loads((Path(os.environ["APPDATA"]) / "BUADive-Computer/config.json").read_text(encoding="utf-8-sig"))
    settings = {k: v for k, v in raw.items() if type(v) in (int, bool)}
    settings.update({k: raw[k] for k in ("provider", "model", "reasoning_effort", "hotkeys", "voice", "excluded_apps")})
    settings.update(byok={}, pointer_independent_mode=False, local_reflex_enabled=False)
    (config / "config.json").write_text(json.dumps(settings), encoding="utf-8")
    env = dict(os.environ, APPDATA=str(work / "appdata"), RUST_LOG="warn")
    browser = subprocess.Popen(
        [r"C:\Program Files\Google\Chrome\Application\chrome.exe", f"--user-data-dir={work / 'chrome'}",
         "--no-first-run", "--no-default-browser-check", "--disable-sync", "--force-renderer-accessibility",
         "--window-position=100,60", "--window-size=900,560", f"--app={(here / f'{game}.html').as_uri()}"])
    server = None
    try:
        for _ in range(40):
            if titles("bua-"):
                break
            time.sleep(0.25)
        time.sleep(1.0)
        server = subprocess.Popen([str(exe), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env, text=True, encoding="utf-8",
                                  creationflags=0x08000000)
        replies = queue.Queue()
        threading.Thread(target=lambda: [replies.put(l) for l in server.stdout], daemon=True).start()
        ids = [0]

        def rpc(method, params, timeout=60):
            ids[0] += 1
            server.stdin.write(json.dumps({"jsonrpc": "2.0", "id": ids[0], "method": method, "params": params}) + "\n")
            server.stdin.flush()
            while True:
                reply = json.loads(replies.get(timeout=timeout))
                if reply.get("id") == ids[0]:
                    return reply

        def act(tool, args, timeout=60):
            reply = rpc("tools/call", {"name": "desktop_act", "arguments": {"tool": tool, "args": args}}, timeout)
            return reply["result"]["content"][0]["text"]

        rpc("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                           "clientInfo": {"name": "ceiling", "version": "1"}})
        act("window_control", {"action": "focus", "title": "bua-"})
        shot = act("screenshot", {"resolution": "480p"}).split("\n")
        print(f"{game}: {shot[-1][:110]}")
        result = act("play", {"script": SCRIPTS[game], "seconds": SECONDS[game]}, timeout=SECONDS[game] + 30)
        print(f"{game}: " + "\n    ".join(result.strip().splitlines()[1:]))
        print(f"{game}: TITLE {titles('bua-')}")
    finally:
        if server:
            server.kill()
        subprocess.run(["taskkill", "/PID", str(browser.pid), "/T", "/F"], capture_output=True)
        time.sleep(1.0)


# SCRIPT=<file> plays one game with your own script instead.
if os.environ.get("SCRIPT"):
    SCRIPTS = {name: Path(os.environ["SCRIPT"]).read_text(encoding="utf-8") for name in sys.argv[1:]}
try:
    for name in sys.argv[1:] or SCRIPTS:
        run(name)
finally:
    user32.SetForegroundWindow(ctypes.c_void_p(front))
