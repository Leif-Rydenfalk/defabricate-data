//! export: the ledger out as robot-training datasets.
//!
//! Formats:
//!   lerobot     — episode manifest: one episode per video, steps as
//!                 (frames, instruction, labels). Footage-only data has no
//!                 joint trajectories, so this feeds the perception+language
//!                 side (task segmentation, VLA pretraining), not motor
//!                 control; the manifest says so in `note`.
//!   coco        — COCO detection JSON per frame with part boxes.
//!   transcripts — JSONL: one row per narration segment.
//!   vqa         — JSONL QA pairs from steps for VLA pretraining.
//!   all         — everything into one timestamped directory.
//!
//! Only quality-passed, fully processed videos are exported; human labels
//! win over auto; off-vocabulary classes are dropped and counted.

use crate::ledger::Label;
use crate::stages::{Frame, Step, Transcript};
use crate::vocab;
use serde::Serialize;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct Stats {
    pub videos: u64,
    pub episodes: u64,
    pub steps: u64,
    pub dropped_offvocab: u64,
    pub frames: u64,
}

#[derive(Serialize)]
struct EpisodeStep {
    step_index: usize,
    t_start: f64,
    t_end: f64,
    instruction: Option<String>,
    frames: Vec<String>,
    parts: Vec<String>,
    tools: Vec<String>,
    actions: Vec<String>,
    label_source: &'static str,
}

#[derive(Serialize)]
struct Episode {
    episode_id: String,
    video_id: String,
    task: String,
    technician: Option<String>,
    language: &'static str,
    steps: Vec<EpisodeStep>,
}

pub struct ExportInput {
    pub video_id: String,
    pub technician: Option<String>,
    pub device: Option<String>,
    pub steps: Vec<Step>,
    pub transcript: Transcript,
    pub frames: Vec<Frame>,
    pub labels: Vec<Label>,
}

pub fn export(
    out_dir: &Path, fmt: &str, inputs: Vec<ExportInput>, min_confidence: f64,
) -> Result<Stats, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let mut stats = Stats { videos: 0, episodes: 0, steps: 0, dropped_offvocab: 0, frames: 0 };

    let mut episodes_file = std::fs::OpenOptions::new()
        .create(true).append(true).open(out_dir.join("episodes.jsonl"))
        .map_err(|e| e.to_string())?;
    let mut transcripts_file = std::fs::OpenOptions::new()
        .create(true).append(true).open(out_dir.join("transcripts.jsonl"))
        .map_err(|e| e.to_string())?;
    let mut vqa_file = std::fs::OpenOptions::new()
        .create(true).append(true).open(out_dir.join("vqa.jsonl"))
        .map_err(|e| e.to_string())?;

    for input in inputs {
        let human: Vec<&Label> = input.labels.iter().filter(|l| l.source == "human").collect();
        let auto: Vec<&Label> = input.labels.iter()
            .filter(|l| l.source == "auto" && l.confidence >= min_confidence)
            .collect();

        if fmt == "lerobot" || fmt == "all" {
            let ep = episode(&input, &human, &auto, &mut stats);
            writeln!(episodes_file, "{}", serde_json::to_string(&ep).unwrap())
                .map_err(|e| e.to_string())?;
            stats.episodes += 1;
            stats.videos += 1;
        }
        if fmt == "transcripts" || fmt == "all" {
            for s in &input.transcript.segments {
                let row = serde_json::json!({
                    "video_id": input.video_id, "text": s.text,
                    "t_start": s.t_start, "t_end": s.t_end,
                });
                writeln!(transcripts_file, "{row}").map_err(|e| e.to_string())?;
            }
        }
        if fmt == "vqa" || fmt == "all" {
            let ep = episode(&input, &human, &auto, &mut stats);
            for s in &ep.steps {
                let Some(first_frame) = s.frames.first() else { continue };
                stats.frames += 1;
                if let Some(instr) = &s.instruction {
                    let row = serde_json::json!({
                        "video_id": input.video_id, "frame": first_frame,
                        "question": "What is the technician doing in this step?",
                        "answer": instr,
                    });
                    writeln!(vqa_file, "{row}").map_err(|e| e.to_string())?;
                }
                if !s.parts.is_empty() {
                    let row = serde_json::json!({
                        "video_id": input.video_id, "frame": first_frame,
                        "question": "Which parts are visible or being worked on?",
                        "answer": s.parts.join(", "),
                    });
                    writeln!(vqa_file, "{row}").map_err(|e| e.to_string())?;
                }
            }
        }
        if fmt == "coco" || fmt == "all" {
            let coco = coco_json(&input.video_id, &input.frames, &input.labels, &mut stats);
            if !coco["images"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                std::fs::write(
                    out_dir.join(format!("coco_{}.json", &input.video_id[..8.min(input.video_id.len())])),
                    serde_json::to_string_pretty(&coco).unwrap(),
                ).map_err(|e| e.to_string())?;
            }
        }
    }

    let manifest = serde_json::json!({
        "exported_at": crate::ledger::now(),
        "format": fmt,
        "stats": stats,
        "note": "footage-only: trains perception + language (task steps, VQA, \
                 detector), not motor control; no joint trajectories exist in \
                 technician video",
    });
    std::fs::write(out_dir.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap())
        .map_err(|e| e.to_string())?;
    Ok(stats)
}

