//! The seed-document keys and introduction onions shipped in this build.
//!
//! Peers accept a directory head only when it verifies under the network's
//! [`document_key`]. The secret that signs heads stays off the hosts and out
//! of this tree. After a head is stored, the node dials the list in that head;
//! [`introductions`] are only the bootstrap for an empty `document.obsd`.
//!
//! Testnet4: [`DOCUMENT_KEY`] / [`INTRODUCTIONS`]. Mainnet: [`MAINNET_DOCUMENT_KEY`] /
//! [`MAINNET_INTRODUCTIONS`]. `sign-seed` accepts either shipped operator key.

/// BIP-340 x-only public key for the testnet4 directory head.
/// The matching secret is `data/seed-document.key` on the operator laptop.
/// That file matches `*.key` in `.gitignore` and is not on the introduction hosts.
pub const DOCUMENT_KEY: [u8; 32] = [
    0xaa, 0x8c, 0xab, 0x28, 0x20, 0xfa, 0x74, 0x0a, 0x09, 0x85, 0x08, 0xde, 0xa7, 0xc1, 0xad, 0x0a,
    0xf3, 0x51, 0xc2, 0x4f, 0xf1, 0x21, 0x88, 0x71, 0x94, 0x6f, 0x77, 0xb4, 0x97, 0x60, 0x15, 0xc0,
];

/// Testnet4 directory operator key (existing [`DOCUMENT_KEY`]).
pub const TESTNET4_DOCUMENT_KEY: [u8; 32] = DOCUMENT_KEY;

/// BIP-340 x-only public key for the mainnet directory head.
/// The matching secret stays offline (never in git or on Railway hosts).
pub const MAINNET_DOCUMENT_KEY: [u8; 32] = [
    0x15, 0x05, 0x78, 0xbe, 0x01, 0xe4, 0x93, 0x6d, 0x6f, 0xa6, 0xa9, 0xfe, 0x99, 0x42, 0x2a, 0xd0,
    0xd4, 0x81, 0xb4, 0x0c, 0xdf, 0x09, 0xf6, 0xd4, 0xf7, 0xdc, 0x63, 0xcf, 0x19, 0xd4, 0xa7, 0xa8,
];

pub const INTRODUCTIONS: [&str; 2] = [
    "a5kon2xfzc2myexkxvvrdcw73jare5ptov4cyu3zp6alfcthge7ilmqd.onion",
    "z2arrch7sx44bkuz54s5m2ardeopml2xdbuifun6ubhxgocac53jbxid.onion",
];

/// Official mainnet introduction. This is the Railway seed's `--remote` store onion.
pub const MAINNET_INTRODUCTIONS: [&str; 1] =
    ["fuwycuprgvfudxyirl5djo5toam7dl25u7yz7an3bu25nyoja5rakwyd.onion"];

/// Directory operator key for `network`.
pub fn document_key(network: crate::NetworkMode) -> Option<&'static [u8; 32]> {
    match network {
        crate::NetworkMode::Testnet4 => Some(&TESTNET4_DOCUMENT_KEY),
        crate::NetworkMode::Mainnet => Some(&MAINNET_DOCUMENT_KEY),
    }
}

/// Compiled introduction onions for `network`.
pub fn introductions(network: crate::NetworkMode) -> &'static [&'static str] {
    match network {
        crate::NetworkMode::Testnet4 => &INTRODUCTIONS,
        crate::NetworkMode::Mainnet => &MAINNET_INTRODUCTIONS,
    }
}

/// True when `key` is a shipped directory operator pubkey (testnet4 or mainnet).
pub fn is_shipped_document_key(key: &[u8; 32]) -> bool {
    *key == TESTNET4_DOCUMENT_KEY || *key == MAINNET_DOCUMENT_KEY
}

/// Bootstrap introductions for a shipped operator key (used when `sign-seed`
/// omits `--introductions`).
pub fn introductions_for_key(key: &[u8; 32]) -> &'static [&'static str] {
    if *key == MAINNET_DOCUMENT_KEY {
        &MAINNET_INTRODUCTIONS
    } else {
        &INTRODUCTIONS
    }
}

