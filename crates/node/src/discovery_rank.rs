//! Optional ranking / scoring hooks for the local market.
//!
//! Ranking is completely decoupled from visibility: a score never hides a
//! free-discovered store. Hooks today:
//! - curated directory badge boost (from [`crate::discovery_curation`])
//! - verified-bond ranking signal hook (testnet bond only; no fake mainnet bonds)

use openbazaar_protocol::StoreId;

use crate::discovery_curation::CurationOverlay;

/// Relative boost applied when at least one subscribed directory lists the store.
pub(crate) const CURATED_DIRECTORY_BOOST: i64 = 100;
/// Relative boost when a verified (testnet) reputation bond is present.
pub(crate) const VERIFIED_BOND_BOOST: i64 = 50;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RankSignals {
    pub curated_directories: Vec<String>,
    pub verified_bond: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RankScore {
    pub store_id: [u8; 32],
    pub score: i64,
    pub signals: RankSignals,
}

/// Compute a local ranking score. Never used as a visibility gate.
pub(crate) fn score_store(
    store_id: &StoreId,
    curation: &CurationOverlay,
    verified_bond: bool,
) -> RankScore {
    let curated_directories = curation.listed_by(store_id.as_bytes());
    let mut score = 0i64;
    if !curated_directories.is_empty() {
        score += CURATED_DIRECTORY_BOOST;
        // Slight extra for being listed by more than one directory.
        score += (curated_directories.len().saturating_sub(1) as i64) * 10;
    }
    if verified_bond {
        score += VERIFIED_BOND_BOOST;
    }
    RankScore {
        store_id: *store_id.as_bytes(),
        score,
        signals: RankSignals {
            curated_directories,
            verified_bond,
        },
    }
}

/// Hook for a future verified-bond ranking signal. Mainnet bonds are refused
/// by the protocol crate; this never invents a passing mainnet bond.
pub(crate) fn bond_ranking_signal(passing_bond: bool) -> bool {
    passing_bond
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery_curation::{CurationDirectory, CurationOverlay};
    use openbazaar_protocol::StoreId;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("ob-rank-{nanos}"));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ranking_boosts_curated_and_bond_without_hiding() {
        let dir = Temp::new();
        let mut curation = CurationOverlay::open(&dir.0).unwrap();
        let key = [1u8; 32];
        let store = StoreId::from_bytes([2u8; 32]);
        let unlisted = StoreId::from_bytes([3u8; 32]);
        curation
            .subscribe(CurationDirectory {
                key,
                label: "North".into(),
                bootstraps: vec![],
            })
            .unwrap();
        curation.set_listed(key, [*store.as_bytes()]);

        let curated = score_store(&store, &curation, false);
        assert!(curated.score >= CURATED_DIRECTORY_BOOST);
        assert_eq!(curated.signals.curated_directories, vec!["North"]);

        let free = score_store(&unlisted, &curation, false);
        assert_eq!(free.score, 0);
        assert!(free.signals.curated_directories.is_empty());

        let bonded = score_store(&unlisted, &curation, bond_ranking_signal(true));
        assert_eq!(bonded.score, VERIFIED_BOND_BOOST);
    }
}
