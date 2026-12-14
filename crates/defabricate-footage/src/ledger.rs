//! SQLite ledger: every video and every stage job, idempotent and resumable.
//!
//! A video is a row keyed by the sha256 of its source bytes; each stage is a
//! job row keyed (video_id, stage) moving pending -> running -> done|failed|
//! skipped. Re-running a done job is a no-op. All state lives in one file so
//! the pipeline can be killed and restarted anywhere without losing work.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const STAGES: [&str; 7] = [
    "probe", "transcode", "transcribe", "segment", "frames", "quality", "label",
];

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS videos (
  id TEXT PRIMARY KEY,
  source_path TEXT,
  technician TEXT,
  device TEXT,
  width INTEGER, height INTEGER, fps REAL, duration_s REAL,
  has_audio INTEGER,
  imported_at REAL,
  meta TEXT
);
CREATE TABLE IF NOT EXISTS jobs (
  video_id TEXT,
  stage TEXT,
  status TEXT DEFAULT 'pending',
  attempts INTEGER DEFAULT 0,
  last_error TEXT,
  output_path TEXT,
  finished_at REAL,
  PRIMARY KEY (video_id, stage)
);
CREATE TABLE IF NOT EXISTS labels (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  video_id TEXT,
  segment_index INTEGER,
  t_start REAL, t_end REAL,
  kind TEXT,
  class TEXT,
  confidence REAL,
  source TEXT,
  reviewer TEXT,
  bbox TEXT,
  narration TEXT,
  frame_path TEXT,
  created_at REAL
);
CREATE INDEX IF NOT EXISTS idx_labels_video ON labels(video_id);
CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status);
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub source_path: String,
    pub technician: Option<String>,
    pub device: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub duration_s: Option<f64>,
    pub has_audio: bool,
    pub imported_at: f64,
    pub meta: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub video_id: String,
    pub stage: String,
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    pub id: i64,
    pub video_id: String,
    pub segment_index: i64,
    pub t_start: Option<f64>,
    pub t_end: Option<f64>,
    pub kind: String,
    pub class: String,
    pub confidence: f64,
    pub source: String,
    pub reviewer: Option<String>,
    pub bbox: Option<[f64; 4]>,
    pub narration: Option<String>,
    pub frame_path: Option<String>,
}

