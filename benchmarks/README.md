# Benchmarks

Every test we run on BUA Dive, in one runner. Use it after changing the harness or training a
model, and compare with the results below. **For evaluation only: never train on these screens.**

```powershell
cargo build --release -p buadive-app
python benchmarks/run.py                      # web games pages reflex
python benchmarks/run.py web reflex engine    # or pick suites
```

Each run writes `%LOCALAPPDATA%\BUADive-Computer\bench-results\<time>\summary.md`. Keep your
hands off the mouse and keyboard while it runs.

| Suite | What | Passes when |
| --- | --- | --- |
| `web` | The 10 Realtime-Bench web tasks | Its grader resolves the task |
| `games` | The 5 Realtime-Bench games (Frozen Bubble, Nibbles 1 and 10, Pingus, Quadrapassel) | Its grader resolves the task |
| `pages` | `pages/wizard.html` and `pages/flights.html`: a setup wizard and a flight search form | The page title shows the asked values |
| `reflex` | Our own games in `reflex/`: click grid, aim, moles, fruit, breakout, birds, runner. The model writes the script | Score in the title, no fixed bar |
| `engine` | The same games with hand-written scripts (`reflex/ceiling.py`): the engine's limit | Score in the title |
| `sites` | Human Benchmark aim, aimtrainer.io challenge, Fruit Ninja, Google Snake, Dino, Subway Surfers (`BENCH_SITES` picks some) | Check each run's `end.png` |
| `driver` | The trained drive adapter on its held-out examples | Exact replies and latency |
| `desktop` | Drag three files into a folder, drag between two windows side by side, split screen | Where the files and windows end up |
| `android` | Dark theme, screen timeout and the aim game on an Android emulator (booted if none runs, about 3 GB) | The phone's own state, read with `adb` |

## Setup

- **Realtime-Bench** is third-party and not in this repo. It is expected in
  `%LOCALAPPDATA%\BUADive-Computer\RealtimeBench` (set `BUADIVE_RTBENCH` otherwise), with the
  games' images and an Apptainer under WSL Ubuntu.
- **Model:** `TASK_PROVIDER` / `TASK_MODEL` (default `codex` / `gpt-6.1-terra`).
  `TASK_CODEX_HOME` selects another Codex account for the agent.
- **Effort:** `pages`, `reflex` and `sites` use the app's own policy (`TASK_EFFORT=app`). `web`
  runs with effort `off` and `games` with `adaptive`, as the results below did; `BENCH_EFFORT`
  overrides both.
- **Drive adapter:** set `BUADIVE_DRIVER_LORA` to its `.gguf` to add the `drive` variants to
  `pages`. `driver` also needs `BUADIVE_DRIVER_VALS`, the folder with `val_seen.jsonl` and
  `val_unseen.jsonl`.

## Results, 2027-01-02 (gpt-6.1-terra, i7-12700H laptop, 4K screen)

| Suite | Result |
| --- | --- |
| `web` | 9/10; the miss (tickmoor) passed on rerun. Median 1.70 s, mean 3.85 s per action, $1.31 |
| `games` | 1/5: Nibbles level 1, passed in all three runs. Frozen Bubble, Nibbles 10, Pingus and Quadrapassel fail |
| `reflex` | Click grid 516/min, aim 89 to 100 ms, moles 44/44, fruit 22 sliced and 3 dropped, breakout 10 bricks and none missed, birds 2 of 10 |
| `driver` | Adapter v5: 84/100 held-out replies exact (98% leaving out closing-message wording), median 574 ms |
| `engine` | Click grid 516/min, aim 68 to 114 ms, birds 10 of 10 in 1.6 s |
| `sites` | Human Benchmark 129 ms a target (30/30), aimtrainer 305 hits, Fruit Ninja 11 points and no bomb, Snake 6 apples |
