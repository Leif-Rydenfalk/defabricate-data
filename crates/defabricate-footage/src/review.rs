//! review: the human half of labeling.
//!
//! build() writes a self-contained HTML page per video (frames + narration +
//! vocabulary buttons) into store/reviews/. Frames are served by the review
//! server itself (GET /frame/<digest>) — browsers block file:// subresources
//! from http:// origins, so a page that links file:// images shows nothing.
//!
//! serve() runs a tiny stdlib HTTP server: a reviewer clicks classes, the page
//! POSTs them back with a per-install token (stored in store/reviews/.token,
//! so a random web page cannot cross-origin toggle labels), and they land in
//! the ledger as source=human — which outranks auto on export.
//!
//! Every path the server touches is canonicalized and must stay under its
//! root: no "..", no absolute escapes.

use crate::ledger::{Label, Ledger};
use crate::stages::{Frame, Step, TranscriptSegment};
use crate::vocab;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

/// Per-install CSRF token for POST /label: generated once, stored in
/// store/reviews/.token, embedded in every page. Not a cryptographic secret —
/// it just stops a random web page from toggling labels cross-origin.
fn token(reviews_dir: &Path) -> String {
    let p = reviews_dir.join(".token");
    if let Ok(t) = std::fs::read_to_string(&p) {
        if !t.trim().is_empty() {
            return t.trim().to_string();
        }
    }
    use std::time::{SystemTime, UNIX_EPOCH};
    let ns = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
    let mut h = ns();
    h ^= (std::process::id() as u64).rotate_left(17);
    let h2 = ns() ^ h.rotate_left(29);
    let t = format!("{h:016x}{h2:016x}");
    std::fs::write(&p, &t).ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    t
}

