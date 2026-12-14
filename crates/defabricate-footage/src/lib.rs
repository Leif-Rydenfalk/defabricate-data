//! defabricate.footage: technician footage -> labeled robot-training data.
//!
//! The Cell ties the ledger, the stage runners and the exports together; both
//! the CLI (main.rs) and the ce-wire door server call into it, so agents and
//! humans drive exactly the same pipeline.

pub mod admin_pull;
pub mod content;
pub mod export;
pub mod label;
pub mod ledger;
pub mod review;
pub mod stages;
pub mod validate;
pub mod vocab;

use content::Artifacts;
use ledger::{Ledger, STAGES, Video};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
}

impl Config {
    pub fn from_env() -> Config {
        let root = std::env::var("DEFAB_DATA_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .and_then(|p| p.parent())
                    .unwrap()
                    .to_path_buf()
            });
        Config { root }
    }

    pub fn ledger(&self) -> Ledger {
        Ledger::open(&self.root.join("store/ledger.db")).expect("open ledger")
    }

    pub fn artifacts(&self) -> Artifacts {
        Artifacts::new(self.root.join("store/artifacts"))
    }

    pub fn footage(&self) -> PathBuf { self.root.join("store/footage") }
    pub fn work(&self, video_id: &str) -> PathBuf { self.root.join("store/work").join(video_id) }
    pub fn reviews(&self) -> PathBuf { self.root.join("store/reviews") }
}

pub struct Cell {
    pub cfg: Config,
}

impl Cell {
    pub fn new(cfg: Config) -> Cell { Cell { cfg } }

    /// Register local files (or pull from admin.defabricate.com), probe them,
    /// and queue all stages. Returns (registered_ids, errors).
    pub fn ingest(
        &self, paths: &[String], technician: Option<&str>, device: Option<&str>,
        from_admin: bool,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        let arts = self.cfg.artifacts();
        let mut registered = Vec::new();
        let mut errors = Vec::new();

        if from_admin {
            let outcome = admin_pull::pull(&self.cfg.footage());
            errors.extend(outcome.errors);
            for (admin_id, path, meta) in outcome.downloaded {
                match self.register(&path, technician, device, meta) {
                    Ok(id) => registered.push(id),
                    Err(e) => errors.push(format!("{admin_id}: {e}")),
                }
            }
            return Ok((registered, errors));
        }

        for p in paths {
            let path = PathBuf::from(p);
            if !path.exists() {
                errors.push(format!("{p}: not found"));
                continue;
            }
            match self.register(&path, technician, device, serde_json::Value::Null) {
                Ok(id) => registered.push(id),
                Err(e) => errors.push(format!("{p}: {e}")),
            }
        }
        let _ = arts;
        Ok((registered, errors))
    }

