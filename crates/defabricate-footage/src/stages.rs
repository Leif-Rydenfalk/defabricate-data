//! The processing stages: probe, transcode, transcribe, segment, frames,
//! quality. All of them shell out to ffmpeg / whisper.cpp — the same tools the
//! rest of the fleet uses — and return content-addressed artifact paths.

use crate::content::Artifacts;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

fn ffmpeg() -> String { std::env::var("DEFAB_FFMPEG").unwrap_or_else(|_| "ffmpeg".into()) }
fn ffprobe() -> String { std::env::var("DEFAB_FFPROBE").unwrap_or_else(|_| "ffprobe".into()) }
fn whisper_cli() -> String {
    std::env::var("DEFAB_WHISPER").unwrap_or_else(|_| {
        if Path::new("/opt/homebrew/bin/whisper-cli").exists() {
            "/opt/homebrew/bin/whisper-cli".into()
        } else {
            "whisper-cli".into()
        }
    })
}

fn run(cmd: &mut Command) -> Result<std::process::Output, String> {
    run_with_timeout(cmd, env_timeout("DEFAB_FFMPEG_TIMEOUT_S", 1800))
}

/// The proxy must cap BOTH dimensions: headband footage is often portrait
/// (1080x1920), and a width-only cap would leave it 1080x1920 — no saving.
/// `force_divisible_by=2` keeps both output dims even so libx264 never rejects
/// the proxy (a 1080x1920 portrait caps to 404x720, an even width).
const PROXY_SCALE: &str =
    "scale='min(1280,iw)':'min(720,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,fps=15";

fn env_timeout(key: &str, default: u64) -> std::time::Duration {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse().ok())
        .map(std::time::Duration::from_secs)
        .unwrap_or(std::time::Duration::from_secs(default))
}

