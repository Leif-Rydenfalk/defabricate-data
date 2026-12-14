//! validate: LLM validation of pipeline output — the pipeline validating
//! itself with a real model instead of trusting its own keyword matching.
//!
//! For each video it gathers transcript + steps + labels and asks an
//! OpenAI-compatible endpoint (Qwen on the fleet by default) three questions:
//!   1. precision — is every auto label actually supported by the narration?
//!   2. recall — did the keyword matcher MISS labels the narration states?
//!   3. trainability — would a robot-training run accept this data?
//!
//! The verdict is written to store/validations/<video>.json (artifact kind
//! `validation`) and printed. No endpoint reachable = hard error: validation
//! that silently skips is not validation.

use crate::ledger::Ledger;
use crate::stages::{Step, Transcript};
use crate::vocab;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabelCheck {
    pub label: String,
    pub verdict: String, // correct | wrong | uncertain
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissedLabel {
    pub kind: String,
    pub class: String,
    pub evidence: String,
    pub step_index: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateReport {
    pub video_id: String,
    pub model: String,
    pub label_checks: Vec<LabelCheck>,
    pub missed_labels: Vec<MissedLabel>,
    pub transcript_issues: Vec<String>,
    pub score: u32,
    pub would_train_on_this: bool,
    pub raw: String,
}

/// Resolve the LLM endpoint: $DEFAB_LLM_URL, then the fleet defaults
/// (Qwen on debian :8084 over LAN, then Tailscale). First that answers wins.
pub fn llm_url() -> String {
    if let Ok(u) = std::env::var("DEFAB_LLM_URL") {
        return u.trim_end_matches('/').to_string();
    }
    for candidate in [
        "http://10.77.37.223:8084/v1",
        "http://100.98.158.89:8084/v1",
        "http://localhost:8084/v1",
    ] {
        if endpoint_alive(candidate) {
            return candidate.to_string();
        }
    }
    "http://10.77.37.223:8084/v1".to_string() // last resort; the call will fail loudly
}

fn endpoint_alive(url: &str) -> bool {
    let Ok(out) = Command::new("curl")
        .args(["-s", "-m", "3", "-o", "/dev/null", "-w", "%{http_code}", &format!("{url}/models")])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).trim() == "200"
}

fn prompt_for(
    video_id: &str, device: Option<&str>, steps: &[Step],
    transcript: &Transcript, labels: &[crate::ledger::Label],
) -> String {
    let transcript_text: String = transcript
        .segments
        .iter()
        .map(|s| format!("[{:.1}-{:.1}] {}", s.t_start, s.t_end, s.text))
        .collect::<Vec<_>>()
        .join("\n");
    let labels_text: String = labels
        .iter()
        .map(|l| format!(
            "step {} {}:{} conf={:.2} src={} {}",
            l.segment_index, l.kind, l.class, l.confidence, l.source,
            l.narration.as_deref().unwrap_or("")
        ))
        .collect::<Vec<_>>()
        .join("\n");
    let vocab_text = format!(
        "actions: {}\nparts: {}\ntools: {}",
        vocab::ACTIONS.join(", "),
        vocab::PARTS.join(", "),
        vocab::TOOLS.join(", ")
    );
    format!(
        "You are a strict QA validator for a robot-training dataset built from \
         technician footage. A keyword matcher derived labels from the narration \
         below. Judge it harshly.\n\n\
         VIDEO: {video_id} (device: {})\n\n\
         CONTROLLED VOCABULARY (labels must come from these lists):\n{vocab_text}\n\n\
         TRANSCRIPT (whisper, may contain errors):\n{transcript_text}\n\n\
         STEPS (time ranges): {}\n\n\
         DERIVED LABELS:\n{labels_text}\n\n\
         Answer with ONLY valid JSON, no markdown, exactly this shape:\n\
         {{\"label_checks\":[{{\"label\":\"step N kind:class\",\"verdict\":\"correct|wrong|uncertain\",\"reason\":\"...\"}}],\n\
         \"missed_labels\":[{{\"kind\":\"action|part|tool\",\"class\":\"from vocabulary\",\"evidence\":\"quoted narration\",\"step_index\":0}}],\n\
         \"transcript_issues\":[\"whisper mishearings that change meaning\"],\n\
         \"score\":0-100,\n\
         \"would_train_on_this\":true|false}}\n\
         Rules: a label is 'wrong' if the narration does not support it; list every \
         vocabulary label the narration clearly states but the matcher missed; \
         score reflects label precision AND recall; would_train_on_this is false \
         if score < 60 or any label is wrong.",
        device.unwrap_or("unknown"),
        steps.len(),
    )
}

/// POST the prompt to an OpenAI-compatible /chat/completions endpoint.
/// The request body travels via a temp file referenced by `curl --config -`
/// so nothing sensitive lands in argv; responses are returned verbatim.
fn chat_completion(url: &str, model: &str, prompt: &str) -> Result<String, String> {
    let body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": "You are a precise data-validation engine. You output only valid JSON."},
            {"role": "user", "content": prompt}
        ],
        "temperature": 0.1,
        "max_tokens": 4000,
        // Qwen3 thinking models burn the whole budget on reasoning_content
        // and leave `content` empty; this asks the chat template to skip it.
        "chat_template_kwargs": {"enable_thinking": false},
    });
    let tmp = std::env::temp_dir().join(format!("defab-llm-{}.json", std::process::id()));
    std::fs::write(&tmp, body.to_string()).map_err(|e| e.to_string())?;
    let cfg = format!(
        "url = \"{url}/chat/completions\"\nrequest = \"POST\"\nheader = \"Content-Type: application/json\"\ndata = @{}\n",
        tmp.display()
    );
    let mut cmd = Command::new("curl");
    cmd.arg("--config").arg("-").args(["-s", "-S", "--max-time", "300"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl spawn: {e}"))?;
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(cfg.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("curl wait: {e}"))?;
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        return Err(format!("curl exit {}: {}", out.status,
                             String::from_utf8_lossy(&out.stderr).trim()));
    }
    let resp: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("response json: {e}"))?;
    if let Some(err) = resp.get("error") {
        return Err(format!("llm error: {err}"));
    }
    let msg = &resp["choices"][0]["message"];
    let content = msg["content"].as_str().filter(|s| !s.trim().is_empty())
        // some endpoints ignore enable_thinking and put everything in
        // reasoning_content; accept that rather than failing validation
        .or_else(|| msg["reasoning_content"].as_str().filter(|s| !s.trim().is_empty()));
    content
        .map(|s| s.to_string())
        .ok_or_else(|| {
            let tail = String::from_utf8_lossy(&out.stdout);
            let tail: String = tail.chars().take(200).collect();
            format!("no content in response: {tail}")
        })
}

