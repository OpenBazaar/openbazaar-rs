//! Local catalog change journal and opaque catch-up cursors.
//!
//! Reconnecting peers ask [`ChangeJournal::since`] with the opaque cursor from
//! their last successful sync. When the requested history is still retained,
//! only changes after that cursor are returned. When the cursor has expired
//! (compacted away), the reply signals snapshot fallback so the peer can pull
//! a bounded INV page instead of the full store.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Error;

/// Keep this many journal entries before compacting the oldest.
pub(crate) const JOURNAL_CAP: usize = 4096;

const CURSOR_MAGIC: &[u8; 4] = b"OBCJ";
const CURSOR_VERSION: u8 = 1;
const ENTRY_MAGIC: &[u8; 4] = b"OBJE";
const ENTRY_VERSION: u8 = 1;

/// One catalog change recorded for incremental catch-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JournalEntry {
    pub seq: u64,
    pub store_id: [u8; 32],
    pub catalog_sequence: u64,
    pub index_hash: [u8; 32],
    pub store_changed: bool,
    pub changed_listings: Vec<[u8; 32]>,
    pub retracted_listings: Vec<[u8; 32]>,
}

/// Opaque cursor a peer persists between reconnects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpaqueCursor {
    pub journal_seq: u64,
}

impl OpaqueCursor {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(13);
        out.extend_from_slice(CURSOR_MAGIC);
        out.push(CURSOR_VERSION);
        out.extend_from_slice(&self.journal_seq.to_le_bytes());
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 13 {
            return Err("cursor is too short".into());
        }
        if &bytes[..4] != CURSOR_MAGIC {
            return Err("cursor magic mismatch".into());
        }
        if bytes[4] != CURSOR_VERSION {
            return Err("unsupported cursor version".into());
        }
        let journal_seq = u64::from_le_bytes(bytes[5..13].try_into().expect("8 bytes"));
        Ok(Self { journal_seq })
    }
}

/// Result of a catch-up request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CatchUp {
    /// Changes after the requested cursor; `cursor` is the new opaque cursor.
    Changes {
        cursor: OpaqueCursor,
        entries: Vec<JournalEntry>,
    },
    /// Cursor history is gone; peer must do a bounded INV snapshot pull.
    Expired { cursor: OpaqueCursor },
}

/// Append-only change journal under `data/discovery/journal/`.
pub(crate) struct ChangeJournal {
    dir: PathBuf,
    next_seq: u64,
    oldest_seq: u64,
    entries: Vec<JournalEntry>,
}

impl ChangeJournal {
    pub(crate) fn open(discovery_dir: &Path) -> Result<Self, Error> {
        let dir = discovery_dir.join("journal");
        fs::create_dir_all(dir.join("entries")).map_err(|err| Error::Detail(err.to_string()))?;
        let mut journal = Self {
            dir,
            next_seq: 1,
            oldest_seq: 1,
            entries: Vec::new(),
        };
        journal.load().map_err(Error::Detail)?;
        Ok(journal)
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub(crate) fn oldest_seq(&self) -> u64 {
        self.oldest_seq
    }

    pub(crate) fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Append one catalog change and persist it. Returns the new opaque cursor.
    pub(crate) fn append(
        &mut self,
        store_id: [u8; 32],
        catalog_sequence: u64,
        index_hash: [u8; 32],
        store_changed: bool,
        changed_listings: Vec<[u8; 32]>,
        retracted_listings: Vec<[u8; 32]>,
    ) -> Result<OpaqueCursor, String> {
        let seq = self.next_seq;
        let entry = JournalEntry {
            seq,
            store_id,
            catalog_sequence,
            index_hash,
            store_changed,
            changed_listings,
            retracted_listings,
        };
        let bytes = encode_entry(&entry)?;
        atomic(&self.entry_path(seq), &bytes)?;
        self.entries.push(entry);
        self.next_seq = seq.saturating_add(1);
        self.persist_meta()?;
        self.compact()?;
        Ok(OpaqueCursor { journal_seq: seq })
    }

    /// Catch up from an opaque cursor (empty bytes = start of retained history).
    pub(crate) fn since(&self, cursor_bytes: &[u8]) -> Result<CatchUp, String> {
        let after = if cursor_bytes.is_empty() {
            self.oldest_seq.saturating_sub(1)
        } else {
            OpaqueCursor::decode(cursor_bytes)?.journal_seq
        };
        if after + 1 < self.oldest_seq {
            return Ok(CatchUp::Expired {
                cursor: OpaqueCursor {
                    journal_seq: self.next_seq.saturating_sub(1),
                },
            });
        }
        let entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.seq > after)
            .cloned()
            .collect();
        let cursor = OpaqueCursor {
            journal_seq: self.next_seq.saturating_sub(1),
        };
        Ok(CatchUp::Changes { cursor, entries })
    }

