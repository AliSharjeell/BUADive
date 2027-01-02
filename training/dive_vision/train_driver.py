#!/usr/bin/env python3
"""Train the Dive-Vision driver: a LoRA on Dive-Vision-0.8B that turns a plan and a screen into the next command.

The driver only reads text (the control tree), so the vision tower is left alone. Each
example is tokenized the way the app sends it to llama.cpp, so the adapter learns the
tokens it will meet at run time.

    python driver_data.py --out ./driver-data --episodes 12000
    python train_driver.py --data ./driver-data --out ./driver-out --gguf-commit 756aea708

Every other layer of the base model is a gated delta net that transformers runs in a Python
loop over each chunk, so a smaller --chunk and a --minutes budget keep the run short.
"""

from __future__ import annotations

import argparse
import functools
import itertools
import json
import math
import os
import random
import subprocess
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

os.environ.setdefault("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True")

import torch
import torch.nn.functional as F
from huggingface_hub import snapshot_download
from peft import LoraConfig, get_peft_model
from transformers import AutoModelForImageTextToText, AutoTokenizer

from join_adapter import join

BASE = "alisharjeell/dive-vision-0.8b"
AMP = torch.bfloat16  # float16 on GPUs without bfloat16 (T4); set in main
VERBS = ("click", "toggle", "select", "type", "key", "scroll", "confirm", "noop", "done", "escalate")
# Rare cases that matter most: handing back instead of guessing.
OVERSAMPLE = {"handoff": 2, "scroll": 3}


def runtime_prompt(system: str, user: str) -> str:
    """The same bytes `infer_dom_ril` sends (crates/buadive-providers/src/local/onejev.rs)."""
    return (f"<|im_start|>system\n{system}<|im_end|>\n<|im_start|>user\n{user}<|im_end|>\n"
            "<|im_start|>assistant\n<think>\n\n</think>\n«")


