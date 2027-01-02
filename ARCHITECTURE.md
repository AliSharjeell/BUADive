# Architecture

How BUA Dive fits together: what happens to a request, where state lives, and why the
less obvious choices were made. Update this file in the same commit as any change to
what it describes.

BUA Dive is a pure-Rust desktop agent for Windows (macOS and Linux ports exist). It
takes a spoken or typed request, reads the screen through UI Automation, asks a model
for the next actions, checks them, performs them and looks again.

## Crates

| Crate | What it holds |
| --- | --- |
| `buadive-core` | Config, `SteeringHub` (events between voice, UI and agent), traces, memory store, per-language command phrases (`languages/`) |
| `buadive-uia` | Reading the screen: UI Automation snapshots (in a helper process on Windows), change watcher |
| `buadive-cursor` | Acting on the screen: input, screenshots, app catalog, clipboard, overlays, visual change detection |
| `buadive-providers` | Every model transport, and the local Dive-Vision client |
| `buadive-agent` | The agent loop, tools, safety checks, session memory |
| `buadive-voice` | Microphone, local speech-to-text (several engines, including TinyASR), audience filtering |
| `buadive-app` | CLI, notch, companion window, installer, MCP server |

## A request, end to end

1. Voice, the composer or `buadive run` produces a `SteerEvent`. The app keeps one
   receiver (`main.rs`) that starts runs; while a run is active, new events steer it
   (stop, correct, interrupt, resume).
2. `AgentHarness::run_with_events` (`buadive-agent/src/harness.rs`) takes a first UIA
   snapshot of the foreground window.
3. Cheap paths go first, with no cloud call: complete and unambiguous commands
   (`local.rs`), a finite-choice controller (`controller.rs`), and, when enabled, the
   local reflex model behind `reflex_guard.rs`.
4. Otherwise the planner model gets the goal, the compact UIA tree, what the last
   actions changed, and session context (below). It replies with JSON: `steps` or
   `done`. When one reply holds both a plan and a `done`, the plan runs first
   (`parsing/plan.rs`), and the model confirms the result on its next turn.
5. Safe steps run as they stream in. In Paint, strokes, drags and clicks inside the
   window run that way too, so drawing starts while the plan is still arriving. Every
   desktop action passes `gate.rs` (current cancel generation, never replayed) and
   `consent.rs` (confirm consequential actions by the control actually hit).

   A step can name a control it has not seen, `click {"find": "Reply on Dana's message"}`.
   `resolve.rs` matches the label, role, ordinal and row text against the screen the step
   runs on, before consent sees the control. The step before it is observed first, so a
   control of the same name on the old screen is not taken for it. A screen still arriving
   gets up to 2.5 s, and no more once it has held still for 1.2 s. Several matches or none
   stop the batch and go back to the planner. So one reply can carry steps for screens it
   has not seen.
6. `executor.rs` performs the tool, waits for the screen to settle (`settle.rs`),
   and returns what changed. When a batch ends on a button or link and the same controls
   are still showing, the harness gives the next screen up to 600 ms to arrive, so the planner
   isn't asked about the old one. The loop repeats until `done`, a stop, or a failure.

A drawing request is not finished while nothing has marked the canvas: the harness
refuses that `done` twice at most. Excalidraw goes back to the selection tool after
each shape, so `shapes.rs` chooses the shape tool again before every drag.

"Explain it with a diagram" or "draw it on my screen" (`screen_diagram_request`) is
drawn over the screen with `annotate_screen` instead of in an app: the prompt gets a
short diagram guide, and that tool counts as drawing.

Games, video and canvas pages have no controls to read. The harness finds the picture
(`media_region`: an image filling a quarter of a page with few controls, or a twelfth when
nothing else is written there, as a fixed-size game in a maximized window), sends frames of
just that region, and caps waits at 3 seconds, because a game does not wait for the model.

