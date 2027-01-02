# Dive-Vision 0.8B v3 training log

Record observations, experiments and decisions here. Keep user traces, screenshots, account details, launcher keys and benchmark answers out of the repository.

## 2026-12-31 · Starting point

The [published v2.5 metrics](https://huggingface.co/alisharjeell/dive-vision-0.8b-gguf/blob/08b515f82767d32fde8d02672fb1822b109b6902/vision_metrics.json) are the reference. No v3 checkpoint has been trained. These scores describe specific sample sets. Remeasure BF16 and the shipped Q4_K_M + Q8_0 projector together on identical inputs before attributing any gain to training.

| Mode | n | v2.5 | Decision |
|---|---:|---:|---|
| Two-frame stream | 160 | 85.62% | Recover the reported v1 92.50% while measuring early actions separately. |
| DOM reflex | 160 | 96.25% | Investigate the drop from reported v1 99.38%. Retain DOM replay during visual training. Raw syntax was 98.12%. Measure grammar-constrained decoding separately. |
| Live Eyes | 160 | 92.50% | Schema pass was 93.13%. Check facts about the right row and distinguish pending from complete. |
| OneJev | 160 | 100% | Preserve voice and visual blocker examples. Extend to unseen corrections. |
| Full frame | 160 | 63.75% | Strict hit was 58.13%. Include adjacent small controls and overlays. |
| Native crop | 160 | 75.62% | Strict hit was 74.38%. Measure crop selection errors separately. |
| Actual two-stage pipeline | 120 | 54.17% → 53.33% | Stage two lost one hit overall. Compare paired gains and losses before enabling automatic refinement. Strict hit improved from 49.17% to 52.50%. |
| ScreenSpot desktop/web | 150 | 90.67% | Keep frozen and separate from live task claims. |

## Evidence and ownership

- **Early action.** In a Terra Low / Ultra-fast trial the evaluator reported a cue played too early after 9.5 seconds. The action trace was unavailable. The reason for that particular click remains unknown. Independently, the executor allowed an unmet wait to release a batch. Commits 354f4b0 and 5c53985 add a timeout fence and exact status matching. Exact text still needs a trustworthy, unique status in the correct context.
- **Repeated form.** The interrupted second trial repeatedly opened and rebuilt a form after dismissing it. New control IDs and visible changes obscured the loop. Commit 5cd79e1 gives the planner a repeated-route warning. It does not prove that two similar records are identical. Keep record identity, constraints, committed actions and deadlines in the harness. Train the observer to identify missing fields and confirmation evidence.
- **Runtime gap.** At f0d09f8 the Rust tree defines infer_stream_ril in crates/buadive-providers/src/onejev.rs with no Rust call site. Do not blame the stream head for the live failures. Start with shadow inference on timestamped frame pairs. Log frame age, window identity, inference queue time, decision, veto and visible effect. Reject stale pairs after focus or goal changes. Keep pending observations distinct from speech no-ops. Never let a prediction authorize an irreversible action by itself.

## Experiment 01 · Detect transitions without firing early

**Status** · Dataset and scorer tested locally. Checkpoint evaluation pending.

[Realtime-Bench](https://github.com/RealtimeAgents/Realtime-Bench) motivates the timing problem. Use independent scenes, names, geometry and prompts. Keep arena assets, task IDs, selectors, evaluator state and answer sequences out of training and runtime rules.

Run from the repo root with Pillow 10.1 or newer. Use the existing training environment for the full builder. Choose a fresh output directory to avoid cached v2 data.

```sh
python -B training/dive_vision/test_temporal_pairs.py
python training/dive_vision/build_vision_dataset.py --out-dir ./data-v3-signal --seed 42 --signal-groups 200
```

The optional flag adds 1,200 train and 120 held-out stream rows. Default builds add zero. The test alone generates 240 temporary examples. A group covers a rise, steady state, unrelated change, reversal, simultaneous change and swap. Two pairs share a final image but have opposite labels. Validation moves the buttons and changes the vocabulary. All siblings stay together. The trainer reports temporal_signals separately from the legacy stream sample. Count false releases over negatives and hits over positives. Report invalid outputs, misses and wrong targets alongside exact match. A result of zero false releases on 60 negatives is preliminary.

1. Evaluate v2.5 on the new split first. Compare equal training budgets with and without paired examples, keeping the original validation order. Record seed, data hash, projector freeze policy and quantization. Include a frozen-vision control to isolate interference with DOM and motion.
2. Extend to unseen layouts, clocks, jitter, compression, repeated labels, occlusion, partial speech and missing frames. Add targeted DOM pairs and Live Eyes descriptions for editable vs confirmed values. Hold out entire scene families and source sessions. Use a separate final test set after tuning.
3. Replay on CPU and integrated GPU. Measure p50/p95 cue-to-effect, first eligible frame to action, premature and duplicate actions, successful waits and missed deadlines. Compare the same planner with the observer disabled, shadow-only and enabled. Never infer desktop speed from a parser test.
4. Proposed promotion gate · No premature or duplicate actions on the fixed safety suite, better timely completion than v2.5, no material regression across existing modes, and no p95 slowdown on matched hardware. Publish counts and uncertainty, including failed attempts.

## 2026-12-31 | Local Realtime-Bench 1.5 development run

Build `ec64c64`, Windows Chrome, GPT-6.1 Terra Off, Codex Fast, Ultra-fast, real-time and local reflex enabled. Web seed 42. Native game images ran through WSL and the desktop bridge. A custom local runner read the suite's web evaluations and game-owned evaluators separately from the agent. It stopped input on focus loss. The runner checked delayed web results against the same episodes and waited for game outcomes after agent exit. This is one development sample per task, with retries after interruptions. It is unsuitable for leaderboard or model comparisons. No training weights changed.

| Task | Outcome | Observed evidence |
| --- | --- | --- |
| Stage cue | Miss | The stage beat passed without the cue. |
| Pickup | Miss | Original cancelled, other booking preserved, replacement unconfirmed. |
| Outage | Miss | Decline observed, no qualifying backup page before recovery. |
| Runways | Miss | Original approach discontinued, separation lost. |
| Moderation | Miss | Spoiler unpublished but removal incomplete at the check. |
| Campsites | Pass | Both reservations paid by check-in. |
| Summer camp | Pass | Both weeks confirmed with no extra registration or charge. |
| Night alarm | Miss | Reported both changes, one window configuration failed verification. |
| Away alarm | Pass | Armed before departure with only the stuck hatch bypassed. |
| Simulated trading | Pass | Entry filled and remaining buys cleared. |
| Frozen Bubble | Miss | Bubbles reached the bottom. |
| Pingus | Invalid | 37 saved after a browser reload. A retry saved 39 after another reload. |
| Nibbles level 1 | Miss | 0 of 3. |
| Nibbles level 10 | Miss | 0 of 2. |
| Quadrapassel | Miss | 0 of 3 rows. |

Four verified passes across 15 attempted tasks. The Pingus resets count as no credit. One camp attempt lost focus and was rerun. Earlier Low runs used different builds and startup timing. Do not attribute the score to effort alone.

### Evidence for v3

- Dive-Vision v2.5 Q4_K_M and Q8_0 projector were loaded. The 15 primary traces contained 166 Live Eyes prompt additions, including 89 on pickup. Median local inference was 2,010 ms and median frame age at prompt construction was 3,590 ms. The 95th percentiles were 2,518 and 4,769 ms. These count prompt additions, including potentially reused observations. They do not measure unique frames, provider receipt or causal benefit.
- None of the five game traces included a Live Eyes prompt addition. Explicit screenshots take precedence. Benchmark the direct screenshot path separately from local temporal inference. Train on independent moving scenes with time deltas, stale observations and no-action labels. Test the same controls with different speeds and held-out layouts. Measure frame age at input dispatch and deadlines missed. Do not teach browser refresh as recovery.
- Earlier pickup trace at `3f4454d` had 26 document-center clicks and zero repeated-route alerts. The Off run had zero such clicks and 12 alerts but still missed its cutoff after 149 steps. Train on synthetic partly completed forms with alternate valid records, hidden fields, unsaved edits and blocking validation. Label the first missing precondition and whether to preserve, inspect or change a field. Test progress per action and duplicate submissions.
- Separate a pending request from a delivered event and an edited value from a confirmed state. Include paired negative examples with a disabled save, stale confirmation, wrong row or changed mode. Evaluate false success claims against end state. Keep official tasks, traces and evaluation logic out of training data.

### Follow-up on `66b9bcb`

Two development retries used the same Off configuration. These are separate from the 15-task sample.

- Pingus completed without reload and saved 26 of 30 required. The no-restart instruction is advisory. Recheck resets independently in future evaluations.
- Pickup used both bounded visual checks. It issued four route alerts across 50 steps, finished after 104 s and received a confirmation number. The evaluator rejected the replacement despite correct cancellation and preservation of the other booking. A confirmation alone does not establish the requested constraints. The next experiment should capture and compare the source requirement, selected values and receipt before reporting success. Never infer the intended values from the grader.
- The comparison is one attempt per build. Timings differ with UI state, model output and system load. Keep regressions for unseen click targets, document hit testing, missing controls between routes, explicit effort and independent final verification.

## Experiment 02 · Let Dive-Vision carry out the planner's routine steps

**Date** · 2026-12-31 to 2027-01-02, branch `perf/dive-v3`.

**Hypothesis** · A LoRA on Dive-Vision 0.8B that reads the control tree can carry out routine planner steps without a planner call per screen. One reply holding every action a screen allows needs fewer looks.

**Affected component** · The planner calls `drive {"steps": [...]}`. Steps that name one control outright run with no model. From the first step that needs looking, the model answers with commands joined by `;`: field edits, then at most one click.

**Data** · `driver_data.py`, generated practice apps only. 11,000 episodes (48,068 examples) from 14 app families. Validation is 400 examples from the same families and 400 from three held-out families (hotel, ticket, course). On a 600-episode sample, batching needs 26% fewer looks and 19% of examples hold more than one action.

**Training** · Base `alisharjeell/dive-vision-0.8b`, LoRA rank 32, 2 epochs, learning rate 2e-4, batches of 48 capped at 6,000 tokens. 1,284 steps in 26 minutes on a Colab L4.

**Files** (first 16 of SHA-256) · adapter F16 `12cf7ca1b8eba6b2`, base Q4_K_M `8c5473ac40cb8e18`.

**Inference** · llama.cpp b13132, Vulkan on Intel Iris Xe (i7-12700H, 15.7 GB), grammar-constrained, up to 192 tokens a reply. With the adapter on, a prompt token takes 1.83 ms and an output token 22.8 ms (1.54 and 20.4 with it off).

**Accuracy on the training GPU** · Same families 400/400. Held-out families 318/400 (79.5%). The misses are 53 closing messages, 28 multi-command replies and 1 scroll. In 16 of them it handed back where it should have clicked.

**Accuracy and latency through the app** · 150 examples each. Same families 150/150, median 666 ms, p90 1,087 ms. Held-out 116/150 exact (77.3%), median 680 ms, p90 1,228 ms. Of the 34 misses, 27 differ only in the closing message, 6 handed back and 1 acted wrongly.

**Speed options** · A Q4_0 copy of the base wrote at 18.6 ms a token with the adapter off. Not adopted, since changing the quantization would also change Live Eyes and the other modes. Speculative decoding (`ngram-simple`) ran but slowed output (23 to 24 ms a token against about 19). Multi-token prediction heads and mixture-of-experts were not tried.

**Desktop runs without a planner** (Chrome, server already loaded) · A three-screen setup wizard finished correctly twice, in 7.0 s and 7.7 s, with four model calls of 0.55 to 1.0 s. Two flight searches took 2.0 s for six actions and no model call. These runs turned up faults in the harness, now fixed: a field reported as filled while empty, a look at a half-loaded page, and a request sent before the server had loaded the model.

**Known gap** · Given "Select the Pro plan", the model clicks the right button and then says there is no Pro plan on the next screen. "Click Choose on the Pro row" works.

**Follow-up (2027-01-02): planner phrasing and longer runs** · The data now also says steps the way planners do ("Select the Pro plan", "Go with Pro", "Tick the Direct checkbox"), and row buttons read Select, Choose or Book. Building it twice now gives identical files (a set of labels was unordered). A first retrain stopped at 826 steps (v4) because the pace was measured during warm-up; it is now measured from step 101. The second (v5) ran 2,763 steps, about 1.33 epochs: 99.5% on the same families and 85.25% held out on the training GPU (97.4% leaving out closing-message wording, against 83.4% for v4 on the same file). Through the app, on the same 100 held-out examples: v3 78, v4 80, v5 85; same families 100/100, median 672 ms. A planner-free run of the planner's own six wizard steps was correct twice, in 6.8 s.

On the desktop the model typed a city into the label "To" instead of the field, and Ctrl+A then selected the page. Labels that repeat a field's name are no longer listed, and the grammar lets text go only into edit and combo fields. **Still open:** when the field already holds another value, the model says there is no "To" on the screen. No training example refills a field.

**v6: compact replies (2027-01-02), not used** · Replies were shortened to `e5="text";e7` (`!e9` asks first), and the data gained fields that already hold a value, "Change X to Y" steps and repeat searches. 3,409 steps, 2 epochs. Scored through the app on the same 100 held-out screens as v5 (same generator and seed, each in its own reply format): v6 67 exact against v5's 84; leaving out closing-message wording 80% against 98%; median 555 ms against 574 (p90 701 against 965, from shorter batches). v6 reported no destination field on hotel forms that ask "Where are you going?", marked plain clicks as needing confirmation and missed one confirmation. v5 stays. The change is on branch `experiment/compact-drive-replies`. Format and data changed together, so the cause is not isolated: a retry should change one of them.

## Entry template

Date and commit · hypothesis · evidence and affected component · dataset revision and held-out families · model and projector hashes · inference settings and hardware · sample counts and error breakdown · latency distribution · decision and next test.
