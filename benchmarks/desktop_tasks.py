"""Desktop tasks: dragging files and placing windows. Each is judged from what actually
happened, where the files are and where the windows are, not from the agent's report.

Folders are made in a temporary directory, and only windows opened here are closed.
"""
import ctypes
import os
import shutil
import subprocess
import tempfile
import time
from ctypes import wintypes
from pathlib import Path

import agent_task

user32 = ctypes.windll.user32
WM_CLOSE = 0x0010
NEAR = 30  # pixels a window may be off its place


def rect_of(hwnd):
    """The window as seen, without the invisible border Windows adds around it."""
    rect = wintypes.RECT()
    ctypes.windll.dwmapi.DwmGetWindowAttribute(wintypes.HWND(hwnd), 9, ctypes.byref(rect), ctypes.sizeof(rect))
    return rect.left, rect.top, rect.right, rect.bottom


def work_area():
    rect = wintypes.RECT()
    user32.SystemParametersInfoW(0x0030, 0, ctypes.byref(rect), 0)
    return rect.left, rect.top, rect.right, rect.bottom


def half(side):
    left, top, right, bottom = work_area()
    middle = (left + right) // 2
    return (left, top, middle, bottom) if side == "left" else (middle, top, right, bottom)


def placed(hwnd, side):
    return all(abs(a - b) <= NEAR for a, b in zip(rect_of(hwnd), half(side)))


def place(hwnd, x, y, w, h):
    user32.ShowWindow(wintypes.HWND(hwnd), 9)  # restore, if it opened maximized
    user32.SetWindowPos(wintypes.HWND(hwnd), 0, x, y, w, h, 0x0004)


def opened(word, before):
    """Waits for a window of ours titled `word` that was not there before."""
    for _ in range(60):
        new = [hwnd for hwnd, _ in agent_task.windows(word) if hwnd not in before]
        if new:
            time.sleep(1.0)
            return new[0]
        time.sleep(0.25)
    raise RuntimeError(f"no window titled {word!r} opened")


class Stage:
    """What one task opens and makes, and removes again."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp(prefix="bua-desk-"))
        self.folders, self.browsers = [], []

    def folder(self, name, files):
        path = self.root / name
        path.mkdir(parents=True)
        for file in files:
            (path / file).write_text(f"{file}\n", encoding="utf-8")
        return path

    def explorer(self, path):
        if agent_task.windows(path.name):
            raise RuntimeError(f"a window titled {path.name!r} is already open")
        before = {hwnd for hwnd, _ in agent_task.windows(path.name)}
        subprocess.Popen(["explorer", str(path)])
        self.folders.append(opened(path.name, before))
        return self.folders[-1]

    def page(self, title, colour):
        page = self.root / f"{title}.html"
        page.write_text(f"<title>{title}</title><body style='background:{colour};font:40px sans-serif'>{title}",
                        encoding="utf-8")
        if agent_task.windows(title):
            raise RuntimeError(f"a window titled {title!r} is already open")
        self.browsers.append(subprocess.Popen(
            [agent_task.chrome, f"--user-data-dir={agent_task.profile}-desk", "--no-first-run",
             "--no-default-browser-check", "--disable-sync", "--force-renderer-accessibility",
             "--window-size=700,500", f"--app={page.as_uri()}"]))
        return opened(title, set())

    def close(self):
        for hwnd in self.folders:
            user32.PostMessageW(wintypes.HWND(hwnd), WM_CLOSE, 0, 0)
        for browser in self.browsers:
            if browser.poll() is None:  # a second launch hands its window to the first and exits
                subprocess.run(["taskkill", "/PID", str(browser.pid), "/T", "/F"], capture_output=True)
        time.sleep(1.0)
        shutil.rmtree(self.root, ignore_errors=True)


def names(folder):
    return sorted(p.name for p in folder.iterdir() if p.is_file())


def drag_files(stage):
    reports = ["report-q1.pdf", "report-q2.pdf", "report-q3.pdf"]
    others = ["budget.csv", "notes.txt", "photo.png"]
    inbox = stage.folder("bua-inbox", reports + others)
    (inbox / "Archive").mkdir()
    place(stage.explorer(inbox), 300, 200, 2000, 1300)
    goal = "In the bua-inbox folder open in File Explorer, drag the three PDF reports into its Archive folder."

    def check():
        moved, left = names(inbox / "Archive"), names(inbox)
        return moved == reports and left == others, f"Archive: {moved}; left: {left}"

    return "bua-inbox", goal, check


def drag_between_windows(stage):
    photos = stage.folder("bua-photos", ["beach.jpg", "city.jpg", "list.txt", "todo.txt"])
    album = stage.folder("bua-album", [])
    target = stage.explorer(album)
    place(target, 900, 400, 1600, 1100)
    source = stage.explorer(photos)
    place(source, 500, 250, 1600, 1100)
    goal = ("Two File Explorer windows are open, bua-photos and bua-album. Put bua-photos on the left half of the "
            "screen and bua-album on the right half, then drag the two pictures from bua-photos into bua-album.")

    def check():
        split = placed(source, "left") and placed(target, "right")
        moved = names(album) == ["beach.jpg", "city.jpg"] and names(photos) == ["list.txt", "todo.txt"]
        return split and moved, f"side by side: {split}; album: {names(album)}; photos: {names(photos)}"

    return "bua-photos", goal, check


def split_screen(stage):
    right = stage.page("bua-right", "#dbeafe")
    left = stage.page("bua-left", "#fef3c7")
    place(right, 900, 300, 1400, 1000)
    place(left, 700, 200, 1400, 1000)
    goal = "Split the screen: the window titled bua-left on the left half and the window titled bua-right on the right half."

    def check():
        ok = placed(left, "left") and placed(right, "right")
        return ok, f"bua-left at {rect_of(left)}, bua-right at {rect_of(right)}"

    return "bua-left", goal, check


TASKS = {"drag-files": drag_files, "drag-between-windows": drag_between_windows, "split-screen": split_screen}


def run(name, out):
    """One task: `(name, pass or FAIL, seconds, what happened)`."""
    ctypes.windll.shcore.SetProcessDpiAwareness(2)  # real pixels, for placing and measuring
    saved = dict(os.environ)
    os.environ.setdefault("TASK_EFFORT", "app")
    stage = Stage()
    try:
        word, goal, check = TASKS[name](stage)
        result = agent_task.run(out, "-", word, goal)
        time.sleep(1.0)
        ok, detail = check()
        trace = Path(out) / "trace.md"
        text = trace.read_text(encoding="utf-8", errors="replace") if trace.exists() else ""
        if "drag" in name:
            detail += "; with drag_drop" if "Tool: `drag_drop`" in text else "; without drag_drop"
        return name, "pass" if ok else "FAIL", f"{result['seconds']} s", detail
    except RuntimeError as error:
        return name, "FAIL", "", str(error)
    finally:
        stage.close()
        os.environ.clear()
        os.environ.update(saved)
