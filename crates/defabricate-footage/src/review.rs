//! review: the human half of labeling.
//!
//! build() writes a self-contained HTML page per video (frames + narration +
//! vocabulary buttons) into store/reviews/. serve() runs a tiny stdlib HTTP
//! server: a reviewer clicks classes, the page POSTs them back, and they land
//! in the ledger as source=human — which outranks auto on export.

use crate::ledger::{Label, Ledger};
use crate::stages::{Frame, Step, TranscriptSegment};
use crate::vocab;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

pub fn build(
    reviews_dir: &Path, video_id: &str, steps: &[Step],
    transcript_segments: &[TranscriptSegment], frames: &[Frame], ledger: &Ledger,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(reviews_dir).map_err(|e| e.to_string())?;
    let auto_labels = ledger.labels(Some(video_id), Some("auto")).unwrap_or_default();
    let mut html = String::new();
    html.push_str(&format!(
        "<!doctype html><html><head><meta charset=utf-8><title>review {}</title>\
         <style>body{{font-family:system-ui;margin:20px;background:#111;color:#eee}}\
         .step{{border:1px solid #333;border-radius:8px;margin:14px 0;padding:12px}}\
         .step img{{max-width:480px;display:block;margin:8px 0;border-radius:4px}}\
         .txt{{color:#9fd}}.auto{{color:#fa5;font-size:12px}}\
         button{{margin:2px;padding:4px 8px;background:#222;color:#eee;border:1px solid #444;\
         border-radius:4px;cursor:pointer}}button.on{{background:#2a5;border-color:#2a5}}\
         .narr{{color:#ccc;font-style:italic}}</style></head><body>",
        &video_id[..8.min(video_id.len())]
    ));
    html.push_str(&format!("<h2>{} — step review</h2>", &video_id[..8.min(video_id.len())]));
    html.push_str("<div id=steps>");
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
            .map(|f| format!(r#"<img src="file://{}" alt="t={}">"#, f.path, f.t))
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
        "<script>function toggle(btn,kind,cls){{btn.classList.toggle('on');\
         fetch('/label',{{method:'POST',headers:{{'Content-Type':'application/json'}},\
         body:JSON.stringify({{video_id:'{vid}',step:parseInt(btn.dataset.step),\
         kind:kind,cls:cls,on:btn.classList.contains('on')}})}});}}</script>",
        vid = video_id
    ));
    html.push_str("</body></html>");
    let out = reviews_dir.join(format!("{}.html", &video_id[..8.min(video_id.len())]));
    std::fs::write(&out, html).map_err(|e| e.to_string())?;
    Ok(out)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Tiny HTTP server for the review queue. GET / serves the index + pages,
/// POST /label records a human label. No framework, stdlib only.
pub fn serve(reviews_dir: &Path, ledger: &Ledger, port: u16) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    eprintln!("review server on http://127.0.0.1:{port}");
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let _ = handle(stream, reviews_dir, ledger);
    }
    Ok(())
}

fn handle(mut stream: TcpStream, reviews_dir: &Path, ledger: &Ledger) -> std::io::Result<()> {
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf)?;
    let req = String::from_utf8_lossy(&buf[..n]).to_string();
    let mut lines = req.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let headers: Vec<&str> = lines.take_while(|l| !l.is_empty()).map(|l| l).collect();
    let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();

    let (status, ctype, body_out): (&str, &str, Vec<u8>) = match (method, path) {
        ("GET", "/health") => ("200 OK", "application/json", b"{\"ok\":true}".to_vec()),
        ("POST", "/label") => {
            match record_label(&body, ledger) {
                Ok(()) => ("200 OK", "application/json", b"{\"ok\":true}".to_vec()),
                Err(e) => ("400 Bad Request", "application/json",
                           format!("{{\"error\":\"{}\"}}", e.replace('"', "'")).into_bytes()),
            }
        }
        ("GET", p) if p.ends_with(".html") => {
            let name = p.trim_start_matches('/');
            match std::fs::read(reviews_dir.join(name)) {
                Ok(b) => ("200 OK", "text/html; charset=utf-8", b),
                Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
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
    let _ = headers;
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_out.len()
    )?;
    stream.write_all(&body_out)?;
    stream.flush()
}

fn record_label(body: &str, ledger: &Ledger) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let video_id = v["video_id"].as_str().ok_or("video_id required")?;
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