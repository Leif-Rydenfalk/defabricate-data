//! `defabricate-footage`: CLI + ce-wire door server for the defabricate.footage
//! cell. Every CLI command prints JSON and maps 1:1 onto a typed op, so agents
//! and humans drive the same pipeline.
//!
//!   defabricate-footage ingest <path>... [--technician T] [--device D] [--from-admin]
//!   defabricate-footage run [--stage S] [--video ID] [--limit N] [--force]
//!   defabricate-footage status
//!   defabricate-footage review [--video ID]
//!   defabricate-footage review-serve [--port P]
//!   defabricate-footage export [--format F] [--out DIR] [--min-confidence C]
//!   defabricate-footage verify
//!   defabricate-footage serve        (the ce-wire door; what cell.toml runs)

use defabricate_footage::{Cell, Config};
use serde_json::json;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("serve") => serve(),
        Some(cmd) => cli(cmd, &args[1..]),
        None => {
            eprintln!("{}", DOC);
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("defabricate-footage: {e}");
        std::process::exit(1);
    }
}

const DOC: &str = r#"usage: defabricate-footage <ingest|run|status|review|review-serve|export|verify|validate|serve> [...]"#;

fn cell() -> Cell {
    Cell::new(Config::from_env())
}

fn cli(cmd: &str, args: &[String]) -> Result<(), String> {
    let a = Args::parse(args);
    let c = cell();
    match cmd {
        "ingest" => {
            let (registered, errors) = c.ingest(
                &a.positional,
                a.str("technician"),
                a.str("device"),
                a.flag("from-admin"),
            )?;
            println!("{}", json!({"registered": registered, "errors": errors}));
            Ok(())
        }
        "run" => {
            let (ran, pending) = c.run(
                a.str("stage"),
                a.str("video"),
                a.u32("limit", 1000),
                a.flag("force"),
            )?;
            println!("{}", json!({"ran": ran, "pending": pending}));
            Ok(())
        }
        "status" => {
            println!("{}", c.status_json()?);
            Ok(())
        }
        "review" => {
            let built = c.review(a.str("video"))?;
            println!("{}", json!({"built": built}));
            Ok(())
        }
        "review-serve" => {
            let port = a.u32("port", 8797) as u16;
            let ledger = c.cfg.ledger();
            review_serve(&c, port, &ledger)
        }
        "export" => {
            let (out, stats) = c.export(
                a.str("format").unwrap_or("all"),
                a.str("out"),
                a.f64("min-confidence", 0.4),
            )?;
            println!(
                "{}",
                json!({"out": out.to_string_lossy(),
                       "videos": stats.videos, "episodes": stats.episodes,
                       "steps": stats.steps, "dropped_offvocab": stats.dropped_offvocab})
            );
            Ok(())
        }
        "verify" => {
            let (ok, problems) = c.verify()?;
            println!("{}", json!({"ok": ok, "problems": problems}));
            if ok { Ok(()) } else { std::process::exit(2); }
        }
        "validate" => {
            let (reports, failures) =
                c.validate(a.str("video"), a.str("llm-url"), a.str("model"))?;
            let summaries: Vec<_> = reports
                .iter()
                .map(|r| json!({
                    "video_id": &r.video_id[..8.min(r.video_id.len())],
                    "model": r.model,
                    "score": r.score,
                    "would_train_on_this": r.would_train_on_this,
                    "wrong_labels": r.label_checks.iter().filter(|c| c.verdict == "wrong").count(),
                    "missed_labels": r.missed_labels.len(),
                    "transcript_issues": r.transcript_issues,
                }))
                .collect();
            println!("{}", json!({
                "validated": reports.len(), "failed": failures.len(),
                "reports": summaries, "failures": failures,
            }));
            if failures.is_empty() && !reports.is_empty() { Ok(()) }
            else if reports.is_empty() { Err(format!("no video validated: {failures:?}")) }
            else { Ok(()) }
        }
        other => Err(format!("unknown command {other} (see --help)")),
    }
}

fn review_serve(c: &Cell, port: u16, ledger: &ledger::Ledger) -> Result<(), String> {
    defabricate_footage::review::serve(
        &c.cfg.reviews(),
        &c.cfg.artifacts().root,
        ledger,
        port,
    )
}

use defabricate_footage::ledger;

