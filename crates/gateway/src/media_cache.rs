//! In-memory + optional disk cache for content-addressed `/media/<sha256>` blobs.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

/// Largest image the gateway will cache (matches node `MAX_MEDIA`).
pub const MAX_MEDIA: usize = 2 * 1024 * 1024;
const MAX_MEMORY_ENTRIES: usize = 512;
const MAX_DISK_FILES: usize = 4096;
const MAX_DISK_BYTES: u64 = 512 * 1024 * 1024;

pub struct MediaCache {
    memory: Mutex<HashMap<[u8; 32], Cached>>,
    disk: Option<PathBuf>,
}

struct Cached {
    bytes: Vec<u8>,
    content_type: String,
}

impl MediaCache {
    pub fn new(disk: Option<PathBuf>) -> Self {
        Self { memory: Mutex::new(HashMap::new()), disk }
    }

    /// Prefer `OB_GATEWAY_MEDIA_DIR`, else `/data/gateway-media` when `/data` is writable.
    pub fn resolve_dir() -> Option<PathBuf> {
        if let Ok(explicit) = std::env::var("OB_GATEWAY_MEDIA_DIR") {
            let path = PathBuf::from(explicit.trim());
            if !path.as_os_str().is_empty() {
                return writable_dir(&path);
            }
        }
        let data = Path::new("/data");
        if data.is_dir() {
            return writable_dir(&data.join("gateway-media"));
        }
        None
    }

    pub fn get(&self, hash: &[u8; 32]) -> Option<(Vec<u8>, String)> {
        if let Some(hit) = self.memory.lock().expect("media lock").get(hash) {
            return Some((hit.bytes.clone(), hit.content_type.clone()));
        }
        let disk = self.disk.as_ref()?;
        let path = disk.join(hex(hash));
        let bytes = fs::read(&path).ok()?;
        if bytes.is_empty() || bytes.len() > MAX_MEDIA || sha256(&bytes) != *hash {
            let _ = fs::remove_file(&path);
            return None;
        }
        let content_type = sniff_type(&bytes).to_string();
        self.put_memory(*hash, bytes.clone(), content_type.clone());
        Some((bytes, content_type))
    }

    pub fn put(&self, hash: [u8; 32], bytes: Vec<u8>, content_type: String) {
        if bytes.is_empty() || bytes.len() > MAX_MEDIA {
            return;
        }
        if let Some(dir) = &self.disk {
            write_disk(dir, &hash, &bytes);
        }
        self.put_memory(hash, bytes, content_type);
    }

    fn put_memory(&self, hash: [u8; 32], bytes: Vec<u8>, content_type: String) {
        let mut cache = self.memory.lock().expect("media lock");
        if cache.len() >= MAX_MEMORY_ENTRIES && !cache.contains_key(&hash) {
            if let Some(oldest) = cache.keys().next().copied() {
                cache.remove(&oldest);
            }
        }
        cache.insert(hash, Cached { bytes, content_type });
    }
}

fn writable_dir(path: &Path) -> Option<PathBuf> {
    fs::create_dir_all(path).ok()?;
    let probe = path.join(".write-probe");
    fs::write(&probe, b"ok").ok()?;
    let _ = fs::remove_file(&probe);
    Some(path.to_path_buf())
}

fn write_disk(dir: &Path, hash: &[u8; 32], bytes: &[u8]) {
    let name = hex(hash);
    let tmp = dir.join(format!("{name}.tmp"));
    let dest = dir.join(&name);
    if fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, &dest)).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    evict_if_needed(dir);
}

fn evict_if_needed(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if name.len() != 64 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        total = total.saturating_add(meta.len());
        files.push((path, meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
    }
    if files.len() <= MAX_DISK_FILES && total <= MAX_DISK_BYTES {
        return;
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut count = files.len();
    for (path, len, _) in files {
        if count <= MAX_DISK_FILES && total <= MAX_DISK_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            count = count.saturating_sub(1);
            total = total.saturating_sub(len);
        }
    }
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let result = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

pub fn hex(hash: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in hash {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn sniff_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// `true` when `text` is exactly 64 hex characters (any case).
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn disk_round_trip_and_rejects_non_hex_names() {
        let dir = TempDir::new().unwrap();
        let cache = MediaCache::new(Some(dir.path().to_path_buf()));
        let bytes = b"\x89PNG\r\n\x1a\nhello-image".to_vec();
        let hash = sha256(&bytes);
        cache.put(hash, bytes.clone(), "image/png".into());
        let hit = cache.get(&hash).expect("disk hit");
        assert_eq!(hit.0, bytes);
        assert_eq!(hit.1, "image/png");
        assert!(is_sha256_hex(&hex(&hash)));
        assert!(!is_sha256_hex("../etc/passwd"));
        assert!(!is_sha256_hex("abcd"));
    }
}
