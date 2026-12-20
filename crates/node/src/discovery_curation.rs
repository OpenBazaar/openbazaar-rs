//! Optional multi-directory curation overlay for free discovery.
//!
//! Directories are **never** a visibility gate: unpaid discovered stores stay
//! visible when no directory is subscribed. Subscribed directories only annotate
//! stores with "listed by" labels (and feed ranking boosts). This is the
//! Phase 4 slice of the PR #228 / `docs/directories.md` design: opt-in
//! curation overlays on top of permissionless INV replication.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::Error;

/// One operator-backed directory the user opted into for curation badges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CurationDirectory {
    /// BIP-340 x-only document key.
    pub key: [u8; 32],
    pub label: String,
    pub bootstraps: Vec<String>,
}

/// Opt-in curation subscriptions under `data/discovery/curation.json`.
pub(crate) struct CurationOverlay {
    path: PathBuf,
    directories: Vec<CurationDirectory>,
    /// directory key → store ids currently named by that directory's OBAX /
    /// live admissions (populated by the node from replica state).
    listed: BTreeMap<[u8; 32], BTreeSet<[u8; 32]>>,
}

impl CurationOverlay {
    pub(crate) fn open(discovery_dir: &Path) -> Result<Self, Error> {
        fs::create_dir_all(discovery_dir).map_err(|err| Error::Detail(err.to_string()))?;
        let path = discovery_dir.join("curation.json");
        let mut overlay = Self {
            path,
            directories: Vec::new(),
            listed: BTreeMap::new(),
        };
        overlay.load()?;
        Ok(overlay)
    }

    pub(crate) fn directories(&self) -> &[CurationDirectory] {
        &self.directories
    }

    pub(crate) fn subscribe(&mut self, directory: CurationDirectory) -> Result<(), String> {
        if directory.label.trim().is_empty() {
            return Err("directory label is required".into());
        }
        if let Some(existing) = self
            .directories
            .iter_mut()
            .find(|have| have.key == directory.key)
        {
            *existing = directory;
        } else {
            self.directories.push(directory);
        }
        self.save()
    }

    pub(crate) fn unsubscribe(&mut self, key: &[u8; 32]) -> Result<(), String> {
        self.directories.retain(|dir| &dir.key != key);
        self.listed.remove(key);
        self.save()
    }

    /// Replace the set of store ids a directory currently lists (curation only).
    pub(crate) fn set_listed(
        &mut self,
        directory_key: [u8; 32],
        stores: impl IntoIterator<Item = [u8; 32]>,
    ) {
        if !self.directories.iter().any(|dir| dir.key == directory_key) {
            return;
        }
        self.listed
            .insert(directory_key, stores.into_iter().collect());
    }

    /// Labels of subscribed directories that currently name `store_id`.
    pub(crate) fn listed_by(&self, store_id: &[u8; 32]) -> Vec<String> {
        let mut labels = Vec::new();
        for dir in &self.directories {
            if self
                .listed
                .get(&dir.key)
                .is_some_and(|set| set.contains(store_id))
            {
                labels.push(dir.label.clone());
            }
        }
        labels
    }

    /// True when at least one subscribed directory names the store.
    pub(crate) fn is_curated(&self, store_id: &[u8; 32]) -> bool {
        !self.listed_by(store_id).is_empty()
    }

    fn load(&mut self) -> Result<(), Error> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Ok(());
        };
        let value: Value =
            serde_json::from_str(&text).map_err(|err| Error::Detail(err.to_string()))?;
        let Some(list) = value.get("directories").and_then(Value::as_array) else {
            return Ok(());
        };
        let mut directories = Vec::new();
        for entry in list {
            let Some(key_hex) = entry.get("key").and_then(Value::as_str) else {
                continue;
            };
            let Ok(key) = parse_key(key_hex) else {
                continue;
            };
            let label = entry
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("Directory")
                .to_string();
            let bootstraps = entry
                .get("bootstraps")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(|row| row.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            directories.push(CurationDirectory {
                key,
                label,
                bootstraps,
            });
        }
        self.directories = directories;
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        let directories: Vec<Value> = self
            .directories
            .iter()
            .map(|dir| {
                json!({
                    "key": hex(&dir.key),
                    "label": dir.label,
                    "bootstraps": dir.bootstraps,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "directories": directories }))
            .map_err(|err| err.to_string())?;
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, text).map_err(|err| err.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|err| err.to_string())
    }
}

fn parse_key(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 {
        return Err("directory key must be 64 hex chars".into());
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "directory key is not hex".to_string())?;
    }
    Ok(out)
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile_dir::Temp, CurationOverlay) {
        let dir = tempfile_dir::Temp::new();
        let overlay = CurationOverlay::open(&dir.0).unwrap();
        (dir, overlay)
    }

    mod tempfile_dir {
        use std::path::PathBuf;
        use std::time::{SystemTime, UNIX_EPOCH};
        pub struct Temp(pub PathBuf);
        impl Temp {
            pub fn new() -> Self {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos();
                let path = std::env::temp_dir().join(format!("ob-curation-{nanos}"));
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn subscribe_annotates_without_hiding_unlisted() {
        let (_dir, mut overlay) = temp();
        let key = [9u8; 32];
        let store = [7u8; 32];
        let other = [8u8; 32];
        overlay
            .subscribe(CurationDirectory {
                key,
                label: "Cedar Dir".into(),
                bootstraps: vec![],
            })
            .unwrap();
        overlay.set_listed(key, [store]);
        assert_eq!(overlay.listed_by(&store), vec!["Cedar Dir".to_string()]);
        assert!(overlay.listed_by(&other).is_empty());
        assert!(!overlay.is_curated(&other));
    }
}
