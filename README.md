# defabricate-data (`defabricate.footage`)

Technician footage in, robot-training data out. Built for the Defabricate
technician program (https://admin.defabricate.com/technicians): technicians in
Nairobi film repair and disassembly work with a phone headband and narrate what
they are doing; this pipeline turns those hours of footage into labeled
datasets that train the perception and language side of our disassembly robot.

Type-safe Rust cell (`cell.toml` api `defabricate.footage`), CLI + ce-wire
door. No Python, no venv: ffmpeg, ffprobe and whisper.cpp are the only
external tools.

## What one video becomes

| artifact | content | used for |
|---|---|---|
| proxy | 720p/15fps H.264 | everything downstream reads only this |
| audio | 16 kHz mono wav | transcription input |
| transcript | whisper.cpp segments with timestamps | the instruction labels |
| segments | step boundaries (shot changes + narration pauses) | one repair step = one segment |
| frames | keyframes per step (middle, + first/last if >4 s) | review, detection, dataset images |
| quality report | duration/res/audio/freeze/black gates | which footage is worth labeling |
| labels | action/part/tool per step, auto + human | the actual training signal |

Exports (`export --format all`): **lerobot** episode manifest (steps with
frames, instruction, parts/tools/actions), **coco** detections for detector
retraining, **transcripts** JSONL, **vqa** QA pairs for VLA pretraining.

Honest limit, stated in every manifest: footage-only data has no joint
trajectories. It teaches the robot *what to do, in what order, on what parts* —
not motor control. Motor control comes from the twin and the real arm
(`~/dev/robot-disassembly`, PCE benchmark). The target policy is **VLA-JEPA**
(Meta/LeRobot's small JEPA vision-language-action model, Qwen3-VL backbone) —
see [docs/VLA-JEPA.md](docs/VLA-JEPA.md) for how this data feeds it and how
`validate` QA's the labels with Qwen itself.

## Build & run

```sh
cargo build --release
B=target/release/defabricate-footage

$B ingest clip.mp4 --technician peter --device "macbook A1286"
$B ingest --from-admin                    # pull new uploads from admin.defabricate.com
$B run                                    # process the queue (resumable, idempotent)
$B status
$B review                                 # build HTML review pages
$B review-serve --port 8797               # humans label; source=human beats auto
$B export --format all
$B verify
$B validate                               # LLM QA of labels (Qwen by default)
$B serve                                  # the ce-wire door (what cell.toml runs)
```

Every command prints JSON. State is one SQLite file (`store/ledger.db`); kill
the pipeline anywhere and `run` resumes. Derived files are content-addressed
under `store/artifacts/` — re-running never duplicates bytes.

## Configuration

| env | meaning | default |
|---|---|---|
| `DEFAB_DATA_ROOT` | where store/ and exports/ live | repo root |
| `DEFAB_WHISPER_MODEL` | ggml model for narration | `~/.cache/whisper/ggml-small.bin` |
| `DEFAB_DETECTOR_URL` | part-detector endpoint (JSON in/out) | off — narration-only labels |
| `DEFAB_LLM_URL` | OpenAI-compatible endpoint for `validate` | Qwen on debian `:8084` (LAN→Tailscale→localhost) |
| `DEFAB_LLM_MODEL` | model name for `validate` | `qwen3-4b` |
| `DEFAB_ADMIN_BASE` | admin backend | `https://admin.defabricate.com` |
| `DEFAB_ADMIN_TOKEN` | bearer token for `/api/videos` pull | off |
| `DEFAB_FFMPEG` / `DEFAB_FFPROBE` / `DEFAB_WHISPER` | tool overrides | PATH |

## Label trust order

1. **human** (review page) — confidence 1.0, always wins
2. **auto/detector** — confidence < 1.0, fills gaps only
3. **off-vocabulary** — dropped at export with a count; the vocab
   (`src/vocab.rs`, English + Swahili) is closed on purpose.

## Tests

```sh
cargo test --release                                        # fast: vocab + ledger
DEFAB_TEST_E2E=1 cargo test --release e2e                   # full pipeline on a TTS clip
```

Design doc: [docs/PIPELINE.md](docs/PIPELINE.md). Cell metadata: `cell.toml`,
`.cell/`. Regression gate: `net-verify.json`.