/// Frame digest from an artifact path: .../artifacts/frame/<xx>/<digest>.
fn frame_digest(path: &str) -> Option<String> {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| n.len() == 64 && n.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn build(
    reviews_dir: &Path, video_id: &str, steps: &[Step],
    transcript_segments: &[TranscriptSegment], frames: &[Frame], ledger: &Ledger,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(reviews_dir).map_err(|e| e.to_string())?;
    let auto_labels = ledger.labels(Some(video_id), Some("auto")).unwrap_or_default();
    let tok = token(reviews_dir);
    let short = &video_id[..8.min(video_id.len())];
    let mut html = String::new();
    html.push_str(&format!(
        "<!doctype html><html><head><meta charset=utf-8><title>review {short}</title>\
         <style>body{{font-family:system-ui;margin:20px;background:#111;color:#eee}}\
         .step{{border:1px solid #333;border-radius:8px;margin:14px 0;padding:12px}}\
         .step img{{max-width:480px;display:block;margin:8px 0;border-radius:4px}}\
         .txt{{color:#9fd}}.auto{{color:#fa5;font-size:12px}}\
         button{{margin:2px;padding:4px 8px;background:#222;color:#eee;border:1px solid #444;\
         border-radius:4px;cursor:pointer}}button.on{{background:#2a5;border-color:#2a5}}\
         .narr{{color:#ccc;font-style:italic}}</style></head><body>"
    ));
    html.push_str(&format!("<h2>{short} — step review</h2><div id=steps>"));
    for (i, step) in steps.iter().enumerate() {
        let text: String = transcript_segments
            .iter()
            .filter(|s| s.t_start < step.t_end && s.t_end > step.t_start)
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let imgs: String = frames
            .iter()
            .filter(|f| f.step_index == i)
            .filter_map(|f| {
                frame_digest(&f.path).map(|d| {
                    format!(r#"<img src="/frame/{d}" alt="t={}""#, f.t)
                })
            })
            .collect();
        let autos: String = auto_labels
            .iter()
            .filter(|l| l.segment_index == i as i64)
            .map(|l| {
                format!(
                    "<div class=auto>auto: {}={} ({:.2})</div>",
                    esc(&l.kind), esc(&l.class), l.confidence
                )
            })
            .collect();
        let mut btns = String::new();
        for (kind, list) in [
            ("action", &vocab::ACTIONS[..]),
            ("part", &vocab::PARTS[..]),
            ("tool", &vocab::TOOLS[..]),
        ] {
            for c in list {
                btns.push_str(&format!(
                    "<button data-step=\"{i}\" onclick=\"toggle(this,'{kind}','{}')\">{}</button>",
                    esc(c), esc(c)
                ));
            }
        }
        html.push_str(&format!(
            "<div class=step><b>step {i}</b> [{:.1}s–{:.1}s]<div class=narr>{}</div>\
             {}{imgs}<div>{btns}</div></div>",
            step.t_start, step.t_end,
            if text.trim().is_empty() { "(no narration)".to_string() } else { esc(&text) },
            autos,
        ));
    }
    html.push_str("</div>");
    html.push_str(&format!(
        "<script>const TOKEN='{tok}';function toggle(btn,kind,cls){{btn.classList.toggle('on');\
         fetch('/label',{{method:'POST',headers:{{'Content-Type':'application/json'}},\
         body:JSON.stringify({{video_id:'{vid}',step:parseInt(btn.dataset.step),\
         kind:kind,cls:cls,on:btn.classList.contains('on'),token:TOKEN}})}});}}</script>",
        vid = video_id
    ));
    html.push_str("</body></html>");
    let out = reviews_dir.join(format!("{short}.html"));
    std::fs::write(&out, html).map_err(|e| e.to_string())?;
    Ok(out)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Read a full HTTP request: headers up to \r\n\r\n, then exactly
/// Content-Length bytes of body (a single fixed buffer would truncate large
/// or split POSTs). Capped at 1 MiB.
fn read_request(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 { break; }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 1_048_576 { break; }
        if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    if let Some(pos) = text.find("\r\n\r\n") {
        let headers = &text[..pos];
        let content_length: usize = headers
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
            })
            .unwrap_or(0);
        let mut have = buf.len().saturating_sub(pos + 4);
        while have < content_length && buf.len() <= 1_048_576 {
            let n = stream.read(&mut chunk)?;
            if n == 0 { break; }
            buf.extend_from_slice(&chunk[..n]);
            have += n;
        }
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// True when `candidate` resolves to a path under `root` (no traversal).
pub fn under(root: &Path, candidate: &Path) -> bool {
    let cand = candidate.canonicalize().unwrap_or_else(|_| candidate.to_path_buf());
    let root_c = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    cand.starts_with(root_c)
}

pub fn serve(reviews_dir: &Path, artifacts_root: &Path, ledger: &Ledger, port: u16) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    eprintln!("review server on http://127.0.0.1:{port}");
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let _ = handle(stream, reviews_dir, artifacts_root, ledger);
    }
    Ok(())
}

fn handle(
    mut stream: TcpStream, reviews_dir: &Path, artifacts_root: &Path, ledger: &Ledger,
) -> std::io::Result<()> {
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    let mut lines = req.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    // strip query
    let path = raw_path.split('?').next().unwrap_or("/").to_string();

    let (status, ctype, body_out): (&str, &str, Vec<u8>) = match (method, path.as_str()) {
        ("GET", "/health") => ("200 OK", "application/json", b"{\"ok\":true}".to_vec()),
        ("POST", "/label") => {
            let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
            match record_label(body, ledger, reviews_dir) {
                Ok(()) => ("200 OK", "application/json", b"{\"ok\":true}".to_vec()),
                Err(e) => (
                    "403 Forbidden",
                    "application/json",
                    format!("{{\"error\":\"{}\"}}", e.replace('"', "'")).into_bytes(),
                ),
            }
        }
        ("GET", p) if p.starts_with("/frame/") => {
            let digest = &p["/frame/".len()..];
            match frame_file(artifacts_root, digest) {
                Some(file) => {
                    let bytes = std::fs::read(&file).unwrap_or_default();
                    ("200 OK", "image/jpeg", bytes)
                }
                None => ("404 Not Found", "text/plain", b"frame not found".to_vec()),
            }
        }
        ("GET", p) if p.ends_with(".html") => {
            let name = p.trim_start_matches('/');
            let cand = reviews_dir.join(name);
            if under(reviews_dir, &cand) {
                match std::fs::read(&cand) {
                    Ok(b) => ("200 OK", "text/html; charset=utf-8", b),
                    Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
                }
            } else {
                ("403 Forbidden", "text/plain", b"forbidden".to_vec())
            }
        }
        ("GET", _) => {
            let mut links = String::from("<h2>review queue</h2><ul>");
            if let Ok(entries) = std::fs::read_dir(reviews_dir) {
                for e in entries.flatten() {
                    if e.path().extension().map(|x| x == "html").unwrap_or(false) {
                        let name = e.file_name().to_string_lossy().to_string();
                        links.push_str(&format!("<li><a href=\"/{name}\">{name}</a></li>"));
                    }
                }
            }
            links.push_str("</ul>");
            ("200 OK", "text/html; charset=utf-8", links.into_bytes())
        }
        _ => ("405 Method Not Allowed", "text/plain", b"method not allowed".to_vec()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_out.len()
    )?;
    stream.write_all(&body_out)?;
    stream.flush()
}

/// Resolve a frame digest inside the artifacts frame tree, refusing escapes.
fn frame_file(artifacts_root: &Path, digest: &str) -> Option<PathBuf> {
    if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let cand = artifacts_root.join("frame").join(&digest[..2]).join(digest);
    if under(artifacts_root, &cand) && cand.exists() {
        Some(cand)
    } else {
        None
    }
}

fn record_label(body: &str, ledger: &Ledger, reviews_dir: &Path) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let tok = v["token"].as_str().unwrap_or("");
    let expected = token(reviews_dir);
    if tok != expected || tok.is_empty() {
        return Err("bad or missing token".into());
    }
    let video_id = v["video_id"].as_str().ok_or("video_id required")?;
    // Reject labels for videos that are not in the ledger: junk rows would
    // otherwise pollute every export.
    if ledger.video(video_id).map_err(|e| e.to_string())?.is_none() {
        return Err("unknown video_id".into());
    }
    let kind = v["kind"].as_str().ok_or("kind required")?;
    let class = v["class"].as_str().ok_or("class required")?;
    if !vocab::is_valid(kind, class) {
        return Err("class outside controlled vocabulary".into());
    }
    let step = v["step"].as_i64().unwrap_or(-1);
    let on = v["on"].as_bool().unwrap_or(true);
    if on {
        ledger.delete_human_label(video_id, step, kind, class).map_err(|e| e.to_string())?;
        ledger.add_label(&Label {
            id: 0,
            video_id: video_id.to_string(),
            segment_index: step,
            t_start: None,
            t_end: None,
            kind: kind.to_string(),
            class: class.to_string(),
            confidence: 1.0,
            source: "human".into(),
            reviewer: Some("review-page".into()),
            bbox: None,
            narration: None,
            frame_path: None,
        }).map_err(|e| e.to_string())?;
    } else {
        ledger.delete_human_label(video_id, step, kind, class).map_err(|e| e.to_string())?;
    }
    Ok(())
}