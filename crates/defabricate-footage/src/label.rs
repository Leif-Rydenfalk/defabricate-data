//! label: turn narration + frames into candidate robot labels.
//!
//! Three labelers, in order of trust:
//!   1. narration — the technician's own words mapped to the controlled
//!      vocabulary (English + Swahili). Highest signal, free.
//!   2. detector — optional ($DEFAB_DETECTOR_URL): frames POSTed as JSON,
//!      boxes come back. A dead detector never kills the pipeline.
//!   3. human — review page writes source=human labels, which always win.
//!
//! Every auto label carries confidence < 1.0 and source=auto.

use crate::ledger::{Label, Ledger};
use crate::stages::{Frame, Step, TranscriptSegment};
use crate::vocab;
use serde::Deserialize;

pub fn narration_labels(
    steps: &[Step],
    transcript_segments: &[TranscriptSegment],
) -> Vec<Label> {
    let mut out = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let text: String = transcript_segments
            .iter()
            .filter(|s| s.t_start < step.t_end && s.t_end > step.t_start)
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if text.trim().is_empty() {
            continue;
        }
        for (kind, hits) in [
            ("action", vocab::match_actions(&text)),
            ("part", vocab::match_parts(&text)),
            ("tool", vocab::match_tools(&text)),
        ] {
            for (class, conf) in hits {
                out.push(Label {
                    id: 0,
                    video_id: String::new(),
                    segment_index: i as i64,
                    t_start: Some(step.t_start),
                    t_end: Some(step.t_end),
                    kind: kind.to_string(),
                    class,
                    confidence: conf,
                    source: "auto".into(),
                    reviewer: None,
                    bbox: None,
                    narration: Some(text.clone()),
                    frame_path: None,
                });
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct DetectorResp {
    #[serde(default)]
    detections: Vec<Det>,
}

#[derive(Deserialize)]
struct Det {
    class: String,
    #[serde(default = "default_conf")]
    confidence: f64,
    bbox: Option<[f64; 4]>,
}

fn default_conf() -> f64 { 0.5 }

pub fn detector_labels(frames: &[Frame]) -> Vec<Label> {
    let Ok(url) = std::env::var("DEFAB_DETECTOR_URL") else { return Vec::new() };
    let mut out = Vec::new();
    for f in frames {
        let body = serde_json::json!({ "frame": f.path, "t": f.t }).to_string();
        let resp = std::process::Command::new("curl")
            .args(["-s", "-m", "30", "-X", "POST", "-H", "Content-Type: application/json",
                   "-d", &body, &url])
            .output();
            let Ok(ok) = resp else { continue };
        if !ok.status.success() { continue; }
        let parsed: Result<DetectorResp, _> = serde_json::from_slice(&ok.stdout);
        let Ok(parsed) = parsed else { continue };
        for d in parsed.detections {
            out.push(Label {
                id: 0,
                video_id: String::new(),
                segment_index: f.step_index as i64,
                t_start: Some(f.t),
                t_end: Some(f.t),
                kind: "part".into(),
                class: d.class,
                confidence: d.confidence,
                source: "auto".into(),
                reviewer: None,
                bbox: d.bbox,
                narration: None,
                frame_path: Some(f.path.clone()),
            });
        }
    }
    out
}

pub fn auto_label(
    ledger: &Ledger, video_id: &str, steps: &[Step],
    transcript_segments: &[TranscriptSegment], frames: &[Frame],
) -> Result<usize, String> {
    let mut labels = narration_labels(steps, transcript_segments);
    labels.extend(detector_labels(frames));
    let mut n = 0;
    for mut l in labels {
        if !vocab::is_valid(&l.kind, &l.class) {
            continue;
        }
        l.video_id = video_id.to_string();
        ledger.add_label(&l).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}