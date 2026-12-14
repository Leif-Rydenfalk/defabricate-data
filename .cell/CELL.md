# CELL: defabricate-data

Technician footage → labeled robot-training data. CLI cell; every op is a
subcommand of `bin/defab-data` (ingest, run, status, review, export, verify).

- **Health:** `defab-data status` prints JSON `{videos, jobs{stage:done}, labels, pending}`.
- **Lifecycle:** on_demand, idempotent, resumable. Kill `run` anywhere; state is
  `store/ledger.db`. No force-kill needed — jobs are claimed one at a time.
- **Entrypoint:** `bin/defab-data` (thin shim → `pipeline/__main__.py`).
- **Schemas:** `schemas/label.schema.json`, `schemas/dataset.schema.json`.
- **Deps:** ffmpeg, whisper.cpp (`whisper-cli`), Python ≥3.9 stdlib. No pip.
- **Data:** `store/` (footage, work, content-addressed artifacts, ledger) and
  `exports/` — both gitignored; point `DEFAB_DATA_ROOT` at a big disk.

See `docs/PIPELINE.md` for the stage graph and label trust order, `README.md`
for usage.