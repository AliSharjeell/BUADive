# Linux

BUA Dive runs as a regular user in a graphical session. The Rust companion embeds Python helpers that use the system GTK and AT-SPI libraries. Use the same user and D-Bus session as the apps you want to control. Running with sudo can put the agent on the wrong bus.

## Install

Build with Git, rustup, a C/C++ toolchain, pkg-config, ALSA development headers and the desktop libraries below. Cargo reads the Rust version in `rust-toolchain.toml`. Check that `python3 -I` finds the system PyGObject modules. An activated virtual environment can hide them.

Debian and Ubuntu

```sh
sudo apt install git build-essential pkg-config libasound2-dev libxkbcommon-dev libx11-dev \
  python3-gi python3-gi-cairo python3-dbus gir1.2-gtk-3.0 gir1.2-atspi-2.0 \
  at-spi2-core libxtst6 libgtk-3-bin xdg-utils wmctrl x11-utils
```

Fedora

```sh
sudo dnf install git gcc gcc-c++ pkgconf-pkg-config alsa-lib-devel libxkbcommon-devel \
  libX11-devel libXtst gtk3 at-spi2-core python3-gobject python3-cairo python3-dbus \
  xdg-utils wmctrl xprop
```

Arch and CachyOS

```sh
sudo pacman -S --needed git base-devel alsa-lib libxkbcommon libx11 libxtst gtk3 \
  at-spi2-core python-gobject python-cairo python-dbus xdg-utils wmctrl xorg-xprop
```

Other distributions can supply equivalent packages. For Wayland, add the components in the table below. Then run from the repository root.

```sh
python3 -I -c 'import gi,cairo,dbus; gi.require_version("Gtk","3.0"); from gi.repository import Gtk,Atspi'
cargo build --locked --release -p buadive-app
./scripts/install-linux.sh
~/.local/bin/buadive gui
```

The installer adds a per-user desktop entry and icon. A packaged binary can also be passed as the script's first argument. Only the executable installed at `~/.local/bin/buadive` participates in in-place updates. The Linux workflow produces build artifacts. Maintainers must attach the matching binary and any required signature to a GitHub release for the updater to find them. On older glibc systems build locally.

## Read replies aloud

Turn on **Settings → Voice → Read replies aloud** for short spoken results. Speech is off by default. Stop interrupts playback. The full reply stays on screen.

For spoken acknowledgments and mid-task questions, select Codex and separately enable **Answer during tasks with Codex** before starting the task. This option is off by default. Turning off either setting stops new answer requests. BUA Dive uses an additional temporary Codex connection with the same account, model and effort. These requests consume model tokens. The connection receives a limited excerpt of recent activity and the current goal. For questions it can also receive the most recent task screenshot, which may lag behind the screen. If a task screenshot is in progress when the question arrives, the answer worker waits up to 1.8 seconds for that capture. If it fails or times out, the question goes ahead without an image. Asking a question does not start continuous screen capture. The answer worker returns text only. The desktop controller keeps working.

For example, while making a poster, type “What color is the headline?” or say “Hey Dive, what color is the headline?” Address Dive explicitly so the microphone filter can distinguish the question from nearby conversation. BUA Dive records the question and answer in the current chat and includes the exchange in the session history. Recent activity keeps up to 40 dialogue messages per run. “Can you open Writer?” goes to the desktop controller as a new instruction. This prototype uses English phrasing to distinguish the two, so mixed questions and commands can be misclassified.

**Optional parallel analysis**

With **Answer during tasks with Codex** enabled, turn on **Allow parallel analysis** before starting a task. The reply model can answer directly or send a complex question to one of two read-only Codex workers at medium or high reasoning effort. Each worker uses extra tokens on the same account and model. It receives the question, goal, recent activity and previous exchange as text. Only the original reply connection can receive a screenshot.

For example, ask “Which of these quotes is cheaper for 48 guests, including delivery, with an itemized breakdown?” While the calculation runs, ask “What is the project name?” The chat shows the analysis number and the written result. A question such as “What would analysis 1 look like with 56 guests instead?” can revise a pending calculation. Stop still stops the whole task. The existing question filter applies, so use a single question without an attached desktop instruction. When the desktop task ends, the app stops accepting follow-ups for it and waits for outstanding answers. Background analyses have no fixed time limit in Dive. If a provider stalls, use Stop to end the session and cancel outstanding work.