    /// Wire reply for [`tormail::QUERY_JOURNAL_SINCE`].
    pub(crate) fn encode_catch_up_reply(catch_up: &CatchUp) -> Vec<u8> {
        match catch_up {
            CatchUp::Changes { cursor, entries } => {
                let mut out = vec![0u8]; // ok
                let cursor_bytes = cursor.encode();
                let len = u16::try_from(cursor_bytes.len()).unwrap_or(u16::MAX);
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&cursor_bytes[..len as usize]);
                for entry in entries {
                    if let Ok(bytes) = encode_entry(entry) {
                        if out.len() + 4 + bytes.len() > tormail::MAX_QUERY_LEN {
                            break;
                        }
                        let len = u32::try_from(bytes.len()).unwrap_or(0);
                        out.extend_from_slice(&len.to_le_bytes());
                        out.extend_from_slice(&bytes);
                    }
                }
                out
            }
            CatchUp::Expired { cursor } => {
                let mut out = vec![1u8]; // expired
                let cursor_bytes = cursor.encode();
                let len = u16::try_from(cursor_bytes.len()).unwrap_or(u16::MAX);
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&cursor_bytes[..len as usize]);
                out
            }
        }
    }

    pub(crate) fn parse_catch_up_reply(bytes: &[u8]) -> Result<CatchUp, String> {
        if bytes.is_empty() {
            return Err("empty journal reply".into());
        }
        let status = bytes[0];
        if bytes.len() < 3 {
            return Err("journal reply truncated".into());
        }
        let cursor_len = u16::from_le_bytes(bytes[1..3].try_into().expect("2 bytes")) as usize;
        if bytes.len() < 3 + cursor_len {
            return Err("journal reply cursor truncated".into());
        }
        let cursor = OpaqueCursor::decode(&bytes[3..3 + cursor_len])?;
        let mut at = 3 + cursor_len;
        match status {
            0 => {
                let mut entries = Vec::new();
                while at < bytes.len() {
                    if bytes.len() - at < 4 {
                        return Err("journal entry list truncated".into());
                    }
                    let len =
                        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
                    at += 4;
                    if bytes.len() - at < len {
                        return Err("journal entry truncated".into());
                    }
                    entries.push(decode_entry(&bytes[at..at + len])?);
                    at += len;
                }
                Ok(CatchUp::Changes { cursor, entries })
            }
            1 => Ok(CatchUp::Expired { cursor }),
            _ => Err("unknown journal reply status".into()),
        }
    }

    fn compact(&mut self) -> Result<(), String> {
        while self.entries.len() > JOURNAL_CAP {
            let Some(old) = self.entries.first().map(|entry| entry.seq) else {
                break;
            };
            let _ = fs::remove_file(self.entry_path(old));
            self.entries.remove(0);
            self.oldest_seq = self
                .entries
                .first()
                .map(|entry| entry.seq)
                .unwrap_or(self.next_seq);
            self.persist_meta()?;
        }
        Ok(())
    }

    fn load(&mut self) -> Result<(), String> {
        let meta_path = self.dir.join("meta");
        if let Ok(bytes) = fs::read(&meta_path) {
            if bytes.len() >= 16 {
                self.next_seq = u64::from_le_bytes(bytes[0..8].try_into().expect("8 bytes"));
                self.oldest_seq = u64::from_le_bytes(bytes[8..16].try_into().expect("8 bytes"));
            }
        }
        let Ok(dir) = fs::read_dir(self.dir.join("entries")) else {
            return Ok(());
        };
        let mut loaded = Vec::new();
        for entry in dir.flatten() {
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            let Ok(decoded) = decode_entry(&bytes) else {
                continue;
            };
            loaded.push(decoded);
        }
        loaded.sort_by_key(|entry| entry.seq);
        if let Some(first) = loaded.first() {
            self.oldest_seq = first.seq;
        }
        if let Some(last) = loaded.last() {
            self.next_seq = last.seq.saturating_add(1);
        }
        self.entries = loaded;
        Ok(())
    }

    fn persist_meta(&self) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(16);
        bytes.extend_from_slice(&self.next_seq.to_le_bytes());
        bytes.extend_from_slice(&self.oldest_seq.to_le_bytes());
        atomic(&self.dir.join("meta"), &bytes)
    }

    fn entry_path(&self, seq: u64) -> PathBuf {
        self.dir.join("entries").join(format!("{seq:016x}"))
    }
}

