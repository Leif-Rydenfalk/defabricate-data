# Pipeline design

## Why this shape

Hours of headband footage from many technicians, processed by agents on
machines that reboot, with storage that fills up. The pipeline is therefore:

- **a state machine, not a script.** Every video is a row; every stage is a
  job row (`pending → running → done|failed|skipped`, max 3 attempts). The
  runner claims one job at a time. A crash loses no work: the half-finished job
  is reaped back to `pending` (immediately if it has no claim stamp, or after
  `DEFAB_JOB_STALE_S`, default 5400s — longer than any stage timeout) and the
  next `run` re-executes it. Claims are conditional, so two runners never share
  a job, and `finish` only closes a job still `running`.
- **content-addressed.** Inputs and outputs are keyed by SHA-256. Ingesting the
  same file twice is a no-op; two clips sharing a frame share its bytes.
- **type-safe Rust + ffmpeg + whisper.cpp.** One `cargo build --release`,
  nothing to rot. The only heavy dependency (the whisper model) is resolved at
  runtime from `$DEFAB_WHISPER_MODEL` or `~/.cache/whisper`.
- **pluggable labeling.** Narration keywords (English + Swahili) label for
  free; a detector endpoint (`$DEFAB_DETECTOR_URL`) adds boxes when one exists;
  humans correct everything through the review page. Nothing auto is ever
  marked reviewed.

## Stage graph

```
source video
  └─ probe        ffprobe: duration, resolution, fps, audio presence
      └─ transcode   proxy (720p/15fps) + audio (16k mono wav)   [artifacts]
          ├─ transcribe  whisper.cpp → segments + timestamps      [artifact]
          │   └─ segment    shot changes (ffmpeg scene>0.30) merged with
          │                 narration pauses (>2.5 s), merged <2 s apart
          │       └─ frames   middle frame per step (+ends if >4 s)  [artifacts]
          ├─ quality    gates: ≥15 s, ≥480p, audio present & >−40 dB,
          │             no >20 s freeze, no >10 s black → pass|skipped
          └─ label      narration→action/part/tool (closed vocab, conf<1)
                        + optional detector boxes; human review overwrites
```

`segment` deliberately mixes two signals: phone headband footage is one long
take, so shot detection alone finds almost nothing; narration pauses alone miss
silent work. Their union, merged, matches how a person actually experiences
"the next step".

## Label schema (ledger `labels` table = `schemas/label.schema.json`)

| field | meaning |
|---|---|
| `video_id` | sha256 of source bytes |
| `segment_index`, `t_start`, `t_end` | which step, in proxy seconds |
| `kind` | `action` \| `part` \| `tool` |
| `class` | must be in `src/vocab.rs` closed list |
| `confidence` | <1 for auto, 1.0 for human |
| `source` | `auto` \| `human` |
| `bbox` | normalized `[x,y,w,h]` or null (detector labels) |
| `narration` | the transcript text that produced the label |
| `frame_path` | artifact path the label points at |

## Export semantics

- One **episode** per video; steps keep time ranges, frames, instruction
  (narration), and human-preferred labels.
- Auto labels below `--min-confidence` (default 0.4) are excluded.
- Off-vocabulary classes are dropped and counted — the vocab is closed so
  datasets stay joinable across technicians and time.
- Quality-gated videos only; `skipped` videos stay in the ledger with reasons
  and can be re-run after a human override.

## What this feeds

| consumer | format |
|---|---|
| task-segmentation / VLA pretraining | `episodes.jsonl`, `vqa.jsonl` |
| Defabricate part detector retraining | `coco_*.json` |
| price/value joins (defabricate lane) | transcripts + part labels per time range |
| robot-disassembly step library | episodes ordered per device model |

## Ops notes

- `net-verify.json` runs the test suite as a regression gate.
- Storage: proxies are ~1/10 of source; artifacts dedupe by hash; `store/` is
  gitignored and belongs on a big disk (or R2 via `host.storage backup_to_r2`).
- The admin puller (`ingest --from-admin`) is defensive about the response
  schema because admin.defabricate.com's `/api/videos` shape is not public;
  it logs unknown shapes instead of guessing. Confirm the schema with Daniel
  or a token, then tighten `admin_pull::records`.