This development build runs Kokoro locally on a background thread. The eSpeak NG shared library (`libespeak-ng.so.1` with English data) converts text to phonemes. Kokoro generates the audio. No separate speech service is needed.

The installer does not yet include the voice pack. Put these trusted files in `$XDG_DATA_HOME/BUADive-Computer/models/kokoro/` (by default `~/.local/share/BUADive-Computer/models/kokoro/`).

- `kokoro-v1.0.int8.onnx` with inputs `tokens`, `style`, `speed` and output `audio`
- `config.json` with the corresponding character-to-ID `vocab`
- `am_michael.f32` with the 510 × 256 little-endian float32 voice table, row-major without a header
- `libonnxruntime.so` compatible with the voice runtime

For typed follow-ups during a CLI run, use `buadive run --live-input "Your first request"`. Enter each new instruction on a separate line. Enter `/stop` to cancel. The CLI uses the same feedback settings as the companion. This tests typed instructions and spoken replies independently of microphone recognition.

## Desktop integration

| Session | Capture and input | Navigation |
| --- | --- | --- |
| Hyprland | Install grim and gtk-layer-shell. Uses Wayland virtual pointer and keyboard protocols. | hyprctl provides window geometry, focus, tiling, move, resize, workspace and monitor dispatch. Minimize parks the window on `special:buadive`. Restore brings it to the active workspace. |
| Niri | grim, gtk-layer-shell and virtual input protocols | niri msg provides window focus, close, column/window move, swap, resize, floating, workspace and monitor dispatch |
| Sway | grim, gtk-layer-shell and virtual input protocols | swaymsg for workspace, tile, floating and resize actions |
| Plasma Wayland | KDE portal, PipeWire, GStreamer and gtk-layer-shell | KWin global actions for available workspace and window operations. Alt+F1 opens the launcher where configured. |
| GNOME Wayland | GNOME portal, PipeWire, GStreamer and XWayland for overlays | Shell shortcuts including Super+A, workspace bindings and directional snapping. A tray host needs an extension on some desktops. |
| X11 including Xfce, Cinnamon, MATE, Plasma and i3 | GDK, XTest and a compositing window manager for transparency | wmctrl and xprop for EWMH window managers, i3-msg on i3 |
| Other Wayland compositors | Remote Desktop and ScreenCast portals by default. Set `BUADIVE_WLR=1` for compositors exposing both virtual input protocols and grim capture. | Depends on the window manager and bindings. |

Portal sessions need the desktop's xdg-desktop-portal backend, Python D-Bus, the GStreamer and GstApp introspection bindings, videoconvert and the pipewiresrc plugin. On Debian/Ubuntu these include `gir1.2-gstreamer-1.0 gir1.2-gst-plugins-base-1.0 gstreamer1.0-plugins-base gstreamer1.0-pipewire`. Share the primary monitor and grant keyboard and pointer access when prompted. One shared monitor is supported per session. Declining sharing disables those operations. Some Wayland desktops do not expose global pointer position or absolute window geometry. This limits pointer restoration, Dive Lens, region capture and coordinate targeting. Window focus, stacking and precise pixel resizing depend on compositor support. Use accessible controls when available.

The agent reads AT-SPI controls from applications that publish them. Enable desktop accessibility if `buadive uia-dump` returns an empty tree. Chromium-based applications may need their accessibility option enabled. Native clipboard support uses Wayland data control where available and otherwise needs the XWayland clipboard bridge. Text fallback uses the clipboard and Ctrl+V.

## Independent cursor

Enable **Pointer-independent mode** in Controls to keep the agent cursor separate
from the desktop pointer. It uses AT-SPI actions for accessible controls and
resolves coordinate clicks against live control bounds. Unscoped page scrolling
uses Page Up and Page Down. The app can still change keyboard focus.

