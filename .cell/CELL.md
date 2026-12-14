# CELL: defabricate.footage

Technician footage → labeled robot-training data. Rust cell; every op is a
subcommand of `target/release/defabricate-footage` (CLI) and a typed ce-wire
op behind the door (`serve`). CLI and door call the same `Cell`.

- **Build:** `cargo build --release` → `target/release/defabricate-footage`.
- **Health:** `defabricate-footage status` prints JSON
  `{videos, labels, pending, per_video[]}`; the door's `HealthOp` reports the
  same counts plus `uptime_s`.
- **Lifecycle:** on_demand, idempotent, resumable. State is `store/ledger.db`;
  kill `run` anywhere and it resumes. A job left `running` by a crash is
  reaped back to `pending` after `DEFAB_JOB_STALE_S` (default 600s), so the
  queue never wedges. Claims are conditional (`pending`, or `failed` within
  the 3-attempt cap, flipped to `running` by the same UPDATE), so two
  concurrent runners can never grab the same job, and `finish` only closes a
  job still `running` — a late writer can never clobber another runner's result.
- **Entrypoint:** `target/release/defabricate-footage` (built from
  `crates/defabricate-footage`). The `~/.local/bin/defab-data` shim execs it.
- **Schemas:** `schemas/label.schema.json`, `schemas/dataset.schema.json`, and
  the ce-wire contract in `crates/defabricate-footage-api/src/lib.rs`.
- **Deps:** ffmpeg, ffprobe, whisper.cpp (`whisper-cli`), Rust toolchain. No
  pip, no venv. Every external call (ffmpeg/whisper) has a hard timeout
  (`DEFAB_FFMPEG_TIMEOUT_S`, `DEFAB_WHISPER_TIMEOUT_S`) so a hung process on
  corrupt input cannot block the queue.
- **Data:** `store/` (footage, work, content-addressed artifacts, ledger) and
  `exports/` — both gitignored; point `DEFAB_DATA_ROOT` at a big disk.
- **Whisper model:** resolved at runtime — `$DEFAB_WHISPER_MODEL`, else
  `~/.cache/whisper/{ggml-small,ggml-base,ggml-tiny}.bin` (best present wins).

See `docs/PIPELINE.md` for the stage graph and label trust order, `README.md`
for usage. Regression gate: `net-verify.json`.