fn encode_entry(entry: &JournalEntry) -> Result<Vec<u8>, String> {
    if entry.changed_listings.len() > u16::MAX as usize
        || entry.retracted_listings.len() > u16::MAX as usize
    {
        return Err("too many listing hashes in a journal entry".into());
    }
    let mut out = Vec::new();
    out.extend_from_slice(ENTRY_MAGIC);
    out.push(ENTRY_VERSION);
    out.extend_from_slice(&entry.seq.to_le_bytes());
    out.extend_from_slice(&entry.store_id);
    out.extend_from_slice(&entry.catalog_sequence.to_le_bytes());
    out.extend_from_slice(&entry.index_hash);
    out.push(u8::from(entry.store_changed));
    out.extend_from_slice(&(entry.changed_listings.len() as u16).to_le_bytes());
    for hash in &entry.changed_listings {
        out.extend_from_slice(hash);
    }
    out.extend_from_slice(&(entry.retracted_listings.len() as u16).to_le_bytes());
    for hash in &entry.retracted_listings {
        out.extend_from_slice(hash);
    }
    Ok(out)
}

fn decode_entry(bytes: &[u8]) -> Result<JournalEntry, String> {
    if bytes.len() < 4 + 1 + 8 + 32 + 8 + 32 + 1 + 2 {
        return Err("journal entry too short".into());
    }
    if &bytes[..4] != ENTRY_MAGIC {
        return Err("journal entry magic mismatch".into());
    }
    if bytes[4] != ENTRY_VERSION {
        return Err("unsupported journal entry version".into());
    }
    let mut at = 5;
    let seq = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
    at += 8;
    let mut store_id = [0u8; 32];
    store_id.copy_from_slice(&bytes[at..at + 32]);
    at += 32;
    let catalog_sequence = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
    at += 8;
    let mut index_hash = [0u8; 32];
    index_hash.copy_from_slice(&bytes[at..at + 32]);
    at += 32;
    let store_changed = bytes[at] != 0;
    at += 1;
    let n_changed = u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2 bytes")) as usize;
    at += 2;
    if bytes.len() < at + n_changed * 32 + 2 {
        return Err("journal entry changed hashes truncated".into());
    }
    let mut changed_listings = Vec::with_capacity(n_changed);
    for _ in 0..n_changed {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&bytes[at..at + 32]);
        changed_listings.push(hash);
        at += 32;
    }
    let n_retracted = u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2 bytes")) as usize;
    at += 2;
    if bytes.len() < at + n_retracted * 32 {
        return Err("journal entry retracted hashes truncated".into());
    }
    let mut retracted_listings = Vec::with_capacity(n_retracted);
    for _ in 0..n_retracted {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&bytes[at..at + 32]);
        retracted_listings.push(hash);
        at += 32;
    }
    if at != bytes.len() {
        return Err("journal entry has trailing bytes".into());
    }
    Ok(JournalEntry {
        seq,
        store_id,
        catalog_sequence,
        index_hash,
        store_changed,
        changed_listings,
        retracted_listings,
    })
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|err| err.to_string())?;
    fs::rename(&tmp, path).map_err(|err| err.to_string())
}

