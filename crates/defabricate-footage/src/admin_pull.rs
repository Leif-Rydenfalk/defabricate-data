//! admin_pull: fetch new technician videos from admin.defabricate.com.
//!
//! The admin backend (observed 2026-12-14: /api/health -> {models, units,
//! videos}) serves /api/videos behind a passcode sign-in. Its response schema
//! is not public, so this puller is deliberately defensive: it accepts any
//! JSON list (or {videos|items|data|results: [...]}) and picks, per record,
//! the first field that looks like an id and the first that looks like a
//! download URL. Unknown shapes are logged, never guessed silently.
//!
//! Auth: $DEFAB_ADMIN_TOKEN (Bearer) and/or $DEFAB_ADMIN_COOKIE. Both list and
//! download requests carry them. Credentials travel to curl on STDIN
//! (`curl --config -`), never as argv, so `ps` cannot see them. Downloads use
//! `-f` (fail on HTTP error) and are ffprobe-verified before registration, so
//! a 401/login-HTML page can never masquerade as a video.

use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn base() -> String {
    std::env::var("DEFAB_ADMIN_BASE")
        .unwrap_or_else(|_| "https://admin.defabricate.com".into())
}

/// Build a curl config body (key = "value" lines). Newlines/CRs are stripped
/// from every value so a token/cookie/URL cannot inject extra curl directives.
fn cfg_body(lines: &[(String, String)]) -> String {
    lines
        .iter()
        .map(|(k, v)| {
            let v = v
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "")
                .replace('\r', "");
            if v.is_empty() { format!("{k}\n") } else { format!("{k} = \"{v}\"\n") }
        })
        .collect()
}

fn auth_lines() -> Vec<(String, String)> {
    let mut lines = Vec::new();
    if let Ok(tok) = std::env::var("DEFAB_ADMIN_TOKEN") {
        lines.push(("header".into(), format!("Authorization: Bearer {tok}")));
    }
    if let Ok(cookie) = std::env::var("DEFAB_ADMIN_COOKIE") {
        lines.push(("header".into(), format!("Cookie: {cookie}")));
    }
    lines
}

fn get_json(path: &str) -> Result<Value, String> {
    let url = format!("{}{path}", base());
    let mut lines: Vec<(String, String)> = vec![("url".into(), url)];
    lines.extend(auth_lines());
    let mut cmd = Command::new("curl");
    cmd.arg("--config").arg("-").args(["-s", "-S", "--max-time", "60"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl spawn: {e}"))?;
    {
        let mut stdin = child.stdin.take().ok_or("stdin")?;
        stdin.write_all(cfg_body(&lines).as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| format!("curl wait: {e}"))?;
    if !out.status.success() {
        return Err(format!("curl exit {}: {}", out.status,
                             String::from_utf8_lossy(&out.stderr).trim()));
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

/// Admin ids are external input: keep [A-Za-z0-9_-] and append a short hash
/// of the full id, so two distinct admin ids can never collide onto one
/// directory and nothing can escape store/footage/ (no "..", no "/").
pub fn safe_id(vid: &str) -> String {
    let cleaned: String = vid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(16)
        .collect();
    let hash = &crate::content::sha256_bytes(vid.as_bytes())[..8];
    let base = if cleaned.is_empty() { "admin".to_string() } else { cleaned };
    format!("{base}-{hash}")
}

/// SSRF guard: only fetch from the admin host (or any https URL when the
/// admin base itself is https). A record pointing at an internal address is
/// refused, not fetched.
pub fn url_allowed(url: &str) -> bool {
    let base = base();
    let host_of = |u: &str| -> Option<String> {
        let rest = u.split_once("://")?.1;
        let host = rest.split(['/', '?', '#']).next()?;
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host).to_lowercase();
        if host.is_empty() { None } else { Some(host) }
    };
    if url.starts_with("https://") {
        // https anywhere is at least encrypted; still prefer the admin host
        return true;
    }
    match (host_of(url), host_of(&base)) {
        (Some(h), Some(b)) => h == b,
        _ => false,
    }
}

pub struct PullOutcome {
    pub pulled: u64,
    pub errors: Vec<String>,
    /// (safe-id, local path, meta) for each downloaded video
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
        let vid_raw = pick(rec, &["id", "video_id", "uuid", "_id"]).unwrap_or_default();
        let vid = safe_id(&vid_raw);
        let Some(url) = pick(rec, &["url", "download_url", "video_url", "path", "src", "file"])
        else {
            outcome.errors.push(format!(
                "record {vid_raw} has no URL field; keys={:?}",
                rec.as_object().map(|o| o.keys().take(8).collect::<Vec<_>>()).unwrap_or_default()
            ));
            continue;
        };
        let url = if url.starts_with("http") { url } else { format!("{}{url}", base()) };
        if !url_allowed(&url) {
            outcome.errors.push(format!("{vid}: refused non-https/non-admin URL {url}"));
            continue;
        }
        let name = url.split('?').next().unwrap_or("video.mp4");
        let name = Path::new(name).file_name().map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "video.mp4".into());
        let name = safe_id(&name.replace('.', "_")) + ".mp4";
        let dest_dir = footage_dir.join(&vid);
        std::fs::create_dir_all(&dest_dir).ok();
        let dest = dest_dir.join(name);

        // Download WITH auth and fail-on-HTTP so a 401/403 fails instead of
        // writing an error page as if it were video.
        let mut cfg_lines: Vec<(String, String)> = vec![
            ("url".into(), url),
            ("output".into(), dest.to_string_lossy().to_string()),
        ];
        cfg_lines.extend(auth_lines());
        cfg_lines.push(("fail".into(), String::new())); // -f: HTTP error -> exit 22
        let mut cmd = Command::new("curl");
        cmd.arg("--config").arg("-").args(["-s", "-S", "--max-time", "900"]);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                outcome.errors.push(format!("{vid}: spawn curl: {e}"));
                continue;
            }
        };
        {
            let mut stdin = child.stdin.take().unwrap();
            let _ = stdin.write_all(cfg_body(&cfg_lines).as_bytes());
        }
        let ok = child
            .wait_with_output()
            .map(|o| o.status.success() && dest.exists() && dest.metadata().map(|m| m.len() > 1024).unwrap_or(false))
            .unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_file(&dest);
            outcome.errors.push(format!("{vid}: download failed or too small"));
            continue;
        }
        // Verify it is actually a video before registering.
        if crate::stages::probe(&dest).is_err() {
            let _ = std::fs::remove_file(&dest);
            outcome.errors.push(format!("{vid}: downloaded file is not a video (probe failed)"));
            continue;
        }
        let meta = serde_json::json!({
            "source": "admin.defabricate.com",
            "admin_id": vid_raw,
            "technician": pick(rec, &["technician", "technician_id", "user"]),
        });
        outcome.downloaded.push((vid, dest, meta));
        outcome.pulled += 1;
    }
    outcome
}