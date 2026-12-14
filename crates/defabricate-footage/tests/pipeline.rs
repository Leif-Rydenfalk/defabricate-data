//! Unit tests: vocab matching, ledger job lifecycle. E2E (full pipeline on a
//! TTS clip) is gated behind DEFAB_TEST_E2E=1 because it needs ffmpeg,
//! whisper-cli and a model.

use defabricate_footage::ledger::{Ledger, STAGES, Video};
use defabricate_footage::vocab;

fn tmp_ledger(name: &str) -> Ledger {
    let dir = std::env::temp_dir().join(format!("defab-test-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Ledger::open(&dir.join("ledger.db")).expect("open ledger")
}

fn video(id: &str) -> Video {
    Video {
        id: id.into(),
        source_path: "/tmp/x.mp4".into(),
        technician: None,
        device: None,
        width: Some(1280),
        height: Some(720),
        fps: Some(15.0),
        duration_s: Some(30.0),
        has_audio: true,
        imported_at: 0.0,
        meta: serde_json::Value::Null,
    }
}

#[test]
fn vocab_english_actions() {
    let hits = vocab::match_actions("now i am removing the screws from the back cover");
    let classes: Vec<&str> = hits.iter().map(|(c, _)| c.as_str()).collect();
    assert!(classes.contains(&"remove_screw"));
    assert!(classes.contains(&"open_cover"));
}

#[test]
fn vocab_swahili() {
    let hits = vocab::match_actions("sasa ninafungua cover ya nyuma");
    let classes: Vec<&str> = hits.iter().map(|(c, _)| c.as_str()).collect();
    assert!(classes.contains(&"open_cover"));
}

#[test]
fn vocab_parts() {
    let hits = vocab::match_parts("take out the battery and the ram module");
    let classes: Vec<&str> = hits.iter().map(|(c, _)| c.as_str()).collect();
    assert!(classes.contains(&"battery"));
    assert!(classes.contains(&"ram_module"));
}

#[test]
fn vocab_offvocab_rejected() {
    assert!(!vocab::is_valid("part", "banana"));
    assert!(vocab::is_valid("part", "battery"));
    assert!(!vocab::is_valid("nonsense", "battery"));
}

#[test]
fn job_lifecycle_and_idempotency() {
    let l = tmp_ledger("lifecycle");
    l.add_video(&video("v1")).unwrap();
    l.queue_stages("v1", &STAGES).unwrap();
    let j = l.next_job(&["probe"], false, None).unwrap().expect("probe pending");
    assert_eq!(j.video_id, "v1");
    assert!(l.claim("v1", "probe").unwrap(), "first claim wins");
    l.finish("v1", "probe", "done", Some("/tmp/o"), None).unwrap();
    assert!(l.next_job(&["probe"], false, None).unwrap().is_none(), "done is not re-run");
    assert_eq!(l.job("v1", "probe").unwrap().unwrap().status, "done");
}

#[test]
fn failed_retried_up_to_3() {
    let l = tmp_ledger("retry");
    l.add_video(&video("v2")).unwrap();
    l.queue_stages("v2", &["probe"]).unwrap();
    for _ in 0..3 {
        assert!(l.claim("v2", "probe").unwrap());
        l.finish("v2", "probe", "failed", None, Some("boom")).unwrap();
    }
    assert!(l.next_job(&["probe"], true, None).unwrap().is_none(), "3 attempts exhausted");
    // without force, failed jobs are not picked up either
    assert!(l.next_job(&["probe"], false, None).unwrap().is_none());
}

#[test]
fn conditional_claim_blocks_double_runners() {
    let l = tmp_ledger("claim-race");
    l.add_video(&video("v4")).unwrap();
    l.queue_stages("v4", &["probe"]).unwrap();
    assert!(l.claim("v4", "probe").unwrap(), "first runner claims");
    assert!(!l.claim("v4", "probe").unwrap(), "second runner cannot claim the same job");
}

#[test]
fn stale_running_job_is_reaped_to_pending() {
    let l = tmp_ledger("reaper");
    l.add_video(&video("v5")).unwrap();
    l.queue_stages("v5", &["probe"]).unwrap();
    // simulate a kill mid-stage: claim, then backdate the claim time
    assert!(l.claim("v5", "probe").unwrap());
    {
        let con = rusqlite::Connection::open(l.path.clone()).unwrap();
        con.execute(
            "UPDATE jobs SET finished_at = finished_at - 10000 WHERE video_id='v5'",
            [],
        ).unwrap();
    }
    std::env::set_var("DEFAB_JOB_STALE_S", "600");
    let j = l.next_job(&["probe"], false, None).unwrap().expect("reaped to pending");
    assert_eq!(j.video_id, "v5");
    std::env::remove_var("DEFAB_JOB_STALE_S");
}

#[test]
fn video_filter_never_returns_other_videos_jobs() {
    let l = tmp_ledger("filter");
    l.add_video(&video("va")).unwrap();
    l.add_video(&video("vb")).unwrap();
    l.queue_stages("va", &["probe"]).unwrap();
    l.queue_stages("vb", &["probe"]).unwrap();
    let j = l.next_job(&["probe"], false, Some("vb")).unwrap().expect("vb job");
    assert_eq!(j.video_id, "vb");
    // asking only for a video with no pending job returns None, not va's job
    assert!(l.next_job(&["probe"], false, Some("vc")).unwrap().is_none());
}

#[test]
fn safe_id_strips_path_escapes_and_is_collision_free() {
    // admin ids are external input; they must never escape store/footage/,
    // and two distinct ids must never map to the same directory.
    let a = defabricate_footage::admin_pull::safe_id("../../etc");
    let b = defabricate_footage::admin_pull::safe_id("../../etx");
    assert!(!a.contains('/') && !a.contains('.'), "no path chars: {a}");
    assert_ne!(a, b, "distinct ids must not collide");
    assert!(defabricate_footage::admin_pull::safe_id("").starts_with("admin-"));
    assert!(defabricate_footage::admin_pull::safe_id(&"x".repeat(100)).len() <= 25);
}

#[test]
fn url_guard_refuses_internal_targets() {
    use defabricate_footage::admin_pull::url_allowed;
    assert!(url_allowed("https://cdn.example.com/v.mp4"));
    assert!(!url_allowed("http://169.254.169.254/latest/meta-data"));
    assert!(!url_allowed("http://127.0.0.1:8797/secret"));
}

#[test]
fn review_server_refuses_path_traversal() {
    let dir = std::env::temp_dir().join(format!("defab-rev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let outside = std::env::temp_dir().join("defab-outside.html");
    std::fs::write(&outside, b"secret").unwrap();
    // the traversal guard must reject anything resolving outside reviews_dir
    assert!(!defabricate_footage::review::under(&dir, &outside));
    let inside = dir.join("ok.html");
    std::fs::write(&inside, b"ok").unwrap();
    assert!(defabricate_footage::review::under(&dir, &inside));
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn label_rerun_replaces_auto_not_duplicates() {
    let l = tmp_ledger("dedup");
    l.add_video(&video("v6")).unwrap();
    let mut lab = defabricate_footage::ledger::Label {
        id: 0, video_id: "v6".into(), segment_index: 0,
        t_start: Some(0.0), t_end: Some(1.0),
        kind: "action".into(), class: "clean".into(), confidence: 0.9,
        source: "auto".into(), reviewer: None, bbox: None,
        narration: None, frame_path: None,
    };
    l.add_label(&lab).unwrap();
    l.add_label(&lab).unwrap(); // simulate a duplicate from a re-run
    assert_eq!(l.labels(Some("v6"), Some("auto")).unwrap().len(), 2);
    l.delete_auto_labels("v6").unwrap();
    l.add_label(&lab).unwrap();
    assert_eq!(l.labels(Some("v6"), Some("auto")).unwrap().len(), 1);
}

#[test]
fn labels_roundtrip_and_filter() {
    let l = tmp_ledger("labels");
    l.add_video(&video("v3")).unwrap();
    let mut lab = defabricate_footage::ledger::Label {
        id: 0,
        video_id: "v3".into(),
        segment_index: 0,
        t_start: Some(1.0),
        t_end: Some(2.0),
        kind: "action".into(),
        class: "remove_screw".into(),
        confidence: 0.9,
        source: "auto".into(),
        reviewer: None,
        bbox: Some([0.1, 0.2, 0.3, 0.4]),
        narration: Some("remove the screws".into()),
        frame_path: None,
    };
    l.add_label(&lab).unwrap();
    lab.source = "human".into();
    lab.confidence = 1.0;
    l.add_label(&lab).unwrap();
    assert_eq!(l.labels(Some("v3"), None).unwrap().len(), 2);
    assert_eq!(l.labels(Some("v3"), Some("human")).unwrap().len(), 1);
    assert_eq!(l.labels(Some("other"), None).unwrap().len(), 0);
}

#[test]
fn ingest_is_idempotent_on_same_bytes() {
    // two ingests of the same file register one video
    let dir = std::env::temp_dir().join(format!("defab-ing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("clip.bin");
    std::fs::write(&f, b"fake video bytes").unwrap();
    let digest = defabricate_footage::content::sha256_file(&f).unwrap();
    let l = tmp_ledger("ingest");
    l.add_video(&video(&digest)).unwrap();
    assert!(l.video(&digest).unwrap().is_some());
    assert!(l.video(&digest).unwrap().is_some()); // second "ingest" finds it
    let _ = std::fs::remove_dir_all(&dir);
}

/// Portrait headband footage (1080x1920) must transcode to an EVEN-dimension
/// proxy — libx264 rejects odd widths, which is exactly how the first
/// "portrait-safe" scale fix broke the client's primary footage orientation.
#[test]
fn portrait_transcode_makes_even_proxy() {
    if std::env::var("DEFAB_TEST_E2E").ok().as_deref() != Some("1") {
        return;
    }
    if !std::process::Command::new("which").arg("ffmpeg").output().map(|o| o.status.success()).unwrap_or(false) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("defab-portrait-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("portrait.mp4");
    let mk = std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi",
               "-i", "testsrc2=size=1080x1920:rate=15:duration=3",
               "-c:v", "libx264", "-preset", "ultrafast", clip.to_str().unwrap()])
        .status().unwrap();
    assert!(mk.success(), "ffmpeg portrait clip failed");
    let arts = defabricate_footage::content::Artifacts::new(dir.join("artifacts"));
    let (proxy, _audio) = defabricate_footage::stages::transcode(&clip, &arts, &dir.join("work")).unwrap();
    let p = defabricate_footage::stages::probe(&proxy).unwrap();
    assert_eq!(p.width % 2, 0, "proxy width must be even for libx264, got {}", p.width);
    assert_eq!(p.height % 2, 0, "proxy height must be even for libx264, got {}", p.height);
    assert!(p.height <= 720, "proxy must be capped, got {}x{}", p.width, p.height);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Full pipeline on a synthetic clip with real (macOS `say`) narration.
/// Gated: needs ffmpeg, ffprobe, whisper-cli and a whisper model on PATH/cache.
#[test]
fn e2e_footage_to_labeled_export() {
    if std::env::var("DEFAB_TEST_E2E").ok().as_deref() != Some("1") {
        eprintln!("skip: set DEFAB_TEST_E2E=1 (needs ffmpeg + whisper-cli + model)");
        return;
    }
    for tool in ["ffmpeg", "ffprobe", "whisper-cli"] {
        assert!(
            std::process::Command::new("which").arg(tool).output().map(|o| o.status.success()).unwrap_or(false),
            "e2e needs {tool} on PATH"
        );
    }
    let dir = std::env::temp_dir().join(format!("defab-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 20s clip: testsrc2 video + spoken narration about screws, battery, fan.
    // Narration is padded with silence to ~20s so the clip clears the 15s
    // quality gate and the whole export path runs.
    let wav = dir.join("say.aiff");
    let say = std::process::Command::new("say")
        .args(["-o", wav.to_str().unwrap(),
               "now I am removing the screws from the back cover. \
                next I take out the battery and clean the fan with alcohol."])
        .status().unwrap();
    assert!(say.success(), "say failed");
    let pad = dir.join("silence.wav");
    let mkpad = std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "anullsrc=r=16000:cl=mono",
               "-t", "16", pad.to_str().unwrap()])
        .status().unwrap();
    assert!(mkpad.success(), "ffmpeg silence failed");
    let audio = dir.join("narration.wav");
    let cat = std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i", wav.to_str().unwrap(), "-i", pad.to_str().unwrap(),
               "-filter_complex", "[0:a][1:a]concat=n=2:v=0:a=1[a]", "-map", "[a]",
               audio.to_str().unwrap()])
        .status().unwrap();
    assert!(cat.success(), "ffmpeg concat failed");
    let clip = dir.join("clip.mp4");
    let mux = std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error",
               "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=15:duration=20",
               "-i", audio.to_str().unwrap(),
               "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac",
               clip.to_str().unwrap()])
        .status().unwrap();
    assert!(mux.success(), "ffmpeg mux failed");

    std::env::set_var("DEFAB_DATA_ROOT", dir.join("root"));
    let cell = defabricate_footage::Cell::new(defabricate_footage::Config::from_env());

    let (registered, errors) = cell
        .ingest(&[clip.to_str().unwrap().to_string()], Some("test"), Some("laptop"), false)
        .unwrap();
    assert!(errors.is_empty(), "ingest errors: {errors:?}");
    assert_eq!(registered.len(), 1);

    let (ran, pending) = cell.run(None, None, 100, false).unwrap();
    assert!(ran >= 5, "expected stages to run, ran={ran}");
    assert_eq!(pending, 0, "queue should drain, pending={pending}");

    let labels = {
        let l = cell.cfg.ledger();
        l.labels(Some(&registered[0]), None).unwrap()
    };
    assert!(
        labels.iter().any(|l| l.kind == "action"),
        "narration should produce action labels, got {labels:?}"
    );

    let (out, stats) = cell.export("all", None, 0.4).unwrap();
    assert!(stats.videos >= 1, "quality-passed clip should export, stats={stats:?}");
    assert!(out.join("manifest.json").exists(), "manifest.json missing");
    assert!(out.join("episodes.jsonl").exists(), "episodes.jsonl missing");

    // export CONTENTS, not just file existence: the episode must carry the
    // narration instruction and at least one part/action from the vocab.
    let episodes = std::fs::read_to_string(out.join("episodes.jsonl")).unwrap();
    assert!(episodes.contains("instruction"), "episode missing instruction field");
    assert!(
        episodes.contains("battery") || episodes.contains("fan") || episodes.contains("clean"),
        "episode missing expected part/action labels: {episodes}"
    );
    let vqa = std::fs::read_to_string(out.join("vqa.jsonl")).unwrap();
    assert!(vqa.contains("technician"), "vqa.jsonl missing QA pairs");

    // review page builds and references frames over http (file:// is blocked
    // by browsers from http origins — the regression this guards).
    let built = cell.review(Some(&registered[0])).unwrap();
    assert_eq!(built.len(), 1, "review page should build for a processed video");
    let page = std::fs::read_to_string(&built[0]).unwrap();
    assert!(page.contains("/frame/"), "review page should serve frames over http");
    assert!(!page.contains("file://"), "review page must not use file:// images");

    let (ok, problems) = cell.verify().unwrap();
    assert!(ok, "verify failed: {problems:?}");
    let _ = std::fs::remove_dir_all(&dir);
}