fn episode(
    input: &ExportInput, human: &[&Label], auto: &[&Label], stats: &mut Stats,
) -> Episode {
    let mut steps = Vec::new();
    for (i, step) in input.steps.iter().enumerate() {
        let text: String = input.transcript.segments.iter()
            .filter(|s| s.t_start < step.t_end && s.t_end > step.t_start)
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let step_frames: Vec<&Frame> = input.frames.iter()
            .filter(|f| f.step_index == i).collect();
        let step_human: Vec<&&Label> = human.iter()
            .filter(|l| l.segment_index == i as i64).collect();
        let step_auto: Vec<&&Label> = auto.iter()
            .filter(|l| l.segment_index == i as i64).collect();

        // human wins; auto fills gaps
        let mut chosen: std::collections::HashMap<(String, String), &Label> = Default::default();
        for l in step_auto.iter().chain(step_human.iter()) {
            let key = (l.kind.clone(), l.class.clone());
            match chosen.get(&key) {
                None => { chosen.insert(key, l); }
                Some(existing) => {
                    if l.source == "human" && existing.source != "human" {
                        chosen.insert(key, l);
                    }
                }
            }
        }

        let mut pick = |kind: &str| -> Vec<String> {
            let mut v: Vec<String> = chosen.values()
                .filter(|l| l.kind == kind)
                .map(|l| l.class.clone())
                .collect();
            v.sort();
            v.dedup();
            v.retain(|c| {
                if vocab::is_valid(kind, c) { true } else { stats.dropped_offvocab += 1; false }
            });
            v
        };

        steps.push(EpisodeStep {
            step_index: i,
            t_start: step.t_start,
            t_end: step.t_end,
            instruction: if text.trim().is_empty() { None } else { Some(text.trim().to_string()) },
            frames: step_frames.iter().map(|f| f.path.clone()).collect(),
            parts: pick("part"),
            tools: pick("tool"),
            actions: pick("action"),
            label_source: if !step_human.is_empty() { "human" }
                          else if !step_auto.is_empty() { "auto" } else { "none" },
        });
        stats.steps += 1;
    }
    Episode {
        episode_id: input.video_id.to_string(),
        video_id: input.video_id.to_string(),
        task: input.device.clone().unwrap_or_else(|| "electronics_repair".to_string()),
        technician: input.technician.clone(),
        language: "en/sw",
        steps,
    }
}

fn coco_json(video_id: &str, frames: &[Frame], labels: &[Label], stats: &mut Stats) -> serde_json::Value {
    let mut images = Vec::new();
    let mut annotations = Vec::new();
    let mut ann_id = 1u64;
    for (idx, f) in frames.iter().enumerate() {
        let p = Path::new(&f.path);
        let (w, h) = match image_size(p) {
            Some((w, h)) => (w, h),
            None => continue,
        };
        images.push(serde_json::json!({
            "id": idx, "file_name": p.file_name().unwrap_or_default().to_string_lossy(),
            "width": w, "height": h, "video_id": video_id, "t": f.t,
        }));
        for l in labels {
            let Some(bbox) = &l.bbox else { continue };
            if l.frame_path.as_deref() != Some(f.path.as_str()) { continue; }
            let Some(cid) = vocab::PARTS.iter().position(|c| *c == l.class) else {
                stats.dropped_offvocab += 1;
                continue;
            };
            let [x, y, bw, bh] = *bbox;
            annotations.push(serde_json::json!({
                "id": ann_id, "image_id": idx, "category_id": cid + 1,
                "bbox": [x * w as f64, y * h as f64, bw * w as f64, bh * h as f64],
                "area": bw * bh * (w * h) as f64, "iscrowd": 0, "segmentation": [],
            }));
            ann_id += 1;
        }
    }
    let categories: Vec<_> = vocab::PARTS.iter().enumerate()
        .map(|(i, c)| serde_json::json!({"id": i + 1, "name": c}))
        .collect();
    serde_json::json!({"images": images, "annotations": annotations, "categories": categories})
}

/// Read width/height from a JPEG SOF marker — no image crate needed.
fn image_size(path: &Path) -> Option<(u32, u32)> {
    let data = std::fs::read(path).ok()?;
    let mut i = 2; // skip SOI
    while i + 9 < data.len() {
        if data[i] != 0xFF { i += 1; continue; }
        let marker = data[i + 1];
        if marker == 0xC0 || marker == 0xC2 {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
            return Some((w, h));
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}