def load_rows(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def encode(tokenizer, rows: list[dict], max_len: int) -> list[dict]:
    """Prompt and answer are tokenized apart, as the server does: it never sees them joined."""
    out = []
    for row in rows:
        prompt = tokenizer(runtime_prompt(row["system"], row["user"]), add_special_tokens=False).input_ids
        answer = row["target"].removeprefix("«") + "<|im_end|>"
        completion = tokenizer(answer, add_special_tokens=False).input_ids
        if len(prompt) + len(completion) <= max_len:
            out.append({"prompt": prompt, "completion": completion, "kind": row["kind"], "row": row})
    if len(out) < len(rows):
        print(f"[driver] dropped {len(rows) - len(out)} examples longer than {max_len} tokens", flush=True)
    return out


def batches(examples: list[dict], size: int, seed: int, budget: int = 0) -> list[list[dict]]:
    """Similar lengths together so little of a batch is padding. With a budget, a batch also
    holds no more than that many padded tokens, which is what memory follows."""
    rng = random.Random(seed)
    order = sorted(examples, key=lambda e: len(e["prompt"]) + len(e["completion"]) + rng.random() * 32)
    grouped, group, widest = [], [], 0
    for e in order:
        length = len(e["prompt"]) + len(e["completion"])
        if group and (len(group) == size or budget and max(widest, length) * (len(group) + 1) > budget):
            grouped.append(group)
            group, widest = [], 0
        group.append(e)
        widest = max(widest, length)
    grouped.append(group)
    rng.shuffle(grouped)
    return grouped


def collate(batch: list[dict], pad: int):
    width = max(len(e["prompt"]) + len(e["completion"]) for e in batch)
    ids = torch.full((len(batch), width), pad, dtype=torch.long)
    mask = torch.zeros((len(batch), width), dtype=torch.long)
    labels = torch.full((len(batch), width), -100, dtype=torch.long)
    for i, e in enumerate(batch):
        seq = e["prompt"] + e["completion"]
        ids[i, : len(seq)] = torch.tensor(seq)
        mask[i, : len(seq)] = 1
        labels[i, len(e["prompt"]) : len(seq)] = torch.tensor(e["completion"])
    return ids.cuda(), mask.cuda(), labels.cuda()


def answer_logits(model, ids, mask, labels):
    """Logits only where an answer token is predicted: the whole vocabulary for every position won't fit."""
    inner = model.get_base_model()
    hidden = inner.model(input_ids=ids, attention_mask=mask, use_cache=False).last_hidden_state
    wanted = labels[:, 1:] != -100
    return inner.lm_head(hidden[:, :-1][wanted]), labels[:, 1:][wanted], wanted


def verb_of(text: str) -> str:
    word = text.split("!", 1)[0].strip("«»")
    return next((v for v in VERBS if v.startswith(word) or word.startswith(v)), "other") if word else "other"


@torch.no_grad()
def score(model, tokenizer, examples: list[dict], pad: int, batch_size: int = 16) -> dict:
    """Exact match under teacher forcing equals greedy exact match: if every choice matches, so does the output."""
    model.eval()
    exact, total, by_kind = 0, 0, defaultdict(lambda: [0, 0])
    confusion = Counter()
    wrong = []
    for start in range(0, len(examples), batch_size):
        batch = examples[start:start + batch_size]
        ids, mask, labels = collate(batch, pad)
        with torch.autocast("cuda", dtype=AMP):
            logits, _, _ = answer_logits(model, ids, mask, labels)
        chosen = logits.argmax(-1).tolist()
        at = 0
        for e in batch:
            n = len(e["completion"])
            pred = chosen[at:at + n]
            at += n
            ok = pred == e["completion"]
            exact += ok
            total += 1
            by_kind[e["kind"]][0] += ok
            by_kind[e["kind"]][1] += 1
            gold = verb_of(e["row"]["target"])
            first = next((i for i, (a, b) in enumerate(zip(pred, e["completion"])) if a != b), n)
            # What it chose up to where it first differs decides the verb it would have run.
            said = verb_of(tokenizer.decode(e["completion"][:first] + pred[first:first + 1]))
            if said != gold:
                confusion[f"{gold}->{said}"] += 1
            if not ok and len(wrong) < 12:
                wrong.append({"kind": e["kind"], "gold": e["row"]["target"],
                              "got": tokenizer.decode(e["completion"][:first] + pred[first:first + 4])})
    model.train()
    return {
        "exact": round(exact / max(1, total), 4),
        "n": total,
        "by_kind": {k: f"{c}/{t}" for k, (c, t) in sorted(by_kind.items())},
        "verb_confusion": dict(confusion.most_common(10)),
        "wrong_examples": wrong,
    }


@torch.no_grad()
def generate_sample(model, tokenizer, examples: list[dict], count: int) -> dict:
    """Free-running replies on a sample, to check the teacher-forced score and time one step."""
    model.eval()
    end = tokenizer.convert_tokens_to_ids("<|im_end|>")
    picked = random.Random(5).sample(examples, min(count, len(examples)))
    exact, seconds, shown = 0, [], []
    for e in picked:
        ids = torch.tensor([e["prompt"]]).cuda()
        started = time.time()
        with torch.autocast("cuda", dtype=AMP):
            out = model.generate(input_ids=ids, attention_mask=torch.ones_like(ids), max_new_tokens=48,
                                 do_sample=False, use_cache=True, eos_token_id=end, pad_token_id=end)
        seconds.append(time.time() - started)
        text = "«" + tokenizer.decode(out[0, ids.shape[1]:]).split("<|im_end|>")[0].split("»")[0] + "»"
        exact += text == e["row"]["target"]
        if len(shown) < 6:
            shown.append({"gold": e["row"]["target"], "got": text})
    model.train()
    seconds.sort()
    return {"exact": round(exact / len(picked), 4), "n": len(picked), "p50_s": round(seconds[len(seconds) // 2], 3),
            "examples": shown}


def use_fla_kernel() -> None:
    """flash-linear-attention's CUDA kernel for the delta rule, with its own backward pass."""
    from fla.ops.gated_delta_rule import chunk_gated_delta_rule
    from transformers.models.qwen3_5 import modeling_qwen3_5 as qwen

    def rule(query, key, value, g, beta, initial_state=None, output_final_state=False,
             use_qk_l2norm_in_kernel=False, cu_seqlens=None, **_):
        return chunk_gated_delta_rule(query, key, value, g=g, beta=beta, initial_state=initial_state,
                                      output_final_state=output_final_state,
                                      use_qk_l2norm_in_kernel=use_qk_l2norm_in_kernel, cu_seqlens=cu_seqlens)

    qwen.torch_chunk_gated_delta_rule = rule


def use_chunk_size(size: int) -> None:
    """The delta rule's Python loop runs once per token in a chunk and once per chunk."""
    from transformers.models.qwen3_5 import modeling_qwen3_5 as qwen

    qwen.torch_chunk_gated_delta_rule = functools.partial(qwen.torch_chunk_gated_delta_rule, chunk_size=size)


def to_gguf(out_dir: Path, base_dir: str, commit: str) -> None:
    repo = Path("/content/llama.cpp")
    if not repo.exists():
        subprocess.run(["git", "clone", "--filter=blob:none", "https://github.com/ggml-org/llama.cpp", str(repo)], check=True)
    subprocess.run(["git", "-C", str(repo), "checkout", "-q", commit], check=True)
    subprocess.run([sys.executable, str(repo / "convert_lora_to_gguf.py"), str(out_dir / "adapter"),
                    "--base", base_dir, "--outfile", str(out_dir / "split.gguf"), "--outtype", "f16"],
                   check=True)
    # The app's name for it (`DRIVER_ADAPTER_FILE` in crates/buadive-providers/src/local/driver.rs).
    print("[driver] joined", join(out_dir / "split.gguf", out_dir / "dive-vision-0.8b-driver-lora-f16.gguf"),
          "tensor pairs", flush=True)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--data", type=Path, required=True)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--base", default=BASE)
    ap.add_argument("--epochs", type=int, default=2)
    ap.add_argument("--batch", type=int, default=32)
    ap.add_argument("--batch-tokens", type=int, default=0, help="also cap a batch at this many padded tokens")
    ap.add_argument("--lr", type=float, default=2e-4)
    ap.add_argument("--rank", type=int, default=32)
    ap.add_argument("--max-len", type=int, default=1536)
    ap.add_argument("--chunk", type=int, default=16, help="delta rule chunk size; 0 keeps the model's 64")
    ap.add_argument("--fla", action="store_true", help="use flash-linear-attention's delta rule")
    ap.add_argument("--checkpoint", choices=("auto", "on", "off"), default="auto",
                    help="gradient checkpointing; auto turns it on under 20 GB")
    ap.add_argument("--minutes", type=float, default=0, help="trim training to fit this many minutes")
    ap.add_argument("--val-rows", type=int, default=400, help="examples scored from each held-out set")
    ap.add_argument("--limit", type=int, default=0, help="train on only this many examples, to try the script out")
    ap.add_argument("--gguf-commit", default="", help="llama.cpp commit to convert the adapter with")
    ap.add_argument("--seed", type=int, default=7)
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    torch.manual_seed(args.seed)
    if args.fla:
        use_fla_kernel()
    elif args.chunk:
        use_chunk_size(args.chunk)
    global AMP
    bf16 = torch.cuda.get_device_capability(0)[0] >= 8
    AMP = torch.bfloat16 if bf16 else torch.float16
    vram = torch.cuda.get_device_properties(0).total_memory / 2**30
    print(f"[driver] {torch.cuda.get_device_name(0)} {vram:.0f} GB, bf16={bf16}, batch={args.batch}", flush=True)

    base_dir = snapshot_download(args.base)
    tokenizer = AutoTokenizer.from_pretrained(base_dir)
    pad = tokenizer.pad_token_id if tokenizer.pad_token_id is not None else tokenizer.eos_token_id

    train_rows = load_rows(args.data / "train.jsonl")
    train_rows += [r for r in train_rows for _ in range(OVERSAMPLE.get(r["kind"], 1) - 1)]
    if args.limit:
        train_rows = random.Random(args.seed).sample(train_rows, min(args.limit, len(train_rows)))
    train = encode(tokenizer, train_rows, args.max_len)
    val_rows = 64 if args.limit else args.val_rows
    vals = {name: encode(tokenizer, load_rows(args.data / f"{name}.jsonl")[:val_rows], args.max_len)
            for name in ("val_seen", "val_unseen")}
    lengths = sorted(len(e["prompt"]) for e in train)
    print(f"[driver] train={len(train)} val_seen={len(vals['val_seen'])} val_unseen={len(vals['val_unseen'])} "
          f"prompt tokens p50={lengths[len(lengths) // 2]} max={lengths[-1]}", flush=True)

    model = AutoModelForImageTextToText.from_pretrained(base_dir, dtype=AMP, attn_implementation="sdpa")
    model.config.use_cache = False
    targets = [name for name, module in model.named_modules()
               if isinstance(module, torch.nn.Linear) and "visual" not in name and not name.endswith("lm_head")]
    print("[driver] adapting", len(targets), "layers:", dict(Counter(n.rsplit(".", 1)[-1] for n in targets)), flush=True)
    model = get_peft_model(model, LoraConfig(r=args.rank, lora_alpha=args.rank * 2, lora_dropout=0.02,
                                             target_modules=targets, bias="none"))
    model.print_trainable_parameters()
    model.cuda()
    if args.checkpoint == "on" or args.checkpoint == "auto" and vram < 20:  # activations won't fit a 16 GB card
        model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})

    with model.disable_adapter():
        before = {name: score(model, tokenizer, rows[:200], pad)["exact"] for name, rows in vals.items()}
    print("[driver] exact match before training:", before, flush=True)

    params = [p for p in model.parameters() if p.requires_grad]
    epochs = [batches(train, args.batch, args.seed + epoch, args.batch_tokens) for epoch in range(args.epochs)]
    order = [batch for epoch in epochs for batch in epoch]
    epoch_ends = set(itertools.accumulate(len(epoch) for epoch in epochs))
    steps = len(order)
    warmup = min(200, steps // 10)
    optimizer = torch.optim.AdamW(params, lr=args.lr, weight_decay=0.01, fused=True)
    schedule = torch.optim.lr_scheduler.LambdaLR(
        optimizer, lambda s: (s + 1) / max(1, warmup) if s < warmup
        else 0.5 * (1 + math.cos(math.pi * (s - warmup) / max(1, steps - warmup))))

    history, step, started = [], 0, time.time()
    scaler = torch.amp.GradScaler("cuda", enabled=not bf16)
    running, counted, mark, settled, skipped = 0.0, 0, started, started, 0
    model.train()
    for batch in order:
        ids, mask, labels = collate(batch, pad)
        try:
            with torch.autocast("cuda", dtype=AMP):
                logits, wanted_labels, _ = answer_logits(model, ids, mask, labels)
            loss = F.cross_entropy(logits.float(), wanted_labels)
            scaler.scale(loss).backward()
            fits = True
        except torch.cuda.OutOfMemoryError:  # one oversized batch must not end the run
            fits = False
        if fits:
            scaler.unscale_(optimizer)
            torch.nn.utils.clip_grad_norm_(params, 1.0)
            scaler.step(optimizer)
            scaler.update()
            running += loss.item()
            counted += 1
        else:
            skipped += 1
            logits = loss = None
            print(f"[driver] step {step + 1} skipped: out of memory at {tuple(ids.shape)}", flush=True)
            torch.cuda.empty_cache()
        schedule.step()
        optimizer.zero_grad(set_to_none=True)
        step += 1
        if step == 1:
            mark = time.time()
            print(f"[driver] first step took {mark - started:.0f}s, loss {running:.4f}", flush=True)
        if step == 101:
            settled = time.time()
        # Early steps run far below the settled pace (2.1 against 1.3 s on an L4), so the rate is
        # taken after them. The schedule reads `steps`, so it ends when training does.
        if step == 201 and args.minutes:
            rate = (time.time() - settled) / 100
            left = args.minutes * 60 - (time.time() - started)
            steps = min(steps, step + max(0, int(left / rate)))
            warmup = min(warmup, steps // 10)
            print(f"[driver] {rate:.2f}s/step: training {steps} of {len(order)} steps to fit {args.minutes:g} min", flush=True)
        if step % 25 == 0:
            rate = (time.time() - mark) / (step - 1)
            peak = torch.cuda.max_memory_allocated() / 2**30
            print(f"[driver] step {step}/{steps} loss {running / max(1, counted):.4f} {rate:.2f}s/step "
                  f"eta {(steps - step) * rate / 60:.1f} min, peak {peak:.1f} GB", flush=True)
            running, counted = 0.0, 0
        if step % 200 == 0:
            model.save_pretrained(args.out / "adapter")
        if step in epoch_ends or step >= steps:
            result = {name: score(model, tokenizer, rows, pad) for name, rows in vals.items()}
            history.append({"step": step, **result})
            print(f"[driver] step {step}:", {n: (r["exact"], r["verb_confusion"]) for n, r in result.items()}, flush=True)
            model.save_pretrained(args.out / "adapter")
        if step >= steps:
            break

    sample = {name: generate_sample(model, tokenizer, rows, 16) for name, rows in vals.items()}
    metrics = {"base": args.base, "rank": args.rank, "epochs": args.epochs, "batch": args.batch,
               "batch_tokens": args.batch_tokens, "skipped_steps": skipped, "lr": args.lr,
               "chunk": args.chunk, "fla": args.fla, "steps": step, "train_examples": len(train), "before_training": before,
               "results": history,
               "free_running": sample, "train_minutes": round((time.time() - started) / 60, 1),
               "gpu": torch.cuda.get_device_name(0)}
    (args.out / "metrics.json").write_text(json.dumps(metrics, indent=1, ensure_ascii=False), encoding="utf-8")
    print("[driver] free running:", {n: (r["exact"], r["p50_s"]) for n, r in sample.items()}, flush=True)
    if args.gguf_commit:
        to_gguf(args.out, base_dir, args.gguf_commit)
    print("[driver] done", flush=True)


if __name__ == "__main__":
    main()