    fn register(
        &self, path: &Path, technician: Option<&str>, device: Option<&str>,
        meta: serde_json::Value,
    ) -> Result<String, String> {
        let digest = content::sha256_file(path).map_err(|e| e.to_string())?;
        let ledger = self.cfg.ledger();
        if ledger.video(&digest).map_err(|e| e.to_string())?.is_some() {
            return Ok(digest); // already ingested; idempotent
        }
        // keep the original under store/footage/<id>/
        let dest_dir = self.cfg.footage().join(&digest[..16]);
        std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let dest = dest_dir.join(
            path.file_name().map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "source".into()),
        );
        if !dest.exists() {
            std::fs::copy(path, &dest).map_err(|e| e.to_string())?;
        }
        let probe = stages::probe(&dest)?;
        let mut meta = meta;
        if let Some(obj) = meta.as_object_mut() {
            obj.insert("probe".into(), json!({
                "width": probe.width, "height": probe.height, "fps": probe.fps,
                "duration_s": probe.duration_s, "has_audio": probe.has_audio,
            }));
        }
        ledger.add_video(&Video {
            id: digest.clone(),
            source_path: dest.to_string_lossy().to_string(),
            technician: technician.map(|s| s.to_string()),
            device: device.map(|s| s.to_string()),
            width: Some(probe.width as i64),
            height: Some(probe.height as i64),
            fps: Some(probe.fps),
            duration_s: Some(probe.duration_s),
            has_audio: probe.has_audio,
            imported_at: ledger::now(),
            meta,
        }).map_err(|e| e.to_string())?;
        ledger.queue_stages(&digest, &STAGES).map_err(|e| e.to_string())?;
        Ok(digest)
    }

    /// Process queued jobs until none are left (or `limit` ran). Resumable:
    /// claim -> run -> finish, one job at a time.
    pub fn run(
        &self, stage: Option<&str>, video_filter: Option<&str>,
        limit: u32, force: bool,
    ) -> Result<(u32, u64), String> {
        let ledger = self.cfg.ledger();
        let order: Vec<&str> = match stage {
            Some(s) => vec![s],
            None => STAGES.to_vec(),
        };
        let mut ran = 0u32;
        loop {
            if ran >= limit { break; }
            // The video filter goes into the SQL: never hand back a job we
            // would skip, so the loop cannot spin on another video's work.
            let Some(job) = ledger
                .next_job(&order, force, video_filter)
                .map_err(|e| e.to_string())?
            else { break };
            let claimed = ledger.claim(&job.video_id, &job.stage).map_err(|e| e.to_string())?;
            // claim is conditional: if another concurrent runner owns it now,
            // skip without running (and without counting it).
            if !claimed {
                continue;
            }
            let result = self.run_stage(&job.video_id, &job.stage);
            match result {
                Ok((status, output, error)) => {
                    ledger.finish(&job.video_id, &job.stage, &status,
                                  output.as_deref(), error.as_deref())
                        .map_err(|e| e.to_string())?;
                }
                Err(e) => {
                    ledger.finish(&job.video_id, &job.stage, "failed", None, Some(&e))
                        .map_err(|e| e.to_string())?;
                }
            }
            ran += 1;
        }
        let (_, _, pending) = ledger.counts().map_err(|e| e.to_string())?;
        Ok((ran, pending))
    }

    fn run_stage(
        &self, video_id: &str, stage: &str,
    ) -> Result<(String, Option<String>, Option<String>), String> {
        let ledger = self.cfg.ledger();
        let arts = self.cfg.artifacts();
        let v = ledger.video(video_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "unknown video".to_string())?;
        let source = PathBuf::from(&v.source_path);
        let wd = self.cfg.work(video_id);
        std::fs::create_dir_all(&wd).map_err(|e| e.to_string())?;

        match stage {
            "probe" => Ok(("done".into(), Some(v.meta.to_string()), None)),

            "transcode" => {
                let (proxy, audio) = stages::transcode(&source, &arts, &wd)?;
                Ok(("done".into(),
                    Some(json!({"proxy": proxy, "audio": audio}).to_string()), None))
            }

            "transcribe" => {
                // video-only footage: an empty transcript is the honest result
                let audio: Option<PathBuf> =
                    json_path(&self.prev_output(video_id, "transcode")?, "audio").ok();
                let Some(audio) = audio else {
                    let empty = stages::Transcript {
                        model: "none".into(),
                        language: None,
                        segments: Vec::new(),
                    };
                    let (_d, dest) = arts.write_bytes(
                        "transcript",
                        &serde_json::to_vec_pretty(&empty).unwrap(),
                    ).map_err(|e| e.to_string())?;
                    return Ok(("done".into(), Some(dest.to_string_lossy().to_string()), None));
                };
                let (dest, _t) = stages::transcribe(&audio, &arts)?;
                Ok(("done".into(), Some(dest.to_string_lossy().to_string()), None))
            }

            "segment" => {
                let proxy = json_path(&self.prev_output(video_id, "transcode")?, "proxy")?;
                let tr_path = self.prev_output(video_id, "transcribe")?;
                let transcript: stages::Transcript = read_json(&tr_path)?;
                let duration = v.duration_s.unwrap_or(0.0);
                let (dest, _steps) = stages::segment(&proxy, &transcript, duration, &arts);
                Ok(("done".into(), Some(dest.to_string_lossy().to_string()), None))
            }

            "frames" => {
                let proxy = json_path(&self.prev_output(video_id, "transcode")?, "proxy")?;
                let seg_path = self.prev_output(video_id, "segment")?;
                let steps: Vec<stages::Step> = read_json(&seg_path)?;
                let frames = stages::frames_for_video(&proxy, &steps, &arts);
                let dest = wd.join("frames.json");
                std::fs::write(&dest, serde_json::to_string_pretty(&frames).unwrap())
                    .map_err(|e| e.to_string())?;
                Ok(("done".into(), Some(dest.to_string_lossy().to_string()), None))
            }

            "quality" => {
                let proxy = json_path(&self.prev_output(video_id, "transcode")?, "proxy")?;
                let audio = json_path(&self.prev_output(video_id, "transcode")?, "audio")
                    .ok();
                let probe = stages::Probe {
                    width: v.width.unwrap_or(0) as u32,
                    height: v.height.unwrap_or(0) as u32,
                    fps: v.fps.unwrap_or(0.0),
                    duration_s: v.duration_s.unwrap_or(0.0),
                    has_audio: v.has_audio,
                };
                let report = stages::quality(&proxy, audio.as_deref(), &probe);
                let (_digest, dest) = arts.write_bytes(
                    "quality",
                    &serde_json::to_vec_pretty(&report).unwrap(),
                ).map_err(|e| e.to_string())?;
                let status = if report.pass { "done" } else { "skipped" };
                let error = if report.pass { None }
                            else { Some(report.reasons.join(";")) };
                Ok((status.into(), Some(dest.to_string_lossy().to_string()), error))
            }

            "label" => {
                let seg_path = self.prev_output(video_id, "segment")?;
                let tr_path = self.prev_output(video_id, "transcribe")?;
                let steps: Vec<stages::Step> = read_json(&seg_path)?;
                let transcript: stages::Transcript = read_json(&tr_path)?;
                let frames: Vec<stages::Frame> = match self.prev_output(video_id, "frames") {
                    Ok(p) => read_json(&p)?,
                    Err(_) => Vec::new(),
                };
                // Idempotent: a re-run replaces this video's auto labels
                // instead of accumulating duplicates (human labels stay).
                ledger.delete_auto_labels(video_id).map_err(|e| e.to_string())?;
                let n = label::auto_label(&ledger, video_id, &steps, &transcript.segments, &frames)?;
                Ok(("done".into(), Some(json!({"labels_written": n}).to_string()), None))
            }

            other => Err(format!("unknown stage {other}")),
        }
    }

    fn prev_output(&self, video_id: &str, stage: &str) -> Result<String, String> {
        let ledger = self.cfg.ledger();
        ledger.job(video_id, stage)
            .map_err(|e| e.to_string())?
            .and_then(|j| j.output_path)
            .ok_or_else(|| format!("missing upstream stage: {stage}"))
    }

    pub fn status_json(&self) -> Result<serde_json::Value, String> {
        let ledger = self.cfg.ledger();
        let (videos, labels, pending) = ledger.counts().map_err(|e| e.to_string())?;
        let mut per_video = Vec::new();
        for v in ledger.videos().map_err(|e| e.to_string())? {
            let mut stages_arr = Vec::new();
            for s in STAGES {
                let j = ledger.job(&v.id, s).map_err(|e| e.to_string())?;
                stages_arr.push(json!({"stage": s, "status": j.map(|j| j.status).unwrap_or_else(|| "missing".to_string())}));
            }
            per_video.push(json!({
                "video_id": &v.id[..16.min(v.id.len())],
                "technician": v.technician, "device": v.device,
                "duration_s": v.duration_s, "stages": stages_arr,
            }));
        }
        Ok(json!({"videos": videos, "labels": labels, "pending": pending, "per_video": per_video}))
    }

    /// Gather every fully-processed, quality-passed video for export.
    fn export_inputs(&self) -> Result<Vec<export::ExportInput>, String> {
        let ledger = self.cfg.ledger();
        let mut inputs = Vec::new();
        for v in ledger.videos().map_err(|e| e.to_string())? {
            let q = ledger.job(&v.id, "quality").map_err(|e| e.to_string())?;
            let passed = match &q {
                Some(j) => j.status == "done",
                None => false,
            };
            if !passed { continue; }
            let seg = ledger.job(&v.id, "segment").map_err(|e| e.to_string())?;
            let tr = ledger.job(&v.id, "transcribe").map_err(|e| e.to_string())?;
            let fr = ledger.job(&v.id, "frames").map_err(|e| e.to_string())?;
            let (Some(seg), Some(tr), Some(fr)) = (seg, tr, fr) else { continue };
            let (Some(sp), Some(tp), Some(fp)) =
                (&seg.output_path, &tr.output_path, &fr.output_path)
            else { continue };
            let steps: Vec<stages::Step> = read_json(sp)?;
            let transcript: stages::Transcript = read_json(tp)?;
            let frames: Vec<stages::Frame> = read_json(fp)?;
            let labels = ledger.labels(Some(&v.id), None).map_err(|e| e.to_string())?;
            inputs.push(export::ExportInput {
                video_id: v.id.clone(),
                technician: v.technician.clone(),
                device: v.device.clone(),
                steps,
                transcript,
                frames,
                labels,
            });
        }
        Ok(inputs)
    }

    pub fn export(
        &self, fmt: &str, out: Option<&str>, min_confidence: f64,
    ) -> Result<(PathBuf, export::Stats), String> {
        let inputs = self.export_inputs()?;
        let out_dir = out.map(PathBuf::from).unwrap_or_else(|| {
            self.cfg.root.join("exports").join(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
                    .to_string(),
            )
        });
        let stats = export::export(&out_dir, fmt, inputs, min_confidence)?;
        Ok((out_dir, stats))
    }

    pub fn verify(&self) -> Result<(bool, Vec<String>), String> {
        let ledger = self.cfg.ledger();
        let mut problems = Vec::new();
        for v in ledger.videos().map_err(|e| e.to_string())? {
            for s in STAGES {
                // probe and label store an informational JSON blob in
                // output_path, not a file — nothing to verify on disk.
                if s == "probe" || s == "label" { continue; }
                if let Some(j) = ledger.job(&v.id, s).map_err(|e| e.to_string())? {
                    if j.status != "done" { continue; }
                    let Some(out) = &j.output_path else { continue };
                    let p = Path::new(out);
                    if s == "transcode" {
                        if let Ok(map) = read_json::<serde_json::Value>(out) {
                            if let Some(obj) = map.as_object() {
                                for sub in obj.values() {
                                    if let Some(sp) = sub.as_str() {
                                        if !Path::new(sp).exists() {
                                            problems.push(format!("{} {s}: missing {sp}", &v.id[..8]));
                                        }
                                    }
                                }
                            }
                        }
                    } else if !p.exists() {
                        problems.push(format!("{} {s}: missing {out}", &v.id[..8]));
                    }
                }
            }
        }
        Ok((problems.is_empty(), problems))
    }

    pub fn review(&self, video_filter: Option<&str>) -> Result<Vec<String>, String> {
        let ledger = self.cfg.ledger();
        let mut built = Vec::new();
        let vids: Vec<String> = match video_filter {
            Some(v) => vec![v.to_string()],
            None => ledger.videos().map_err(|e| e.to_string())?
                .into_iter().map(|v| v.id).collect(),
        };
        for vid in vids {
            let (Some(seg), Some(tr), Some(fr)) = (
                ledger.job(&vid, "segment").map_err(|e| e.to_string())?,
                ledger.job(&vid, "transcribe").map_err(|e| e.to_string())?,
                ledger.job(&vid, "frames").map_err(|e| e.to_string())?,
            ) else { continue };
            let (Some(sp), Some(tp), Some(fp)) =
                (&seg.output_path, &tr.output_path, &fr.output_path)
            else { continue };
            let steps: Vec<stages::Step> = read_json(sp)?;
            let transcript: stages::Transcript = read_json(tp)?;
            let frames: Vec<stages::Frame> = read_json(fp)?;
            let path = review::build(&self.cfg.reviews(), &vid, &steps,
                                     &transcript.segments, &frames, &ledger)?;
            built.push(path.to_string_lossy().to_string());
        }
        Ok(built)
    }

    /// LLM-validate transcribed videos: label precision/recall + trainability.
    pub fn validate(
        &self, video_filter: Option<&str>, llm_url: Option<&str>, model: Option<&str>,
    ) -> Result<(Vec<validate::ValidateReport>, Vec<String>), String> {
        let ledger = self.cfg.ledger();
        let vids: Vec<String> = match video_filter {
            Some(v) => vec![v.to_string()],
            None => ledger.videos().map_err(|e| e.to_string())?
                .into_iter().map(|v| v.id).collect(),
        };
        let mut reports = Vec::new();
        let mut failures = Vec::new();
        for vid in vids {
            match validate::validate_video(&ledger, &vid, llm_url, model) {
                Ok(report) => {
                    let path = validate::write_report(&ledger, &report)?;
                    let _ = path;
                    reports.push(report);
                }
                Err(e) => failures.push(format!("{}: {e}", &vid[..8.min(vid.len())])),
            }
        }
        Ok((reports, failures))
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    serde_json::from_slice(&data).map_err(|e| format!("parse {path}: {e}"))
}

fn json_path(output_json: &str, key: &str) -> Result<PathBuf, String> {
    let v: serde_json::Value = serde_json::from_str(output_json)
        .map_err(|e| format!("output json: {e}"))?;
    v[key].as_str().map(PathBuf::from)
        .ok_or_else(|| format!("output json missing key {key}"))
}