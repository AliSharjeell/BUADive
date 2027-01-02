"""Runs one task with a built BUA Dive on a page of its own.

Usage: agent_task.py <out-folder> <page.html, URL or -> <title word or -> <goal...>

Settings go to a private APPDATA, so the user's memory and session are untouched. A page opens
in a private Chrome profile; only processes started here are closed. The run stops before
starting if the wrong window has the focus.

Environment: TASK_PROVIDER, TASK_MODEL, TASK_EFFORT (off; "app" passes none, as the app does),
TASK_SECONDS (150), TASK_CODEX_HOME (another Codex account), MAX=1 (maximize the window),
DIVE=1 (offer the local drive model), SHOT=1 (save the screen at the end, needs Pillow),
AGENT_EXE, CHROME.
"""
import ctypes
import json
import os
import subprocess
import sys
import time
from pathlib import Path

repo = Path(__file__).resolve().parents[1]
exe = Path(os.environ.get("AGENT_EXE", repo / "target/release/buadive.exe"))
chrome = os.environ.get("CHROME", r"C:\Program Files\Google\Chrome\Application\chrome.exe")
profile = Path(os.environ["LOCALAPPDATA"]) / "BUADive-Computer/bench-chrome"
user32 = ctypes.windll.user32


def front():
    title = ctypes.create_unicode_buffer(300)
    user32.GetWindowTextW(user32.GetForegroundWindow(), title, 300)
    return title.value


def windows(word):
    """(handle, title) of the visible windows whose title contains `word`."""
    found = []

    def collect(hwnd, _):
        title = ctypes.create_unicode_buffer(300)
        user32.GetWindowTextW(hwnd, title, 300)
        if word in title.value and user32.IsWindowVisible(hwnd):
            found.append((hwnd, title.value))
        return True

    callback = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)(collect)
    user32.EnumWindows(callback, 0)
    return found


def focus(target):
    """Brings a window forward; Windows refuses a plain SetForegroundWindow from here."""
    kernel = ctypes.windll.kernel32
    thread = user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), None)
    user32.AttachThreadInput(kernel.GetCurrentThreadId(), thread, True)
    user32.keybd_event(0x12, 0, 0, 0)  # a held Alt lets a background process take the foreground
    user32.SetForegroundWindow(target)
    user32.keybd_event(0x12, 0, 2, 0)
    user32.BringWindowToTop(target)
    user32.AttachThreadInput(kernel.GetCurrentThreadId(), thread, False)


def run(out, page, word, goal):
    """Runs the task and returns {"seconds", "titles", "log"}."""
    out, page = Path(out), str(page)
    out.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, RUST_LOG="warn")
    if os.environ.get("TASK_CODEX_HOME"):
        env["CODEX_HOME"] = os.environ["TASK_CODEX_HOME"]
    # A key in the environment would bill the API instead of the signed-in account, and a
    # surrounding coding agent's variables would change how its own CLI behaves.
    for key in list(env):
        if key in ("OPENAI_API_KEY", "CODEX_API_KEY", "CLAUDECODE") or (
                key.startswith("CLAUDE_CODE_") and key != "CLAUDE_CODE_OAUTH_TOKEN"):
            env.pop(key)
    raw = json.loads((Path(os.environ["APPDATA"]) / "BUADive-Computer/config.json").read_text(encoding="utf-8-sig"))
    config = {k: v for k, v in raw.items() if type(v) in (int, bool)}
    config.update({k: raw[k] for k in ("provider", "model", "reasoning_effort", "hotkeys", "voice", "excluded_apps")})
    config.update(byok={}, ultra_fast_mode=True, codex_fast=True, cli_isolation=True, realtime_mode=True,
                  local_reflex_enabled=False, pointer_independent_mode=False,
                  onejev_enabled=os.environ.get("DIVE") == "1",  # only the drive tool, no reflex shortcuts
                  provider=os.environ.get("TASK_PROVIDER", "codex"),
                  model=os.environ.get("TASK_MODEL", "gpt-6.1-terra"))
    settings = out / "appdata/BUADive-Computer/config.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(json.dumps(config), encoding="utf-8")
    env["APPDATA"] = str(out / "appdata")

    effort = os.environ.get("TASK_EFFORT", "off")
    browser = None
    previous = user32.GetForegroundWindow()
    result = {"seconds": None, "titles": [], "log": str(out)}
    try:
        if page != "-":
            url = page if page.startswith("http") else Path(page).resolve().as_uri()
            browser = subprocess.Popen(
                [chrome, f"--user-data-dir={profile}", "--no-first-run", "--no-default-browser-check",
                 "--disable-sync", "--force-renderer-accessibility",
                 "--disable-features=CalculateNativeWinOcclusion",
                 "--window-position=100,60", "--window-size=900,560", f"--app={url}"])
        if word != "-":  # also an existing window, such as an emulator, that is left open
            for _ in range(40):
                if windows(word):
                    break
                time.sleep(0.25)
            time.sleep(1.0)
            if not windows(word):
                raise RuntimeError(f"no window titled {word!r}")
            if os.environ.get("MAX"):  # some games refuse a small window
                user32.ShowWindow(windows(word)[0][0], 3)
                time.sleep(2.0)
            if word not in front():
                focus(windows(word)[0][0])
                time.sleep(0.3)
            if word not in front():
                raise RuntimeError(f"the test window did not come to the front ({front()[:60]!r})")
        started = time.monotonic()
        with open(out / "output.log", "wb") as log:
            agent = subprocess.Popen(
                [str(exe), "run", "--provider", config["provider"], "--model", config["model"],
                 *([] if effort == "app" else ["--effort", effort]),
                 *(["--fast"] if config["provider"] == "codex" else []),
                 "--realtime", "--fresh", "--trace-out", str(out / "trace.md"), goal],
                stdout=log, stderr=subprocess.STDOUT, env=env, creationflags=0x08000000)
            while agent.poll() is None and time.monotonic() - started < float(os.environ.get("TASK_SECONDS", "150")):
                time.sleep(0.1)
            if agent.poll() is None:
                agent.terminate()
                agent.wait(10)
        result["seconds"] = round(time.monotonic() - started, 1)
        if os.environ.get("SHOT"):
            try:
                from PIL import ImageGrab
                ImageGrab.grab().save(out / "end.png")
            except ImportError:
                pass
        result["titles"] = [title for _, title in windows(word)] if word != "-" else []
    finally:
        if browser:
            subprocess.run(["taskkill", "/PID", str(browser.pid), "/T", "/F"], capture_output=True)
            user32.SetForegroundWindow(previous)
    return result


if __name__ == "__main__":
    out, page, word = sys.argv[1:4]
    print(json.dumps(run(out, page, word, " ".join(sys.argv[4:]))))
