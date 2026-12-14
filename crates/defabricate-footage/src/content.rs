//! Content-addressed artifact store. Every derived file (proxy, audio,
//! transcript, segments, frames, quality report) is written once under
//! store/artifacts/<kind>/<xx>/<sha256> and referenced by hash, so re-running
//! a stage never duplicates bytes.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 { break; }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

pub fn sha256_bytes(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    format!("{:x}", h.finalize())
}

pub struct Artifacts {
    pub root: PathBuf,
}

impl Artifacts {
    pub fn new(root: PathBuf) -> Artifacts {
        Artifacts { root }
    }

    pub fn path(&self, kind: &str, digest: &str) -> PathBuf {
        self.root.join(kind).join(&digest[..2.min(digest.len())]).join(digest)
    }

    /// Move (or copy) a finished file into the store; returns (digest, path).
    pub fn put(&self, src: &Path, kind: &str) -> std::io::Result<(String, PathBuf)> {
        let digest = sha256_file(src)?;
        let dest = self.path(kind, &digest);
        if !dest.exists() {
            fs::create_dir_all(dest.parent().unwrap())?;
            if fs::rename(src, &dest).is_err() {
                fs::copy(src, &dest)?;
                fs::remove_file(src)?;
            }
        } else if src != &dest {
            let _ = fs::remove_file(src);
        }
        Ok((digest, dest))
    }

    pub fn write_bytes(&self, kind: &str, data: &[u8]) -> std::io::Result<(String, PathBuf)> {
        let digest = sha256_bytes(data);
        let dest = self.path(kind, &digest);
        if !dest.exists() {
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::write(&dest, data)?;
        }
        Ok((digest, dest))
    }
}