/// Strip markdown fences / prose around the JSON answer.
fn extract_json(text: &str) -> Option<String> {
    let t = text.trim();
    if let Some(s) = t.strip_prefix("```json") {
        return Some(s.trim_end_matches("```").trim().to_string());
    }
    if let Some(s) = t.strip_prefix("```") {
        return Some(s.trim_end_matches("```").trim().to_string());
    }
    let start = t.find('{')?;
    let end = t.rfind('}')?;
    if end > start { Some(t[start..=end].to_string()) } else { None }
}

pub fn validate_video(
    ledger: &Ledger, video_id: &str, url: Option<&str>, model: Option<&str>,
) -> Result<ValidateReport, String> {
    let v = ledger
        .video(video_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown video {video_id}"))?;
    let tr_path = ledger
        .job(video_id, "transcribe")
        .map_err(|e| e.to_string())?
        .and_then(|j| j.output_path)
        .ok_or("video not transcribed yet — run the pipeline first")?;
    let transcript: Transcript = read_json(&tr_path)?;
    let steps: Vec<Step> = match ledger.job(video_id, "segment").ok().flatten().and_then(|j| j.output_path) {
        Some(p) => read_json(&p)?,
        None => Vec::new(),
    };
    let labels = ledger.labels(Some(video_id), None).map_err(|e| e.to_string())?;

    let url = url.map(|s| s.to_string()).unwrap_or_else(llm_url);
    let model = model
        .map(|s| s.to_string())
        .unwrap_or_else(|| std::env::var("DEFAB_LLM_MODEL").unwrap_or_else(|_| "qwen3-4b".into()));

    let prompt = prompt_for(video_id, v.device.as_deref(), &steps, &transcript, &labels);
    let raw = chat_completion(&url, &model, &prompt)?;
    let json_str = extract_json(&raw).ok_or_else(|| format!("llm answer had no JSON: {raw}"))?;
    #[derive(Deserialize)]
    struct LlmAnswer {
        #[serde(default)]
        label_checks: Vec<LabelCheck>,
        #[serde(default)]
        missed_labels: Vec<MissedLabel>,
        #[serde(default)]
        transcript_issues: Vec<String>,
        #[serde(default)]
        score: u32,
        #[serde(default)]
        would_train_on_this: bool,
    }
    let ans: LlmAnswer =
        serde_json::from_str(&json_str).map_err(|e| format!("llm json parse: {e} :: {json_str}"))?;
    Ok(ValidateReport {
        video_id: video_id.to_string(),
        model: model.clone(),
        label_checks: ans.label_checks,
        missed_labels: ans.missed_labels,
        transcript_issues: ans.transcript_issues,
        score: ans.score.min(100),
        would_train_on_this: ans.would_train_on_this,
        raw,
    })
}

pub fn write_report(ledger: &Ledger, report: &ValidateReport) -> Result<PathBuf, String> {
    let root = crate::Config::from_env().root;
    let arts = crate::content::Artifacts::new(root.join("store/artifacts"));
    let (digest, dest) = arts
        .write_bytes("validation", &serde_json::to_vec_pretty(report).unwrap())
        .map_err(|e| e.to_string())?;
    // also keep a human-friendly copy per video
    let dir = root.join("store/validations");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join(format!("{}.json", &report.video_id[..8.min(report.video_id.len())])),
        serde_json::to_string_pretty(report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let _ = (ledger, digest, dest);
    Ok(dir.join(format!("{}.json", &report.video_id[..8.min(report.video_id.len())])))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    serde_json::from_slice(&data).map_err(|e| format!("parse {path}: {e}"))
}