# VLA-JEPA: where this pipeline's data goes

Leif, 2026-12-14, after watching "Why Meta's VL-JEPA Destroys All LLMs" and
"This Tiny AI Beat a 72B Model (#jepa)": the target robot policy for Defabricate
footage is **VLA-JEPA** (`lerobot/VLA-JEPA-Pretrain`, the small ~3B one), and
the validation LLM for this pipeline is **Qwen** (same family as the model's
language backbone).

## What VLA-JEPA is

- `lerobot/VLA-JEPA-Pretrain` — Apache-2.0, ~3B params, BF16, trained with
  [LeRobot](https://github.com/huggingface/lerobot). Paper:
  [arxiv 2602.10098](https://arxiv.org/abs/2602.10098) "VLA-JEPA: Enhancing
  Vision-Language-Action Model with Latent World Model".
- Architecture: a **Qwen3-VL** language backbone + a self-supervised video
  world model (**V-JEPA2**) + a flow-matching DiT action head.
- Inputs: `observation.images.*` VISUAL `(3,224,224)`; Output: `action`
  `(7,)`. Trained/finetuned as LeRobot datasets; the Hub already carries
  `VLA-JEPA-LIBERO`, `VLA-JEPA-SimplerEnv` and many SO-101 fine-tunes.
- The "tiny beats 72B" framing is the JEPA idea: a small self-supervised video
  world model + action head can out-scale a much larger pure LLM on embodied
  control because it predicts in latent space instead of tokens.

## Why this matters for defabricate.footage

VLA-JEPA consumes **LeRobot-format** robot datasets. This pipeline's export is
a *lerobot-style* episode manifest (steps → frames + instruction + parts/tools/
actions). That is the right shape, with one honest gap:

| VLA-JEPA wants | this pipeline has today | gap |
|---|---|---|
| `observation.images.*` frames | keyframes per step | yes (frames are exported) |
| language instruction per step | narration transcript per step | yes |
| `action` trajectories `(7,)` | **none** — footage has no joint states | the stated limit; needs the twin / real arm, not video |
| LeRobot dataset layout (parquet + meta) | JSONL manifest | a `lerobot` export writer would close it |

So footage trains the **vision + language** side (what the technician is doing,
on which parts, in what order) — the task-segmentation and language-conditioning
that VLA-JEPA's Qwen3-VL backbone and V-JEPA2 world model reward. Motor control
still comes from `~/dev/robot-disassembly` (twin + real arm), exactly as the
export manifest states.

## The validation loop (added 2026-12-14)

`defabricate-footage validate` closes the loop with a real model instead of
trusting the keyword matcher:

1. gather transcript + steps + derived labels for a video;
2. send them to an OpenAI-compatible endpoint — **Qwen by default**
   (`$DEFAB_LLM_URL`, else Qwen on debian `:8084`; `$DEFAB_LLM_MODEL`);
3. the model judges label **precision** (is each label supported by the
   narration?), **recall** (what did the matcher miss?), and **trainability**
   (score + `would_train_on_this`);
4. the report lands in `store/validations/<video>.json` and the ce-wire
   `ValidateOp`.

Qwen3 is a *thinking* model: the request sets
`chat_template_kwargs:{enable_thinking:false}` and falls back to
`reasoning_content`, or the answer comes back empty. On the synthetic e2e clip
Qwen scored the auto-labels 50/100 and refused to train on them — it caught the
whisper mishearing ("sleeves" for "screws") and two unsupported action labels.
That is the validator doing its job: footage-only auto-labels are a first pass,
not a finished dataset.

## Run it

```sh
# Qwen on debian :8084 (or any OpenAI-compatible endpoint)
DEFAB_LLM_URL=http://10.77.37.223:8084/v1 \
  defabricate-footage validate [--video ID] [--model qwen3-4b]
```