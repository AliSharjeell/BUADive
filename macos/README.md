# BUA Dive for macOS (early port)

A Mac app (notch overlay and companion window) and a command-line tool. Tasks are planned by your Claude Code CLI, or OpenCode (Settings).

```bash
cd macos
./build-app.sh
open "dist/BUA Dive.app"
```

Give **BUA Dive** Accessibility permission, then quit and reopen it. Option+Shift+Space opens the notch, Esc stops a run.

- While a task runs you can change it: type in the box, the notch, or say it.
- Voice: the Voice button or Option+Shift+V. Recognition is on-device only, so it needs Dictation installed.
- It can drag and draw, and takes a picture of the front window when it needs to see it (Screen Recording permission). That picture is sent to the model.
- It can mark up the screen (boxes, circles, arrows, lines, labels) when asked to show you something. Marks are click-through and fade on their own; Esc or the menu clears them.
- The model tool runs with its own tools off; it only proposes actions, which this program carries out.
- Each step sends the names and text of the front window's controls to Claude.
- You are asked before actions that look like sending, deleting, buying or installing, and before input to terminals, Claude or System Settings. The check is by label and app name, so it can miss things.
- Run history is kept in `~/Library/Application Support/BUA Dive/runs.json`.

From a terminal: `./target/release/buadive-mac run "open Notes and write a line"`.

## Command-line tool

```bash
cd macos
cargo build --release
./target/release/buadive-mac doctor
```

| Command | Needs |
| --- | --- |
| `apps` | nothing |
| `dump [--app NAME] [--json] [--max N]` | Accessibility |
| `screenshot FILE.png` | Screen Recording |
| `click X Y [--right \| --double]`, `scroll X Y AMOUNT` | Accessibility |
| `type TEXT`, `key cmd+l` | Accessibility |

Grant permissions to the terminal that runs the tool (System Settings > Privacy & Security), then restart it.

Coordinates are screen points on the main display, the same in `dump`, `screenshot` and `click`.

Limits: `key` assumes a US keyboard layout, `type` refuses password fields it can detect, and line breaks are typed as Shift+Return.
