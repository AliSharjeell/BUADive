"""Android emulator tasks. The agent works in the emulator's window with the mouse, as a user
would; each task is judged from the phone's own state, read with adb.

An emulator is booted if none runs, with the flags that work on this laptop, and shut down
again afterwards. BUADIVE_AVD names another virtual device.
"""
import ctypes
import os
import subprocess
import threading
import time
from ctypes import wintypes
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote

import agent_task
from desktop_tasks import rect_of, work_area

here = Path(__file__).resolve().parent
sdk = Path(os.environ.get("ANDROID_HOME") or Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk")
AVD = os.environ.get("BUADIVE_AVD", "Pixel_10_Pro_XL")
SERIAL = "emulator-5554"
PHONE = "Android Emulator"


def adb(*args):
    return subprocess.run([sdk / "platform-tools/adb.exe", "-s", SERIAL, *args], capture_output=True, text=True,
                          errors="replace", timeout=30).stdout.strip()


def shell(command):
    return adb("shell", command)


def booted():
    return shell("getprop sys.boot_completed") == "1"


def boot():
    """The emulator started here, or None if one was already running."""
    if booted():
        return None
    # Software graphics: with the laptop's GPU the window freezes during animation.
    emulator = subprocess.Popen(
        [sdk / "emulator/emulator.exe", "-avd", AVD, "-read-only", "-no-snapshot-save", "-no-audio",
         "-no-boot-anim", "-gpu", "swangle", "-skin", "720x1600"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(240):
        if booted():
            time.sleep(8)
            return emulator
        time.sleep(1)
    emulator.kill()
    raise RuntimeError("the emulator did not boot in 4 minutes")


def fit_window():
    """A tall phone window runs under the taskbar, where a tap opens whatever is pinned there."""
    found = agent_task.windows(PHONE)
    if not found:
        raise RuntimeError("the emulator has no window (was it started headless?)")
    hwnd = wintypes.HWND(found[0][0])
    left, top, right, bottom = rect_of(found[0][0])
    _, area_top, _, area_bottom = work_area()
    if top < area_top or bottom > area_bottom:
        height = area_bottom - area_top
        ctypes.windll.user32.SetWindowPos(hwnd, 0, left, area_top, (right - left) * height // (bottom - top),
                                          height, 0x0004)
        time.sleep(1.5)


def dark_theme():
    shell("cmd uimode night no")
    goal = "On the Android phone in the emulator window, turn on the dark theme in the Settings app."

    def check():
        state = shell("cmd uimode night")
        return "yes" in state, state

    return goal, check, lambda: shell("cmd uimode night no")


def screen_timeout():
    before = shell("settings get system screen_off_timeout")
    shell("settings put system screen_off_timeout 60000")
    goal = "On the Android phone in the emulator window, set the screen timeout to 10 minutes in the Settings app."

    def check():
        now = shell("settings get system screen_off_timeout")
        return now == "600000", f"screen timeout {now} ms"

    return goal, check, lambda: shell(f"settings put system screen_off_timeout {before or 60000}")


def phone_game():
    """The aim game in the phone's browser; the page reports to the server what happened."""
    titles = []

    class Handler(SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path.startswith("/log?"):
                titles.append(unquote(self.path[5:]))
                self.send_response(204)
                self.end_headers()
                return
            super().do_GET()

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(Handler, directory=str(here / "reflex")))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # 10.0.2.2 is this computer, seen from the phone.
    shell(f"am start -a android.intent.action.VIEW -d http://10.0.2.2:{server.server_address[1]}/aim.html")
    for _ in range(80):
        if titles:
            break
        time.sleep(0.25)
    if not titles:
        server.shutdown()
        raise RuntimeError("the game page did not open on the phone (a first-run screen in its browser?)")
    goal = ("Play the game on the Android phone in the emulator window: tap it to start, then hit every target "
            "as fast as you can until it ends by itself.")

    def check():
        done = [t for t in titles if " done " in t]
        return bool(done), done[-1] if done else titles[-1]

    return goal, check, server.shutdown


TASKS = {"dark-theme": dark_theme, "screen-timeout": screen_timeout, "phone-game": phone_game}


def run(name, out):
    saved = dict(os.environ)
    os.environ.setdefault("TASK_EFFORT", "app")
    os.environ.setdefault("TASK_SECONDS", "200")
    restore = None
    try:
        # Every task starts from the home screen.
        shell("am force-stop com.android.settings")
        shell("input keyevent KEYCODE_HOME")
        fit_window()
        goal, check, restore = TASKS[name]()
        result = agent_task.run(out, "-", PHONE, goal)
        time.sleep(1.5)
        ok, detail = check()
        return name, "pass" if ok else "FAIL", f"{result['seconds']} s", detail
    except (RuntimeError, subprocess.TimeoutExpired) as error:
        return name, "FAIL", "", str(error)
    finally:
        if restore:
            restore()
        os.environ.clear()
        os.environ.update(saved)


def run_all(out, names=()):
    """Rows of `(name, pass or FAIL, seconds, what happened)`."""
    ctypes.windll.shcore.SetProcessDpiAwareness(2)
    emulator = boot()
    try:
        return [run(name, out / name) for name in names or TASKS]
    finally:
        if emulator:
            adb("emu", "kill")
            try:
                emulator.wait(60)
            except subprocess.TimeoutExpired:
                emulator.kill()