pub struct Ledger {
    pub path: PathBuf,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Ledger, String> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("mkdir: {e}"))?;
        }
        let con = Connection::open(path).map_err(|e| e.to_string())?;
        con.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        Ok(Ledger { path: path.to_path_buf() })
    }

    fn con(&self) -> rusqlite::Result<Connection> {
        let con = Connection::open(&self.path)?;
        con.execute_batch(SCHEMA)?;
        Ok(con)
    }

    pub fn add_video(&self, v: &Video) -> rusqlite::Result<()> {
        let con = self.con()?;
        con.execute(
            "INSERT OR REPLACE INTO videos (id, source_path, technician, device, width, height, \
             fps, duration_s, has_audio, imported_at, meta) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                v.id, v.source_path, v.technician, v.device, v.width, v.height, v.fps,
                v.duration_s, v.has_audio as i64, v.imported_at, v.meta.to_string()
            ],
        )?;
        Ok(())
    }

    pub fn queue_stages(&self, video_id: &str, stages: &[&str]) -> rusqlite::Result<()> {
        let con = self.con()?;
        for s in stages {
            con.execute(
                "INSERT OR IGNORE INTO jobs (video_id, stage, status) VALUES (?1,?2,'pending')",
                params![video_id, s],
            )?;
        }
        Ok(())
    }

    pub fn next_job(
        &self, stages: &[&str], force: bool, video: Option<&str>,
    ) -> rusqlite::Result<Option<Job>> {
        let con = self.con()?;
        // Reaper: a job left `running` by a killed process goes back to
        // pending, so `run` always resumes. Two wedges are covered:
        //   - finished_at IS NULL: written by pre-fix code (claim did not
        //     stamp a time then) — reap immediately;
        //   - finished_at older than DEFAB_JOB_STALE_S (default 5400s, which
        //     must exceed the longest stage timeout or long jobs get stolen).
        // claim() stamps finished_at, so fresh claims are never reaped.
        con.execute(
            "UPDATE jobs SET status='pending' WHERE status='running' \
             AND (finished_at IS NULL OR ?1 - finished_at > ?2)",
            params![now(), stale_running_s()],
        )?;
        // A job claimed by *this* runner is `running` with a fresh claim time;
        // to keep that from being reaped we stamp claim time into finished_at
        // on claim (see claim()). Here we only pick pending/failed.
        for stage in stages {
            let row = match video {
                Some(v) => con
                    .query_row(
                        "SELECT video_id, stage, status, attempts, last_error, output_path FROM jobs \
                         WHERE stage=?1 AND video_id=?2 \
                         AND (status='pending' OR (?3=1 AND status='failed' AND attempts<3)) \
                         ORDER BY rowid LIMIT 1",
                        params![stage, v, force as i64],
                        map_job,
                    )
                    .optional()?,
                None => con
                    .query_row(
                        "SELECT video_id, stage, status, attempts, last_error, output_path FROM jobs \
                         WHERE stage=?1 AND (status='pending' OR (?2=1 AND status='failed' AND attempts<3)) \
                         ORDER BY rowid LIMIT 1",
                        params![stage, force as i64],
                        map_job,
                    )
                    .optional()?,
            };
            if row.is_some() {
                return Ok(row);
            }
        }
        Ok(None)
    }

    pub fn claim(&self, video_id: &str, stage: &str) -> rusqlite::Result<bool> {
        let con = self.con()?;
        // Conditional claim: only a job that is still claimable (pending, or
        // failed within the attempt cap — surfaced by next_job(force)) can be
        // claimed, and the UPDATE flips it to running, so two concurrent
        // runners can never grab the same job.
        let n = con.execute(
            "UPDATE jobs SET status='running', attempts=attempts+1, finished_at=?3 \
             WHERE video_id=?1 AND stage=?2 \
             AND (status='pending' OR (status='failed' AND attempts<3))",
            params![video_id, stage, now()],
        )?;
        Ok(n > 0)
    }

    pub fn finish(
        &self, video_id: &str, stage: &str, status: &str,
        output_path: Option<&str>, error: Option<&str>,
    ) -> rusqlite::Result<()> {
        let con = self.con()?;
        // Guard: only a job still `running` (i.e. ours) can be finished, so a
        // late writer can never clobber a job another runner already closed.
        con.execute(
            "UPDATE jobs SET status=?3, output_path=?4, last_error=?5, finished_at=?6 \
             WHERE video_id=?1 AND stage=?2 AND status='running'",
            params![video_id, stage, status, output_path, error, now()],
        )?;
        Ok(())
    }

    pub fn job(&self, video_id: &str, stage: &str) -> rusqlite::Result<Option<Job>> {
        let con = self.con()?;
        con.query_row(
            "SELECT video_id, stage, status, attempts, last_error, output_path FROM jobs \
             WHERE video_id=?1 AND stage=?2",
            params![video_id, stage],
            |r| {
                Ok(Job {
                    video_id: r.get(0)?,
                    stage: r.get(1)?,
                    status: r.get(2)?,
                    attempts: r.get(3)?,
                    last_error: r.get(4)?,
                    output_path: r.get(5)?,
                })
            },
        )
        .optional()
    }

    pub fn videos(&self) -> rusqlite::Result<Vec<Video>> {
        let con = self.con()?;
        let mut st = con.prepare(
            "SELECT id, source_path, technician, device, width, height, fps, duration_s, \
             has_audio, imported_at, meta FROM videos ORDER BY imported_at",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Video {
                id: r.get(0)?,
                source_path: r.get(1)?,
                technician: r.get(2)?,
                device: r.get(3)?,
                width: r.get(4)?,
                height: r.get(5)?,
                fps: r.get(6)?,
                duration_s: r.get(7)?,
                has_audio: r.get::<_, i64>(8)? != 0,
                imported_at: r.get(9)?,
                meta: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
            })
        })?;
        rows.collect()
    }

    pub fn video(&self, id: &str) -> rusqlite::Result<Option<Video>> {
        Ok(self.videos()?.into_iter().find(|v| v.id == id))
    }

    pub fn add_label(&self, l: &Label) -> rusqlite::Result<()> {
        let con = self.con()?;
        con.execute(
            "INSERT INTO labels (video_id, segment_index, t_start, t_end, kind, class, \
             confidence, source, reviewer, bbox, narration, frame_path, created_at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                l.video_id, l.segment_index, l.t_start, l.t_end, l.kind, l.class,
                l.confidence, l.source, l.reviewer,
                l.bbox.map(|b| serde_json::to_string(&b).unwrap()),
                l.narration, l.frame_path, now()
            ],
        )?;
        Ok(())
    }

    pub fn delete_auto_labels(&self, video_id: &str) -> rusqlite::Result<()> {
        let con = self.con()?;
        con.execute(
            "DELETE FROM labels WHERE video_id=?1 AND source='auto'",
            params![video_id],
        )?;
        Ok(())
    }

    pub fn delete_human_label(&self, video_id: &str, segment_index: i64, kind: &str, class: &str)
        -> rusqlite::Result<()> {
        let con = self.con()?;
        con.execute(
            "DELETE FROM labels WHERE video_id=?1 AND segment_index=?2 AND kind=?3 AND class=?4 \
             AND source='human'",
            params![video_id, segment_index, kind, class],
        )?;
        Ok(())
    }

    pub fn labels(&self, video_id: Option<&str>, source: Option<&str>) -> rusqlite::Result<Vec<Label>> {
        let con = self.con()?;
        let mut st = con.prepare(
            "SELECT id, video_id, segment_index, t_start, t_end, kind, class, confidence, \
             source, reviewer, bbox, narration, frame_path FROM labels \
             ORDER BY video_id, t_start",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Label {
                id: r.get(0)?,
                video_id: r.get(1)?,
                segment_index: r.get(2)?,
                t_start: r.get(3)?,
                t_end: r.get(4)?,
                kind: r.get(5)?,
                class: r.get(6)?,
                confidence: r.get(7)?,
                source: r.get(8)?,
                reviewer: r.get(9)?,
                bbox: r
                    .get::<_, Option<String>>(10)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
                narration: r.get(11)?,
                frame_path: r.get(12)?,
            })
        })?;
        let all: Vec<Label> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(all
            .into_iter()
            .filter(|l| video_id.map(|v| l.video_id == v).unwrap_or(true))
            .filter(|l| source.map(|s| l.source == s).unwrap_or(true))
            .collect())
    }

    pub fn counts(&self) -> rusqlite::Result<(u64, u64, u64)> {
        let con = self.con()?;
        let videos: u64 = con.query_row("SELECT COUNT(*) FROM videos", [], |r| r.get(0))?;
        let labels: u64 = con.query_row("SELECT COUNT(*) FROM labels", [], |r| r.get(0))?;
        let pending: u64 =
            con.query_row("SELECT COUNT(*) FROM jobs WHERE status='pending'", [], |r| r.get(0))?;
        Ok((videos, labels, pending))
    }
}

pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn stale_running_s() -> f64 {
    // Default 5400s: must exceed the longest stage timeout (whisper 3600s by
    // default) or legitimately long jobs get reaped mid-run and double-executed.
    std::env::var("DEFAB_JOB_STALE_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5400.0)
}

fn map_job(r: &rusqlite::Row) -> rusqlite::Result<Job> {
    Ok(Job {
        video_id: r.get(0)?,
        stage: r.get(1)?,
        status: r.get(2)?,
        attempts: r.get(3)?,
        last_error: r.get(4)?,
        output_path: r.get(5)?,
    })
}