/// Run to completion with a hard deadline: a hung ffmpeg/whisper on corrupt
/// input must never block the whole queue. stdout/stderr are captured (callers
/// parse them); on timeout the child is killed and the stage fails, and the
/// ledger retries it like any other failure.
fn run_with_timeout(cmd: &mut Command, timeout: std::time::Duration) -> Result<std::process::Output, String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn failed: {e}"))?;
    let mut out_pipe = child.stdout.take().ok_or("no stdout pipe")?;
    let mut err_pipe = child.stderr.take().ok_or("no stderr pipe")?;
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out_pipe.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        b
    });
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(format!("timeout after {}s", timeout.as_secs()));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    if status.success() {
        Ok(std::process::Output { status, stdout, stderr })
    } else {
        let tail: String = String::from_utf8_lossy(&stderr).chars().rev().take(600).collect();
        Err(format!("exit {status}: {}", tail.chars().rev().collect::<String>()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_s: f64,
    pub has_audio: bool,
}

pub fn probe(path: &Path) -> Result<Probe, String> {
    let out = run(Command::new(ffprobe()).args([
        "-v", "error", "-print_format", "json", "-show_format", "-show_streams",
        &path.to_string_lossy(),
    ]))?;
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe json: {e}"))?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams.iter().find(|s| s["codec_type"] == "video");
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");
    let fps = video
        .and_then(|s| s["avg_frame_rate"].as_str())
        .and_then(|r| {
            let mut it = r.split('/');
            let n: f64 = it.next()?.parse().ok()?;
            let d: f64 = it.next().unwrap_or("1").parse().ok()?;
            if d > 0.0 { Some(n / d) } else { None }
        })
        .unwrap_or(0.0);
    Ok(Probe {
        width: video.and_then(|s| s["width"].as_u64()).unwrap_or(0) as u32,
        height: video.and_then(|s| s["height"].as_u64()).unwrap_or(0) as u32,
        fps: (fps * 1000.0).round() / 1000.0,
        duration_s: v["format"]["duration"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0),
        has_audio: audio.is_some(),
    })
}

/// One normalizing pass: 720p/15fps proxy + 16 kHz mono wav. Everything
/// downstream reads only these. The transcode timeout scales with input
/// duration (hours of footage must not hit a fixed 30-min ceiling).
/// Audio is optional: a video-only source (or one whose audio stream fails)
/// yields `None` for audio instead of failing the whole transcode — the
/// quality gate then marks the clip `no_audio` and export skips it.
pub fn transcode(
    source: &Path, arts: &Artifacts, work: &Path,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    fs_create_all(work)?;
    let p = probe(source)?;
    let duration = p.duration_s;
    let timeout = match std::env::var("DEFAB_FFMPEG_TIMEOUT_S").ok().and_then(|s| s.parse().ok()) {
        Some(secs) => std::time::Duration::from_secs(secs),
        None => std::time::Duration::from_secs((1800.0 + duration.max(0.0) * 2.0) as u64),
    };
    let proxy_tmp = work.join("proxy.mp4");
    run_with_timeout(
        Command::new(ffmpeg()).args([
            "-y", "-v", "error", "-i", &source.to_string_lossy(),
            "-vf", PROXY_SCALE,
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-an",
            &proxy_tmp.to_string_lossy(),
        ]),
        timeout,
    )?;
    let (_, proxy) = arts.put(&proxy_tmp, "proxy").map_err(|e| e.to_string())?;
    if !p.has_audio {
        return Ok((proxy, None));
    }
    let audio_tmp = work.join("audio.wav");
    match run_with_timeout(
        Command::new(ffmpeg()).args([
            "-y", "-v", "error", "-i", &source.to_string_lossy(),
            "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le",
            &audio_tmp.to_string_lossy(),
        ]),
        timeout,
    ) {
        Ok(_) => {
            let (_, audio) = arts.put(&audio_tmp, "audio").map_err(|e| e.to_string())?;
            Ok((proxy, Some(audio)))
        }
        Err(e) => {
            // declared audio but extraction failed: continue without it
            eprintln!("audio extraction failed ({e}); continuing video-only");
            Ok((proxy, None))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub text: String,
    pub t_start: f64,
    pub t_end: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcript {
    pub model: String,
    pub language: Option<String>,
    pub segments: Vec<TranscriptSegment>,
}

pub fn whisper_model() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("DEFAB_WHISPER_MODEL") {
        let p = PathBuf::from(shellexpand(&p));
        if p.exists() { return Ok(p); }
    }
    let cache = dirs_home()?.join(".cache/whisper");
    for name in ["ggml-small.bin", "ggml-base.bin", "ggml-tiny.bin"] {
        let p = cache.join(name);
        if p.exists() { return Ok(p); }
    }
    Err("no whisper model; set DEFAB_WHISPER_MODEL or put ggml-small.bin in ~/.cache/whisper".into())
}

pub fn transcribe(audio: &Path, arts: &Artifacts) -> Result<(PathBuf, Transcript), String> {
    let model = whisper_model()?;
    let tmp = std::env::temp_dir().join(format!("defab-tr-{}", std::process::id()));
    fs_create_all(&tmp)?;
    let prefix = tmp.join("t");
    run_with_timeout(
        Command::new(whisper_cli()).args([
            "-m", &model.to_string_lossy(), "-f", &audio.to_string_lossy(),
            "-ojf", "-of", &prefix.to_string_lossy(), "-nt",
        ]),
        env_timeout("DEFAB_WHISPER_TIMEOUT_S", 3600),
    )?;
    let raw: serde_json::Value = serde_json::from_slice(
        &std::fs::read(tmp.join("t.json")).map_err(|e| format!("read transcript: {e}"))?,
    ).map_err(|e| format!("transcript json: {e}"))?;
    let _ = std::fs::remove_dir_all(&tmp);
    let mut segments = Vec::new();
    if let Some(arr) = raw["transcription"].as_array() {
        for s in arr {
            // whisper.cpp emits numeric ms in `offsets`, and "HH:MM:SS,mmm"
            // strings in `timestamps`; use the numeric offsets.
            let from_ms = s["offsets"]["from"].as_f64().unwrap_or(0.0);
            let to_ms = s["offsets"]["to"].as_f64().unwrap_or(0.0);
            segments.push(TranscriptSegment {
                text: s["text"].as_str().unwrap_or("").trim().to_string(),
                t_start: (from_ms / 1000.0 * 1000.0).round() / 1000.0,
                t_end: (to_ms / 1000.0 * 1000.0).round() / 1000.0,
            });
        }
    }
    let t = Transcript {
        model: model.file_name().unwrap().to_string_lossy().to_string(),
        language: raw["result"]["language"].as_str().map(|s| s.to_string()),
        segments,
    };
    let data = serde_json::to_vec_pretty(&t).unwrap();
    let (_, dest) = arts.write_bytes("transcript", &data).map_err(|e| e.to_string())?;
    Ok((dest, t))
}

pub const SCENE_THRESHOLD: f64 = 0.30;
pub const MERGE_GAP_S: f64 = 2.0;
pub const PAUSE_GAP_S: f64 = 2.5;

pub fn shot_changes(proxy: &Path) -> Vec<f64> {
    let Ok(out) = run(Command::new(ffmpeg()).args([
        "-i", &proxy.to_string_lossy(),
        "-vf", &format!("select='gt(scene,{SCENE_THRESHOLD})',showinfo"),
        "-f", "null", "-",
    ])) else { return Vec::new() };
    let mut times = Vec::new();
    for line in String::from_utf8_lossy(&out.stderr).lines() {
        if let Some(idx) = line.find("pts_time:") {
            let rest = &line[idx + 9..];
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(t) = num.parse::<f64>() { times.push(t); }
        }
    }
    times
}

pub fn narration_boundaries(segments: &[TranscriptSegment]) -> Vec<f64> {
    let mut bounds = Vec::new();
    for w in segments.windows(2) {
        let gap = w[1].t_start - w[0].t_end;
        if gap >= PAUSE_GAP_S {
            bounds.push((w[0].t_end + w[1].t_start) / 2.0);
        }
    }
    bounds
}

pub fn merge_bounds(mut bounds: Vec<f64>, duration: f64) -> Vec<f64> {
    bounds.retain(|t| *t > 1.0 && *t < (duration - 1.0).max(1.0));
    bounds.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut out: Vec<f64> = Vec::new();
    for t in bounds {
        if out.last().map(|l: &f64| t - l < MERGE_GAP_S).unwrap_or(false) { continue; }
        out.push((t * 1000.0).round() / 1000.0);
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub t_start: f64,
    pub t_end: f64,
}

pub fn segment(proxy: &Path, transcript: &Transcript, duration: f64, arts: &Artifacts) -> (PathBuf, Vec<Step>) {
    let mut bounds = shot_changes(proxy);
    bounds.extend(narration_boundaries(&transcript.segments));
    let bounds = merge_bounds(bounds, duration);
    let mut steps = Vec::new();
    let mut start = 0.0f64;
    let mut ends = bounds.clone();
    ends.push((duration * 1000.0).round() / 1000.0);
    for end in ends {
        if end - start >= 1.0 {
            steps.push(Step { t_start: start, t_end: end });
        }
        start = end;
    }
    if steps.is_empty() && duration > 0.0 {
        steps.push(Step { t_start: 0.0, t_end: (duration * 1000.0).round() / 1000.0 });
    }
    let data = serde_json::to_vec_pretty(&steps).unwrap();
    let (_, dest) = arts.write_bytes("segments", &data).expect("write segments");
    (dest, steps)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub step_index: usize,
    pub t: f64,
    pub path: String,
    pub digest: String,
}

pub fn frames_for_video(proxy: &Path, steps: &[Step], arts: &Artifacts) -> Vec<Frame> {
    let mut frames = Vec::new();
    let tmp = std::env::temp_dir().join(format!("defab-fr-{}", std::process::id()));
    let _ = fs_create_all(&tmp);
    for (i, step) in steps.iter().enumerate() {
        let dur = step.t_end - step.t_start;
        let mut ts = vec![step.t_start + dur / 2.0];
        if dur > 4.0 {
            ts = vec![step.t_start + 0.5, step.t_start + dur / 2.0, step.t_end - 0.5];
        }
        for (j, t) in ts.iter().enumerate() {
            let raw = tmp.join(format!("f_{i:04}_{j}.jpg"));
            let ok = run_with_timeout(
                Command::new(ffmpeg()).args([
                    "-y", "-v", "error", "-ss", &format!("{t:.3}"),
                    "-i", &proxy.to_string_lossy(), "-frames:v", "1", "-q:v", "3",
                    &raw.to_string_lossy(),
                ]),
                env_timeout("DEFAB_FRAME_TIMEOUT_S", 60),
            )
            .map(|_o| raw.exists())
            .unwrap_or(false);
            if ok {
                if let Ok((digest, path)) = arts.put(&raw, "frame") {
                    frames.push(Frame {
                        step_index: i,
                        t: (*t * 1000.0).round() / 1000.0,
                        path: path.to_string_lossy().to_string(),
                        digest,
                    });
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    frames
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityReport {
    pub pass: bool,
    pub reasons: Vec<String>,
}

pub const MIN_DURATION_S: f64 = 15.0;
pub const MIN_SHORT_SIDE: u32 = 480;
pub const MIN_MEAN_VOLUME_DB: f64 = -40.0;
pub const MAX_FREEZE_S: f64 = 20.0;
pub const MAX_BLACK_S: f64 = 10.0;

pub fn quality(proxy: &Path, audio: Option<&Path>, p: &Probe) -> QualityReport {
    let mut reasons = Vec::new();
    if p.duration_s < MIN_DURATION_S {
        reasons.push(format!("too_short:{}s", p.duration_s));
    }
    if p.width.min(p.height) < MIN_SHORT_SIDE {
        reasons.push(format!("low_res:{}x{}", p.width, p.height));
    }
    if !p.has_audio {
        reasons.push("no_audio".into());
    }
    if let Some(a) = audio {
        if let Ok(out) = run(Command::new(ffmpeg()).args([
            "-i", &a.to_string_lossy(), "-af", "volumedetect", "-f", "null", "-",
        ])) {
            let err = String::from_utf8_lossy(&out.stderr).to_string();
            let mean = err
                .lines()
                .find_map(|l| l.split("mean_volume:").nth(1))
                .and_then(|s| s.split("dB").next())
                .and_then(|s| s.trim().parse::<f64>().ok());
            match mean {
                None => reasons.push("silent_or_quiet:none".into()),
                Some(m) if m < MIN_MEAN_VOLUME_DB => {
                    reasons.push(format!("silent_or_quiet:{m}"))
                }
                _ => {}
            }
        }
    }
    if let Ok(out) = run(Command::new(ffmpeg()).args([
        "-i", &proxy.to_string_lossy(),
        "-vf", &format!(
            "freeze_detect=noise=0.1:duration={MAX_FREEZE_S},blackdetect=d={MAX_BLACK_S}"
        ),
        "-f", "null", "-",
    ])) {
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        if err.contains("freeze_start") || err.contains("lavfi.freeze") {
            reasons.push("frozen_stretch".into());
        }
        if err.contains("black_start") {
            reasons.push("black_stretch".into());
        }
    }
    QualityReport { pass: reasons.is_empty(), reasons }
}

fn fs_create_all(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("mkdir {}: {e}", p.display()))
}

fn dirs_home() -> Result<PathBuf, String> {
    std::env::var("HOME").map(PathBuf::from).map_err(|_| "HOME not set".into())
}

fn shellexpand(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{home}/{rest}");
        }
    }
    s.to_string()
}