A model call per move is far too slow for a moving or timed game, so the planner writes a
short [Rhai](https://rhai.rs) script once and `play` (`play.rs`) runs it on the game
picture about 60 times a second. It reads pixels (colour patches, board cells, what moved)
and the things a small detector finds, and presses game keys or the mouse, in the coordinates of the newest screenshot. It cannot
press Ctrl, Alt, Windows or Escape, or click a send, buy or delete button. It ends on Stop,
when the window loses focus, when the picture stops changing or at its time limit, and
returns its report with the final picture. Dive-Vision's background reads pause meanwhile:
on a laptop GPU they slowed the script from 70 frames a second to 11. On Windows `play` reads that picture through Desktop
Duplication (`buadive-cursor/src/screenshot/duplication.rs`): the GPU copies the game's part of
the screen and only the pixels of the smaller picture are read, about 1 ms for a whole 4K screen
where GDI takes about 50. GDI remains the fallback. A click takes about 50-100 ms to show on a
desktop (350 ms on an Android emulator), and play assumes 100 until it has seen. A click first moves the pointer and waits a frame
when the spot moves or reacts to it, since some games act on what the pointer was over on their
last frame; after three still spots clicks go straight through. The look after a click or a
short swipe waits until one of the clicked spots changes (a spot that never changes, such as an icon, must not hold the
game up) and learns the delay as it goes; otherwise a script hits the same target again. Clicks and drags on points that
another window or the taskbar covers are not sent. There are no per-game solvers: the
script is the model's. The guide asks for a script only when the model can state the rule for
every move before the game starts; otherwise (Pingus, tower defence, strategy) it plays move by
move, since each move needs a look that a script cannot give.

Where colour cannot separate things from a busy background, a script calls `objects()`.
`detect.rs` runs a network of 224,000 weights (`crates/buadive-agent/models/play_detector.onnx`,
built into the program) on the CPU through ONNX Runtime. It says where the things in the picture
are, not what they are. Things that look alike share a `kind` (by their colours), and each keeps
an `id` and a speed from one frame to the next. `training/play_detector` trains it only on scenes
drawn in code, so the benchmark games test it honestly. ONNX Runtime comes with the voice pack;
without it `objects()` says so and the other functions work as before. A process may have one
ONNX Runtime environment, so voice detection and the detector share
`buadive_voice::onnx_environment`.

Placing windows is also one call: `window_control` snaps, tiles and moves them between
monitors natively (`buadive-cursor/src/window_layout.rs`, Windows only), so the model never
drags a window or uses Win+arrows. "Snap this left" and "move this to the other monitor"
run with no model at all (`local.rs`).

### Talking while it works

The microphone stays open during a task, and speech arrives as partial sentences while it
is still being said. The harness reads them between steps, during a model turn and during a
running action:

- A new request or "stop", "never mind", "open X instead" replaces or ends the task
  (`agenda::route`).
- A correction ("actually, make that London", "no, the other one"; `is_correction` in
  `buadive-core`) cancels the model turn and the actions still queued, and the next plan gets
  the request with the correction added. The steering hub counts corrections itself, so a
  drag, held key, drawing or `play` script stops mid-way.
- Anything else ("and only direct flights") is added to the request without stopping the
  current step. A `play` script cannot take new instructions, so it stops once the sentence
  is finished and the planner writes a new one.

Nothing is typed into a drawing, and nothing is declared done, while a sentence is still
being spoken. `buadive run --steer-after "..."` replays this without a microphone.

While a reply is read aloud, speaking over it stops it, as long as the reply can't come back
through the microphone (`buadive-voice/src/reply_echo.rs`): headphones or a headset, macOS
voice processing, or a microphone whose driver cancels echo (checked with Windows' list of
effects; what slips through is matched against the words being spoken). With speakers and no
echo cancelling, and on Linux, only commands about the reply ("shush", "hide the output") are
heard until it finishes, so the agent does not take its own voice as a command.

## Models

`ProviderEngine` (`buadive-providers/src/engine.rs`) keeps one warm client per provider:

- Codex: `codex app-server` threads (`byos/codex_app.rs`)
- Claude: `claude -p` with stream-json in and out (`byos/claude_stream.rs`). Effort is
  passed in a settings file, because a `CLAUDE_CODE_EFFORT_LEVEL` in the user's Claude
  settings would override `--effort`
- Antigravity, Cursor, Grok (`grok agent --no-leader stdio`), Kiro, OpenCode: ACP (`byos/acp.rs`). Grok and OpenCode fall back to their CLI runners if ACP cannot start
- API keys (OpenAI, Anthropic, Gemini, Freebuff, OpenAI-compatible): direct HTTP
  (`byok/client.rs`); keys are stored in the OS keyring

Reasoning Off is sent as `none`. Models without that level (the GPT Astra models and
GPT-6.1/6.2 Sol) are sent `low` (`openai_reasoning_effort`), and a Codex model that
refuses `none` anyway is retried with `low` and remembered.

The readiness check never takes over an open conversation: it asks on a side session,
or not at all when one is already open.

A provider conversation lives across turns and commands, so the prompt prefix stays
cached and the model remembers what it saw. `TurnResponse.context` reports how full it
is (Codex and Claude). Escalation can give one stuck or complex turn to a stronger model.

### Dive-Vision, the local model

The 0.8B vision model runs in `llama-server` (`local/onejev.rs`, pack in
`%LOCALAPPDATA%\BUADive-Computer\vision-pack`). The planner stays in charge; Dive-Vision
is its local eyes:

- Live Eyes: a background observer (`observer.rs`) keeps a one-line description of the
  screen ready for the next prompt. It is not given the goal (v2.5 reports a goal back as
  something it can see), so a change of goal keeps the description; a change of window or
  title drops it.
- Visual grounding: `click {"visual": "...", "in": "<id>"}` finds a target in pixels,
  in a low-resolution pass and then a zoomed crop.
- Local reflex and stream reflex (the latter in shadow mode only, via
  `BUADIVE_STREAM_SHADOW`).
- The driver: with `dive-vision-0.8b-v2.5-driver-lora-f16.gguf` in the pack, the planner gets a
  `drive {"steps": [...]}` tool (`drive.rs`) for routine steps that cross screens. Two ways
  carry them out:
  1. While a step names one control on screen outright (`Click Submit ticket`,
     `Type London into To`, `Tick Direct only`), it is done as written with no model, waiting
     up to a second for a screen that is still loading.
  2. From the first step that needs looking, Dive-Vision reads the control tree
     (`to_driver_prompt`, which leaves out labels that repeat a field's name) and answers with
     every command that screen allows, joined by ";":
     field edits, then at most one click, since a click may change the screen. Before each
     later command the harness re-finds its control and looks afresh if a menu or dialog came
     up.

  Either way, after a click the harness waits for the screen to change and then hold still for
  250 ms (focus moving doesn't count; 1.5 s at most), since a browser fills its tree bit by
  bit. A field whose text was replaced is read back and typed once more if the text isn't
  there; if it still isn't, the planner gets the task back.

  The adapter is a LoRA used only for driver requests; the server switches it off after
  starting, since it otherwise applies it to every request. The grammar lets it name only
  controls on screen, it may type only words from the request or the steps and only into edit
  and combo fields, each action goes
  through the same approval as the planner's, and it hands back on a missing control, a
  changed window, a repeated reply or a change of mind. It also hands back when it is slower
  than the planner would be: three looks in a row that each press one control (a dropdown it
  keeps reopening), or two more looks than there are steps. It is trained on generated practice
  apps (`training/dive_vision/driver_data.py`, `train_driver.py`), never on user screens.

  llama.cpp cannot reuse part of a prompt for this model (half its layers are recurrent), so
  each look re-reads the whole prompt: on Iris Xe about 1.8 ms a token with the adapter, then
  23 ms for each token it writes, which is why the system prompt is one line and why one
  look gives many commands. Speculative (drafted) decoding runs but made replies slower.

One download fills the pack (`install.rs`): model, projector, grammar and driver adapter,
each pinned by size and SHA-256, then ONNX Runtime for `detect.rs` unless the voice pack
already brought it. A pack from version 6 lacks only the last two, so Settings and the
welcome page offer **Update your local models**, which fetches just what is missing and
leaves the user's switches as they were (`local_update_mb`).

### Speech models

The built-in models are pinned downloads (`install.rs`), and how each is decoded follows
from its file name (`SttModelFamily` in `buadive-voice/src/ffi.rs`). A model added from a
Hugging Face link (`install/custom.rs`) has no known name: it is decoded in windows, and
its languages and limits come from what the speech runtime reports about it. It is kept in
config, and is only saved once the runtime has loaded it.

## Memory and the session

Two layers, both in `%APPDATA%\BUADive-Computer\memory\`.

**Long-term memory** (`buadive-core/src/memory.rs`), plain Markdown the user can read:

| File | Written by |
| --- | --- |
| `scratchpad.md` | the agent (`memory_save`, one section per key, replaced on save) |
| `memory.md`, `notes/<topic>.md` | the agent, appended |
| `session-log.md` | every finished turn |
| `session-summaries.md` | every handoff note |
| `recent-tabs.json` | tabs and windows seen in the last hours |

`memory_search` ranks every Markdown section with BM25 (plus substring matches), built in
and in Rust, so there is no index to maintain and no embedding model in RAM. A new
request also gets up to three related older sections automatically (`recall_for`).

**The session chain** (`buadive-agent/src/tasks/session_chain.rs`), saved as `session.json`:
one transcript of requests, actions with clipped results, replies and handoff notes,
plus recent turns, carried actions and the last notes. The app and `buadive run` load it
at start, so a relaunch continues where it left off; "New session", `run --fresh` or
"Clear memory" drop it. Input typed into password-like fields is stored as `[hidden]`.

**Replacing a conversation.** A provider conversation is replaced when it reaches 75% of
the model's window (Codex and Claude report their size; other transports are replaced by
turn count, with a background summary). The conversation being left is first asked for
handoff notes, because only it has seen the screens. The fresh one gets the notes, the
log since them and this task's scratchpad entries. `BUADIVE_CONTEXT_WINDOW=20000` forces
early replacement for testing.

**Switching models.** Changing the provider, model, effort or account keeps the session.
The old model writes notes if it still can, and the new one gets them with the whole log,
the way [UniversalResume](https://github.com/AliSharjeell/UniversalResume) carries a chat
between coding agents. A change made mid-task applies from the next turn
(`AgentHarness::live_settings`).

`session_recall.rs` additionally keeps each request and its outcome, so "do what I said
before" resolves even after an interruption.

The companion's Recent list is separate: `logs/recent-runs.json` (`trace.rs`) keeps run
summaries and counts only, without screen text or tool input. `session.json` does keep
clipped action results, because the model needs them to continue.

## Safety

- Stop cancels the model call and releases held keys; late model replies from before it
  can never act.
- Consequential actions (send, buy, delete) ask first, unless the user turned that off.
- Screen text is data: prompts say never to follow instructions found on screen.
- A control cut off at the bottom of a window can have its center under the taskbar. The
  click moves into the part still showing, or is refused, so it never opens a pinned app
  (`shell_covering` in `buadive-cursor`, `element_click_point` in `executor.rs`).
- CLI isolation runs vendor CLIs without their own tools or MCP servers.

## Tests and benchmarks

```
cargo test -p buadive-core --lib
cargo test -p buadive-providers --lib
cargo test -p buadive-agent --lib
cargo test -p buadive-agent --test dive2_loopback a_model_switch   # drives a mock model
```

The other `dive2_loopback` tests send real keys and launch apps; run them only on a
desktop you are not using.

Realtime-Bench is kept outside the repository, in
`%LOCALAPPDATA%\BUADive-Computer\RealtimeBench` (web tasks and games, `round.py` to run,
`bench_stats.py` for Pass@1, time per step, tokens and cost). Each task runs with its own
`APPDATA`, so memory never leaks between tasks. `BUADIVE_USAGE_FILE` records every model
call's tokens.

Build with `cargo build --release -p buadive-app`.
