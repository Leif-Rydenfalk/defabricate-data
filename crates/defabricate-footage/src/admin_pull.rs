//! admin_pull: fetch new technician videos from admin.defabricate.com.
//!
//! The admin backend (observed 2026-12-14: /api/health -> {models, units,
//! videos}) serves /api/videos behind a passcode sign-in. Its response schema
//! is not public, so this puller is deliberately defensive: it accepts any
//! JSON list (or {videos|items|data|results: [...]}) and picks, per record,
//! the first field that looks like an id and the first that looks like a
//! download URL. Unknown shapes are logged, never guessed silently.
//!
//! Auth: $DEFAB_ADMIN_TOKEN (Bearer) and/or $DEFAB_ADMIN_COOKIE. HTTP is done
//! with curl so there is no TLS dependency to maintain.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn base() -> String {
    std::env::var("DEFAB_ADMIN_BASE")
        .unwrap_or_else(|_| "https://admin.defabricate.com".into())
}

fn curl_args(url: &str) -> Vec<String> {
    let mut args = vec!["-s".to_string(), "-L".to_string(), "-m".to_string(),
                        "300".to_string(), url.to_string()];
    if let Ok(tok) = std::env::var("DEFAB_ADMIN_TOKEN") {
        args.splice(1..1, ["-H".to_string(), format!("Authorization: Bearer {tok}")]);
    }
    if let Ok(cookie) = std::env::var("DEFAB_ADMIN_COOKIE") {
        args.splice(1..1, ["-H".to_string(), format!("Cookie: {cookie}")]);
    }
    args
}

fn get_json(path: &str) -> Result<Value, String> {
    let url = format!("{}{path}", base());
    let out = Command::new("curl").args(curl_args(&url)).output()
        .map_err(|e| format!("curl spawn: {e}"))?;
    if !out.status.success() {
        return Err(format!("curl exit {}", out.status));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("json: {e}"))
}

fn records(payload: &Value) -> Vec<Value> {
    if let Some(arr) = payload.as_array() {
        return arr.clone();
    }
    for k in ["videos", "items", "data", "results"] {
        if let Some(arr) = payload.get(k).and_then(|v| v.as_array()) {
            return arr.clone();
        }
    }
    Vec::new()
}

fn pick(rec: &Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| {
        rec.get(*n).and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(_) => Some(v.to_string()),
            _ => None,
        })
    })
}

pub struct PullOutcome {
    pub pulled: u64,
    pub errors: Vec<String>,
    /// (sha256-or-admin-id, local path, meta) for each downloaded video
    pub downloaded: Vec<(String, PathBuf, Value)>,
}

pub fn pull(footage_dir: &Path) -> PullOutcome {
    let mut outcome = PullOutcome { pulled: 0, errors: Vec::new(), downloaded: Vec::new() };
    let payload = match get_json("/api/videos") {
        Ok(p) => p,
        Err(e) => {
            outcome.errors.push(format!("/api/videos unreachable: {e}"));
            return outcome;
        }
    };
    let recs = records(&payload);
    if recs.is_empty() && payload.is_object() {
        outcome.errors.push(
            "no video list in /api/videos payload; schema unknown — inspect manually \
             and extend admin_pull::records".into(),
        );
    }
    std::fs::create_dir_all(footage_dir).ok();
    for rec in &recs {
        let vid = pick(rec, &["id", "video_id", "uuid", "_id"]).unwrap_or_default();
        let Some(url) = pick(rec, &["url", "download_url", "video_url", "path", "src", "file"])
        else {
            outcome.errors.push(format!(
                "record {vid} has no URL field; keys={:?}",
                rec.as_object().map(|o| o.keys().take(8).collect::<Vec<_>>()).unwrap_or_default()
            ));
            continue;
        };
        let url = if url.starts_with("http") { url } else { format!("{}{url}", base()) };
        let name = url.split('?').next().unwrap_or("video.mp4");
        let name = Path::new(name).file_name().map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "video.mp4".into());
        let dest_dir = footage_dir.join(if vid.is_empty() { "admin".to_string() } else { vid[..16.min(vid.len())].to_string() });
        std::fs::create_dir_all(&dest_dir).ok();
        let dest = dest_dir.join(name);
        let ok = Command::new("curl")
            .args(["-s", "-L", "-m", "600", "-o", &dest.to_string_lossy(), &url])
            .output()
            .map(|o| o.status.success() && dest.exists() && dest.metadata().map(|m| m.len() > 0).unwrap_or(false))
            .unwrap_or(false);
        if ok {
            let meta = serde_json::json!({
                "source": "admin.defabricate.com",
                "admin_id": vid,
                "technician": pick(rec, &["technician", "technician_id", "user"]),
            });
            outcome.downloaded.push((vid, dest, meta));
            outcome.pulled += 1;
        } else {
            outcome.errors.push(format!("{vid}: download failed"));
        }
    }
    outcome
}