For a visual target with no accessible action, a single coordinate click can use
a direct touchscreen contact on native Wayland windows in Hyprland. The worker
uses libevdev, systemd-logind and existing write access to `/dev/uinput`. It never
requests elevated access or changes device permissions. It checks the active
unlocked seat, foreground window, position, display and overlapping surfaces.
A touch can focus an app, and a webpage can handle touch differently from a mouse.
The compositor may hide its mouse cursor during touch.

This fallback is unavailable on XWayland, rotated displays and desktops without
the required device access. Independent mode blocks unsupported gestures such
as arbitrary drags, drawing, right clicks and hover. Keyboard input, inspections,
screenshots and waits leave the agent cursor hidden.

When playing a computer opponent on a canvas, BUA can locate a visible 8×8
board in the window image and calculate square centers. Keyboard games can
show progress without exposing accessible controls. A lightweight comparison
of existing frames checks for visible changes following input. A passive screen
capture alone cannot sustain a task.

## Game controls

For “play Cookie Clicker” on native Hyprland, BUA can repeat a verified
independent tap on the big cookie. It starts with one tap and adjusts the
burst size to the observed score. It checks the window and visual target
before each contact and stops when the score stalls or focus changes.
This requires the official browser game with its English numeric score
title and recognizable artwork. A single or counted click request stays
with the ordinary planner. Use Stop to interrupt play.

For explicit falling-block play requests, the Linux controller looks for
a visible 10×20 grid and a moving piece. It checks for movement after
each short group of keys. Menus and unfamiliar boards use the planner.
When streaming is available, a complete validated directional key can
run before the final response. Reasoning text never supplies commands.

## Dynamic Notch placement

The notch is centered by default. For a laptop with a centered camera cutout,
set `BUADIVE_NOTCH_POSITION=left:80` or `right:80` before starting BUA Dive.
The number is the distance in logical pixels from the screen center to the
nearest edge of the notch. Use half the cutout width plus the gap you want.
The notch expands away from the cutout. If space runs out, it stops at the
screen edge and the clearance shrinks. Unset or invalid values keep it centered.

On Wayland with gtk-layer-shell, the notch normally sits below a reserved top
bar. Set `BUADIVE_NOTCH_OVER_BAR=1` to use the full output instead. This can
cover bar controls but does not change the space reserved for other windows.
X11 already positions from the screen edge. Both options apply only to the top
notch; the bottom notch stays centered.

## Navigation and stop controls

Try “switch to workspace 3”, “move this window to workspace 2”, “move tile left”, or “open app launcher”. These shortcuts wait for a complete utterance. Layout actions operate on the focused window. On standalone compositors the launcher search starts with fuzzel, wofi and rofi. A nonstandard launcher can be opened through a configured desktop shortcut.

The companion requests the configured shortcuts through Rune. When the compositor reserves shortcuts, bind the following commands in desktop settings or your compositor config. They communicate with the running app through its private runtime socket.

```sh
~/.local/bin/buadive control toggle-mic
~/.local/bin/buadive control lens
~/.local/bin/buadive control stop
```

On Wayland, bind a stop shortcut before running tasks. Global Esc detection is available on X11. The notch and companion also provide Stop. Keep the companion accessible on desktops without a tray host. Relaunching the same profile asks the existing window to open.

## Data and verification

Saving provider API keys requires an unlocked Secret Service provider such as GNOME Keyring on the session D-Bus. CLI logins do not require a keyring through BUA Dive. Settings live in `$XDG_CONFIG_HOME/BUADive-Computer` (default `~/.config/BUADive-Computer`). Voice models, native libraries and staged updates use `$XDG_DATA_HOME/BUADive-Computer` (default `~/.local/share/BUADive-Computer`). The built-in voice downloads target glibc x86-64 and AArch64. Other CPUs and musl distributions need compatible native speech libraries. Microphone capture uses CPAL and ALSA.

Run the suite in an isolated display. It uses disposable GTK controls and changes that display's clipboard and pointer.

```sh
cargo build --locked -p buadive-app
dbus-run-session -- xvfb-run -a bash scripts/test-linux.sh
```

The script needs Xvfb, xauth, dbus-run-session and the AT-SPI registry daemon. It runs workspace tests, replay gates, the live sandbox, keyboard and capture checks, and simulated desktop dispatch tests. It does not exercise actual GNOME or Plasma portal consent dialogs. Test those locally before relying on them.
