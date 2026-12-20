//! Immediate catalog publication notifications with a persisted retry queue.
//!
//! When a seller adds, edits, or removes a listing (or updates the store /
//! catalog index), the signed store, updated `OBCX`, and changed listings are
//! pushed to configured replica peers right away instead of waiting for the
//! 60-second introduction loop. Transient failures stay on disk until a later
//! flush succeeds.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::Error;

pub(crate) const PUSH_BACKOFF_BASE: Duration = Duration::from_secs(2);
pub(crate) const PUSH_BACKOFF_MAX: Duration = Duration::from_secs(15 * 60);
pub(crate) const PUSH_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// One pending push of verified catalog bytes to a replica onion.
#[derive(Clone, Debug)]
pub(crate) struct PushJob {
    pub id: String,
    pub onion: String,
    pub store: Option<Vec<u8>>,
    pub index: Option<Vec<u8>>,
    pub listings: Vec<Vec<u8>>,
    pub created_at: u64,
    pub attempts: u32,
    pub next_at: u64,
}

/// Persisted retry queue under `data/discovery/push-queue/`.
pub(crate) struct PushQueue {
    dir: PathBuf,
}

impl PushQueue {
    pub(crate) fn open(discovery_dir: &Path) -> Result<Self, Error> {
        let dir = discovery_dir.join("push-queue");
        fs::create_dir_all(&dir).map_err(|err| Error::Detail(err.to_string()))?;
        Ok(Self { dir })
    }

    /// Enqueue (or refresh) a push of the current catalog change to `onion`.
    pub(crate) fn enqueue(
        &self,
        onion: &str,
        store: Option<Vec<u8>>,
        index: Option<Vec<u8>>,
        listings: Vec<Vec<u8>>,
    ) -> Result<String, String> {
        let now = now_secs();
        let id = job_id(onion, store.as_deref(), index.as_deref(), &listings);
        let path = self.path(&id);
        let (attempts, created_at) = if let Ok(existing) = fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<Value>(&existing) {
                (
                    value.get("attempts").and_then(Value::as_u64).unwrap_or(0) as u32,
                    value
                        .get("createdAt")
                        .and_then(Value::as_u64)
                        .unwrap_or(now),
                )
            } else {
                (0, now)
            }
        } else {
            (0, now)
        };
        let job = json!({
            "id": id,
            "onion": onion,
            "store": store.as_ref().map(|bytes| hex(bytes)),
            "index": index.as_ref().map(|bytes| hex(bytes)),
            "listings": listings.iter().map(|bytes| hex(bytes)).collect::<Vec<_>>(),
            "createdAt": created_at,
            "attempts": attempts,
            "nextAt": now,
        });
        atomic(&path, job.to_string().as_bytes())?;
        Ok(id)
    }

    pub(crate) fn list_due(&self) -> Vec<PushJob> {
        let now = now_secs();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut jobs = Vec::new();
        for entry in entries.flatten() {
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let Some(job) = parse_job(&value) else {
                continue;
            };
            if job.next_at <= now {
                jobs.push(job);
            }
        }
        jobs.sort_by(|a, b| a.next_at.cmp(&b.next_at).then(a.id.cmp(&b.id)));
        jobs
    }

    pub(crate) fn mark_done(&self, id: &str) -> Result<(), String> {
        let path = self.path(id);
        let _ = fs::remove_file(path);
        Ok(())
    }

    pub(crate) fn mark_retry(&self, id: &str) -> Result<(), String> {
        let path = self.path(id);
        let Ok(bytes) = fs::read(&path) else {
            return Ok(());
        };
        let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(());
        };
        let attempts = value.get("attempts").and_then(Value::as_u64).unwrap_or(0) as u32;
        let created_at = value
            .get("createdAt")
            .and_then(Value::as_u64)
            .unwrap_or_else(now_secs);
        if now_secs().saturating_sub(created_at) > PUSH_MAX_AGE.as_secs() {
            let _ = fs::remove_file(&path);
            return Ok(());
        }
        let next_attempts = attempts.saturating_add(1);
        let delay = backoff(next_attempts);
        value["attempts"] = json!(next_attempts);
        value["nextAt"] = json!(now_secs().saturating_add(delay.as_secs()));
        atomic(&path, value.to_string().as_bytes())
    }

    pub(crate) fn pending_count(&self) -> usize {
        fs::read_dir(&self.dir)
            .map(|entries| entries.filter_map(Result::ok).count())
            .unwrap_or(0)
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

fn parse_job(value: &Value) -> Option<PushJob> {
    Some(PushJob {
        id: value.get("id")?.as_str()?.to_string(),
        onion: value.get("onion")?.as_str()?.to_string(),
        store: value
            .get("store")
            .and_then(Value::as_str)
            .and_then(|text| unhex(text).ok()),
        index: value
            .get("index")
            .and_then(Value::as_str)
            .and_then(|text| unhex(text).ok()),
        listings: value
            .get("listings")?
            .as_array()?
            .iter()
            .filter_map(|item| item.as_str().and_then(|text| unhex(text).ok()))
            .collect(),
        created_at: value.get("createdAt")?.as_u64()?,
        attempts: value.get("attempts")?.as_u64()? as u32,
        next_at: value.get("nextAt")?.as_u64()?,
    })
}

fn job_id(onion: &str, store: Option<&[u8]>, index: Option<&[u8]>, listings: &[Vec<u8>]) -> String {
    use bitcoin::hashes::{sha256, Hash, HashEngine};
    let mut engine = sha256::Hash::engine();
    engine.input(onion.as_bytes());
    if let Some(bytes) = store {
        engine.input(bytes);
    }
    if let Some(bytes) = index {
        engine.input(bytes);
    }
    for listing in listings {
        engine.input(listing);
    }
    hex(sha256::Hash::from_engine(engine).as_byte_array())
}

fn backoff(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(16);
    let secs = PUSH_BACKOFF_BASE
        .as_secs()
        .saturating_mul(1u64 << shift)
        .min(PUSH_BACKOFF_MAX.as_secs());
    Duration::from_secs(secs)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|err| err.to_string()))
        .collect()
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|err| err.to_string())?;
    fs::rename(&tmp, path).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> (PathBuf, TempGuard) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ob-push-{nanos}"));
        fs::create_dir_all(&path).unwrap();
        (path.clone(), TempGuard(path))
    }

    struct TempGuard(PathBuf);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn enqueue_retry_and_done() {
        let (dir, _guard) = temp_dir();
        let queue = PushQueue::open(&dir).unwrap();
        let id = queue
            .enqueue(
                "abc.onion",
                Some(vec![1, 2, 3]),
                Some(vec![4]),
                vec![vec![5]],
            )
            .unwrap();
        assert_eq!(queue.pending_count(), 1);
        assert_eq!(queue.list_due().len(), 1);

        queue.mark_retry(&id).unwrap();
        let due = queue.list_due();
        assert!(due.is_empty(), "backoff should defer the next attempt");
        assert_eq!(queue.pending_count(), 1);

        // Force due by rewriting nextAt into the past.
        let path = queue.path(&id);
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["nextAt"] = json!(0);
        fs::write(&path, value.to_string()).unwrap();
        assert_eq!(queue.list_due().len(), 1);

        queue.mark_done(&id).unwrap();
        assert_eq!(queue.pending_count(), 0);
    }
}
