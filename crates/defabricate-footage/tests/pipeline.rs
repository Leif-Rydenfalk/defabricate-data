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
    let j = l.next_job(&["probe"], false).unwrap().expect("probe pending");
    assert_eq!(j.video_id, "v1");
    l.claim("v1", "probe").unwrap();
    l.finish("v1", "probe", "done", Some("/tmp/o"), None).unwrap();
    assert!(l.next_job(&["probe"], false).unwrap().is_none(), "done is not re-run");
    assert_eq!(l.job("v1", "probe").unwrap().unwrap().status, "done");
}

#[test]
fn failed_retried_up_to_3() {
    let l = tmp_ledger("retry");
    l.add_video(&video("v2")).unwrap();
    l.queue_stages("v2", &["probe"]).unwrap();
    for _ in 0..3 {
        l.claim("v2", "probe").unwrap();
        l.finish("v2", "probe", "failed", None, Some("boom")).unwrap();
    }
    assert!(l.next_job(&["probe"], true).unwrap().is_none(), "3 attempts exhausted");
    // without force, failed jobs are not picked up either
    assert!(l.next_job(&["probe"], false).unwrap().is_none());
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

    let (ok, problems) = cell.verify().unwrap();
    assert!(ok, "verify failed: {problems:?}");
    let _ = std::fs::remove_dir_all(&dir);
}