/// The ce-wire door: typed ops behind ce-cap, same Cell the CLI uses.
fn serve() -> Result<(), String> {
    use ce_gate::Gate;
    use ce_wire::blocking::Server;
    use defabricate_footage_api::*;

    let me = ce_gate::node_identity().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let gate = Gate::<DefabricateFootage>::new(me.node_id(), ce_gate::mesh_roots()).into_fn();
    let cell = std::sync::Arc::new(Cell::new(Config::from_env()));
    let (c1, c2, c3, c4, c5, c6, c7, c8) = (
        cell.clone(), cell.clone(), cell.clone(), cell.clone(),
        cell.clone(), cell.clone(), cell.clone(), cell.clone(),
    );
    Server::<DefabricateFootage>::new(gate)
        .on::<HealthOp, _>(move |_: (), _| {
            let (videos, _, pending) = c1.cfg.ledger().counts().unwrap_or((0, 0, 0));
            Ok(Health {
                ok: true,
                version: env!("CARGO_PKG_VERSION").into(),
                uptime_s: started.elapsed().as_secs(),
                videos,
                pending_jobs: pending,
            })
        })
        .on::<IngestOp, _>(move |r: IngestReq, _| {
            Ok(c2.ingest(&r.paths, r.technician.as_deref(), r.device.as_deref(), r.from_admin)
                .map_err(FootageError::Failed)
                .map(|(registered, errors)| IngestResp { registered, errors }))
        })
        .on::<RunOp, _>(move |r: RunReq, _| {
            Ok(c3.run(r.stage.as_deref(), r.video.as_deref(), r.limit, r.force)
                .map_err(FootageError::Failed)
                .map(|(ran, pending)| RunResp { ran, pending }))
        })
        .on::<StatusOp, _>(move |_: (), _| {
            c4.status_json()
                .map_err(|e| e.to_string())
                .map(|v| StatusResp {
                    videos: v["videos"].as_u64().unwrap_or(0),
                    labels: v["labels"].as_u64().unwrap_or(0),
                    pending: v["pending"].as_u64().unwrap_or(0),
                    per_video: v["per_video"].as_array().map(|arr| {
                        arr.iter().map(|pv| VideoStatus {
                            video_id: pv["video_id"].as_str().unwrap_or("").to_string(),
                            technician: pv["technician"].as_str().map(|s| s.to_string()),
                            device: pv["device"].as_str().map(|s| s.to_string()),
                            duration_s: pv["duration_s"].as_f64(),
                            stages: pv["stages"].as_array().map(|ss| {
                                ss.iter().map(|s| StageState {
                                    stage: s["stage"].as_str().unwrap_or("").to_string(),
                                    status: s["status"].as_str().unwrap_or("").to_string(),
                                }).collect()
                            }).unwrap_or_default(),
                        }).collect()
                    }).unwrap_or_default(),
                })
        })
        .on::<ExportOp, _>(move |r: ExportReq, _| {
            Ok(c5.export(&r.format, r.out.as_deref(), r.min_confidence)
                .map_err(FootageError::Failed)
                .map(|(out, stats)| ExportResp {
                    out: out.to_string_lossy().to_string(),
                    videos: stats.videos,
                    episodes: stats.episodes,
                    steps: stats.steps,
                    dropped_offvocab: stats.dropped_offvocab,
                }))
        })
        .on::<VerifyOp, _>(move |_: (), _| {
            c6.verify()
                .map_err(|e| e.to_string())
                .map(|(ok, problems)| VerifyResp { ok, problems })
        })
        .on::<ReviewOp, _>(move |r: ReviewReq, _| {
            c7.review(r.video.as_deref())
                .map_err(|e| e.to_string())
                .map(|built| ReviewResp { built })
        })
        .on::<ValidateOp, _>(move |r: ValidateReq, _| {
            Ok(c8.validate(r.video.as_deref(), r.llm_url.as_deref(), r.model.as_deref())
                .map_err(FootageError::Failed)
                .map(|(reports, failures)| ValidateResp {
                    validated: reports.len() as u32,
                    failed: failures.len() as u32,
                    reports: reports
                        .iter()
                        .map(|rep| ValidateSummary {
                            video_id: rep.video_id.clone(),
                            score: rep.score,
                            would_train_on_this: rep.would_train_on_this,
                            missed: rep.missed_labels.len() as u32,
                            wrong: rep.label_checks.iter()
                                .filter(|c| c.verdict == "wrong").count() as u32,
                            report_path: format!("store/validations/{}.json",
                                                 &rep.video_id[..8.min(rep.video_id.len())]),
                        })
                        .collect(),
                }))
        })
        .serve_door()
        .map_err(|e| e.to_string())
}

/// Minimal arg parser: positional args, --flag, --key value, --key=value.
struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(args: &[String]) -> Args {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if let Some(rest) = a.strip_prefix("--") {
                if let Some((k, v)) = rest.split_once('=') {
                    flags.push((k.to_string(), Some(v.to_string())));
                } else if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    flags.push((rest.to_string(), Some(args[i + 1].clone())));
                    i += 1;
                } else {
                    flags.push((rest.to_string(), None));
                }
            } else {
                positional.push(a.clone());
            }
            i += 1;
        }
        Args { positional, flags }
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|(k, v)| k == name && v.is_none())
    }

    fn str(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.as_deref())
    }

    fn u32(&self, name: &str, default: u32) -> u32 {
        self.str(name).and_then(|s| s.parse().ok()).unwrap_or(default)
    }

    fn f64(&self, name: &str, default: f64) -> f64 {
        self.str(name).and_then(|s| s.parse().ok()).unwrap_or(default)
    }
}