/// Up to three hosts for one pass, starting at `origin` and wrapping.
pub fn pass_hosts(hosts: &[String], origin: usize) -> Vec<String> {
    if hosts.is_empty() {
        return Vec::new();
    }
    let start = origin % hosts.len();
    (0..3.min(hosts.len()))
        .map(|step| hosts[(start + step) % hosts.len()].clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        pass_hosts, DOCUMENT_KEY, INTRODUCTIONS, MAINNET_DOCUMENT_KEY, MAINNET_INTRODUCTIONS,
    };
    use openbazaar_protocol::{DirectoryTerms, SeedDocument, EPOCH_BLOCKS, FEE_CONFS, FEE_SATS};

    #[test]
    fn the_shipped_document_key_is_an_x_only_point() {
        bitcoin::secp256k1::XOnlyPublicKey::from_slice(&DOCUMENT_KEY).expect("document key");
    }

    #[test]
    fn the_mainnet_document_key_is_an_x_only_point() {
        bitcoin::secp256k1::XOnlyPublicKey::from_slice(&MAINNET_DOCUMENT_KEY)
            .expect("mainnet document key");
    }

    #[test]
    fn a_different_secret_cannot_sign_and_the_operator_key_can() {
        use openbazaar_protocol::secret_from_label;

        let wrong = secret_from_label("not-the-operator").secret_bytes();
        let err = crate::head_plan::sign_head(
            crate::head_plan::HeadPlan {
                sequence: 1,
                ..Default::default()
            },
            wrong,
        )
        .unwrap_err();
        assert!(err.contains("does not match"), "{err}");

        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/seed-document.key");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let mut secret = [0u8; 32];
        let text = text.trim();
        assert_eq!(text.len(), 64);
        for (index, byte) in secret.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap();
        }
        let bytes = crate::head_plan::sign_head(
            crate::head_plan::HeadPlan {
                sequence: 1,
                ..Default::default()
            },
            secret,
        )
        .unwrap()
        .v3;
        let document = SeedDocument::decode(&bytes).unwrap();
        document.verify_signer(&DOCUMENT_KEY).unwrap();
        let terms = document.schedule.at(0).unwrap().terms;
        assert!(document.schedule.is_single());
        assert_eq!(terms, DirectoryTerms::standard(DOCUMENT_KEY));
        assert_eq!(
            (terms.fee_sats, terms.fee_confs, terms.epoch_blocks),
            (FEE_SATS, FEE_CONFS, EPOCH_BLOCKS)
        );
        assert_eq!(document.introductions.len(), INTRODUCTIONS.len());
    }

    #[test]
    fn sign_head_uses_the_list_it_is_given() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/seed-document.key");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let mut secret = [0u8; 32];
        for (index, byte) in secret.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text.trim()[index * 2..index * 2 + 2], 16).unwrap();
        }
        let third = format!("{}.onion", "c".repeat(56));
        let plan = crate::head_plan::HeadPlan {
            sequence: 2,
            introductions: vec![third.clone()],
            ..Default::default()
        };
        let bytes = crate::head_plan::sign_head(plan, secret).unwrap().v3;
        let document = SeedDocument::decode(&bytes).unwrap();
        assert_eq!(document.introductions, vec![third]);
        assert_eq!(document.sequence, 2);
    }

    #[test]
    fn a_pass_asks_three_hosts_and_wraps() {
        let hosts: Vec<String> = (0..5).map(|n| format!("host-{n}")).collect();
        assert_eq!(pass_hosts(&hosts, 0), vec!["host-0", "host-1", "host-2"]);
        assert_eq!(pass_hosts(&hosts, 4), vec!["host-4", "host-0", "host-1"]);
        assert_eq!(pass_hosts(&hosts[..2], 1).len(), 2);
    }

    #[test]
    fn mainnet_ships_directory_operator_and_introduction() {
        assert_eq!(
            super::document_key(crate::NetworkMode::Mainnet),
            Some(&MAINNET_DOCUMENT_KEY)
        );
        assert_eq!(
            super::introductions(crate::NetworkMode::Mainnet),
            MAINNET_INTRODUCTIONS.as_slice()
        );
        assert_eq!(
            super::document_key(crate::NetworkMode::Testnet4),
            Some(&DOCUMENT_KEY)
        );
        assert_eq!(
            super::introductions(crate::NetworkMode::Testnet4),
            INTRODUCTIONS.as_slice()
        );
        assert_eq!(super::TESTNET4_DOCUMENT_KEY, DOCUMENT_KEY);
        assert!(super::is_shipped_document_key(&MAINNET_DOCUMENT_KEY));
        assert_eq!(
            super::introductions_for_key(&MAINNET_DOCUMENT_KEY),
            MAINNET_INTRODUCTIONS.as_slice()
        );
    }
}