/// Per-peer opaque cursors under `data/discovery/cursors/`.
pub(crate) struct PeerCursors {
    dir: PathBuf,
}

impl PeerCursors {
    pub(crate) fn open(discovery_dir: &Path) -> Result<Self, Error> {
        let dir = discovery_dir.join("cursors");
        fs::create_dir_all(&dir).map_err(|err| Error::Detail(err.to_string()))?;
        Ok(Self { dir })
    }

    pub(crate) fn get(&self, peer: &str) -> Option<OpaqueCursor> {
        let bytes = fs::read(self.path(peer)).ok()?;
        OpaqueCursor::decode(&bytes).ok()
    }

    pub(crate) fn set(&self, peer: &str, cursor: &OpaqueCursor) -> Result<(), String> {
        atomic(&self.path(peer), &cursor.encode())
    }

    fn path(&self, peer: &str) -> PathBuf {
        let safe: String = peer
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect();
        self.dir.join(safe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> (PathBuf, TempGuard) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ob-journal-{nanos}"));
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
    fn cursor_round_trip_and_catch_up() {
        let (dir, _guard) = temp_dir();
        let mut journal = ChangeJournal::open(&dir).unwrap();
        let cursor0 = journal
            .append([1u8; 32], 1, [2u8; 32], true, vec![[3u8; 32]], vec![])
            .unwrap();
        let _ = journal
            .append(
                [1u8; 32],
                2,
                [4u8; 32],
                false,
                vec![[5u8; 32]],
                vec![[3u8; 32]],
            )
            .unwrap();

        let catch = journal.since(&cursor0.encode()).unwrap();
        match catch {
            CatchUp::Changes { entries, .. } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].catalog_sequence, 2);
                assert_eq!(entries[0].retracted_listings, vec![[3u8; 32]]);
            }
            CatchUp::Expired { .. } => panic!("expected changes"),
        }

        let wire = ChangeJournal::encode_catch_up_reply(&journal.since(&[]).unwrap());
        let parsed = ChangeJournal::parse_catch_up_reply(&wire).unwrap();
        match parsed {
            CatchUp::Changes { entries, .. } => assert_eq!(entries.len(), 2),
            CatchUp::Expired { .. } => panic!("expected changes"),
        }
    }

    #[test]
    fn expired_cursor_signals_snapshot_fallback() {
        let (dir, _guard) = temp_dir();
        let mut journal = ChangeJournal::open(&dir).unwrap();
        for i in 0..(JOURNAL_CAP + 4) {
            let _ = journal
                .append(
                    [(i % 255) as u8; 32],
                    i as u64 + 1,
                    [0u8; 32],
                    false,
                    vec![],
                    vec![],
                )
                .unwrap();
        }
        assert!(journal.oldest_seq() > 1);
        let stale = OpaqueCursor { journal_seq: 1 };
        match journal.since(&stale.encode()).unwrap() {
            CatchUp::Expired { .. } => {}
            CatchUp::Changes { .. } => panic!("expected expired"),
        }
    }

    #[test]
    fn peer_cursors_persist() {
        let (dir, _guard) = temp_dir();
        let cursors = PeerCursors::open(&dir).unwrap();
        let cursor = OpaqueCursor { journal_seq: 42 };
        cursors.set("peer.onion", &cursor).unwrap();
        assert_eq!(cursors.get("peer.onion").unwrap(), cursor);
    }
}
