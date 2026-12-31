//! Restoring the node wallet from a recovery phrase over HTTP: a new install
//! and an install that already has a wallet, across a restart.

use serde_json::{json, Value};

use crate::harness::{request, unreachable_escrow, unlock, TempDir, PASSPHRASE};
use crate::network::NetworkMode;
use crate::wallet_lock::State;
use crate::{load_catalog, Node, NodeConfig};

fn open(dir: &TempDir) -> Node {
    let mut config = NodeConfig::offline(NetworkMode::Testnet4);
    config.escrow = unreachable_escrow();
    Node::open_with(&dir.0, load_catalog(NetworkMode::Testnet4).unwrap(), config).unwrap()
}

/// The phrase, receive descriptor, and store id of a set-up node.
fn identity(node: &Node) -> (String, String, String) {
    let (status, value) = request(node, "POST", "/wallet/phrase", &json!({"passphrase": PASSPHRASE}).to_string());
    assert!(status.contains("200"), "{value}");
    let external = node.buyer_wallet().watch.external.clone();
    (value["phrase"].as_str().unwrap().to_string(), external, format!("{:?}", node.own_store))
}

fn restore(node: &Node, body: Value) -> (String, Value) {
    request(node, "POST", "/wallet/restore", &body.to_string())
}

fn contains_word(path: &std::path::Path, phrase: &str) -> bool {
    let bytes = std::fs::read(path).unwrap_or_default();
    phrase.split(' ').any(|word| word.len() > 3 && bytes.windows(word.len()).any(|w| w == word.as_bytes()))
}

#[test]
fn a_new_install_restores_the_wallet_and_store_from_the_phrase() {
    let first = TempDir::new();
    let (phrase, external, store) = {
        let node = open(&first);
        unlock(&node);
        identity(&node)
    };

    let dir = TempDir::new();
    let node = open(&dir);
    let (_, info) = request(&node, "GET", "/wallet/restore", "");
    assert_eq!(info["state"], "setup");
    assert_eq!(info["confirmReplace"], false, "an untouched new wallet is not asked about");
    assert_eq!(info["pending"], false);
    assert_ne!(format!("{:?}", node.own_store), store);

    let typo = phrase.replacen(' ', " zzzz ", 1);
    let (status, value) = restore(&node, json!({"phrase": typo}));
    assert!(status.contains("400") && value["code"] == "invalid_phrase", "{status} {value}");
    let words: Vec<&str> = phrase.split(' ').collect();
    let mut swapped = words.clone();
    swapped.swap(0, 11);
    let swapped = swapped.join(" ");
    if crate::wallet_restore::normalize(&swapped).is_err() {
        let (status, value) = restore(&node, json!({"phrase": swapped}));
        assert!(status.contains("400"), "{value}");
        assert!(!value["error"].as_str().unwrap().contains(words[0]), "errors never quote the phrase");
    }
    let (status, value) = restore(&node, json!({"phrase": "", "extra": true}));
    assert!(status.contains("400"), "{value}");

    let shouted = format!("  {}  ", phrase.to_uppercase().replace(' ', "\n"));
    let (status, value) = restore(&node, json!({"phrase": shouted}));
    assert!(status.contains("200"), "{status} {value}");
    assert_eq!(value["restartRequired"], true);
    let staged = dir.0.join("wallets/node.restore/seed.obv");
    assert!(staged.exists());
    assert!(!contains_word(&staged, &phrase), "the staged phrase is sealed");
    assert_eq!(request(&node, "GET", "/wallet/restore", "").1["pending"], true);
    assert_eq!(node.lock.state(), State::Setup, "the running wallet is untouched until a restart");
    drop(node);

    let node = open(&dir);
    assert_eq!(request(&node, "GET", "/wallet/restore", "").1["pending"], false);
    assert_eq!(format!("{:?}", node.own_store), store, "the store key comes back at the first start");
    assert_eq!(node.buyer_wallet().watch.external, external);
    let replaced: Vec<_> = std::fs::read_dir(dir.0.join("wallets"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("node.replaced-"))
        .collect();
    assert_eq!(replaced.len(), 1, "the generated wallet is kept, not deleted");
    let (status, setup) = request(&node, "POST", "/setup", &json!({"passphrase": PASSPHRASE}).to_string());
    assert!(status.contains("200"), "{setup}");
    assert_eq!(setup["restored"], true);
    assert!(setup.get("phrase").is_none(), "a restored phrase is not shown again");
    assert_eq!(setup["lock"]["backupConfirmed"], true);
    assert!(!dir.0.join("wallets/node/restored").exists());
    assert!(!dir.0.join("wallets/node/seed.obv").exists(), "setup moved the phrase to the spend tier");
    assert_eq!(identity(&node), (phrase, external, store));
}

#[test]
fn replacing_a_wallet_in_use_needs_the_passphrase_and_a_confirmation() {
    let other = TempDir::new();
    let (phrase, external, store) = {
        let node = open(&other);
        unlock(&node);
        identity(&node)
    };

    let dir = TempDir::new();
    let node = open(&dir);
    unlock(&node);
    let (old_phrase, _, _) = identity(&node);
    let (_, info) = request(&node, "GET", "/wallet/restore", "");
    assert_eq!(info["confirmReplace"], true, "a wallet with a passphrase is in use");

    let (status, value) = restore(&node, json!({"phrase": phrase, "passphrase": PASSPHRASE}));
    assert!(status.contains("409") && value["code"] == "confirm_replace", "{status} {value}");
    let (status, value) = restore(&node, json!({"phrase": phrase, "passphrase": "not it at all", "confirmReplace": true}));
    assert!(status.contains("400") && value["code"] == "wrong_passphrase", "{status} {value}");
    let (status, value) = restore(&node, json!({"phrase": old_phrase, "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("409") && value["code"] == "same_phrase", "{status} {value}");
    node.lock.lock();
    let (status, _) = restore(&node, json!({"phrase": phrase, "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("423"));
    unlock(&node);
    assert!(!dir.0.join("wallets/node.restore").exists(), "nothing was staged by a refused request");

    let (status, value) = restore(&node, json!({"phrase": phrase, "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("200"), "{value}");
    let (status, value) = request(&node, "DELETE", "/wallet/restore", "");
    assert!(status.contains("200") && value["pending"] == false, "{value}");
    assert!(!dir.0.join("wallets/node.restore").exists());
    let (status, _) = restore(&node, json!({"phrase": phrase, "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("200"));
    drop(node);

    let node = open(&dir);
    assert_eq!(node.lock.state(), State::Locked, "the passphrase stays");
    assert_eq!(node.lock.backup_confirmed(), true, "a typed phrase counts as backed up");
    assert_eq!(format!("{:?}", node.own_store), store);
    assert_eq!(node.buyer_wallet().watch.external, external);
    unlock(&node);
    assert_eq!(identity(&node), (phrase, external, store));
    assert!(!dir.0.join("wallets/node/seed.obv").exists(), "unlock moved the phrase to the spend tier");
    let replaced = std::fs::read_dir(dir.0.join("wallets"))
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("node.replaced-"))
        .expect("the replaced wallet is kept");
    assert!(replaced.path().join("spend.obv").exists());
}

/// The public escrow keys this node hands out next, as buyer or vendor.
fn escrow_keys(node: &Node, count: u32) -> Vec<[u8; 33]> {
    (0..count)
        .map(|_| {
            let (index, domain) = {
                let mut wallet = node.buyer_wallet();
                (wallet.next_escrow_index().unwrap(), wallet.escrow_domain())
            };
            let secret = node.escrow_secret(&node.buyer_wallet(), index, domain).unwrap();
            bitcoin::secp256k1::PublicKey::from_secret_key(&bitcoin::secp256k1::Secp256k1::new(), &secret).serialize()
        })
        .collect()
}

fn disjoint(a: &[[u8; 33]], b: &[[u8; 33]], what: &str) {
    for key in b {
        assert!(!a.contains(key), "{what}: handed out an escrow key an earlier install already used");
    }
}

#[test]
fn a_restored_wallet_never_hands_out_an_escrow_key_an_earlier_install_used() {
    // The original install uses its first escrow keys, as buyer and as vendor.
    let first = TempDir::new();
    let (phrase, used) = {
        let node = open(&first);
        unlock(&node);
        let (phrase, _, _) = identity(&node);
        assert_eq!(node.buyer_wallet().escrow_domain(), None, "a wallet that was never restored keeps the original path");
        (phrase, escrow_keys(&node, 6))
    };

    // A fresh install restores the phrase and uses escrow keys.
    let dir = TempDir::new();
    let restored = {
        let node = open(&dir);
        let (status, value) = restore(&node, json!({"phrase": phrase}));
        assert!(status.contains("200"), "{status} {value}");
        drop(node);
        let node = open(&dir);
        let (status, setup) = request(&node, "POST", "/setup", &json!({"passphrase": PASSPHRASE}).to_string());
        assert!(status.contains("200"), "{setup}");
        assert_eq!(identity(&node).0, phrase);
        let domain = node.buyer_wallet().escrow_domain().expect("a restored wallet has its own escrow branch");
        let keys = escrow_keys(&node, 6);
        disjoint(&used, &keys, "fresh-install restore");
        drop(node);
        // The branch survives a restart.
        let node = open(&dir);
        unlock(&node);
        assert_eq!(node.buyer_wallet().escrow_domain(), Some(domain), "the escrow branch is kept across restarts");
        let more = escrow_keys(&node, 6);
        disjoint(&used, &more, "fresh-install restore after a restart");
        disjoint(&keys, &more, "escrow keys repeat within one install");
        [keys, more].concat()
    };

    // The same phrase restored again, over a wallet in use, gets a new branch.
    let node = open(&dir);
    unlock(&node);
    let (status, value) = restore(&node, json!({"phrase": fresh_phrase(), "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("200"), "{status} {value}");
    drop(node);
    let node = open(&dir);
    unlock(&node);
    let (status, value) = restore(&node, json!({"phrase": phrase, "passphrase": PASSPHRASE, "confirmReplace": true}));
    assert!(status.contains("200"), "{status} {value}");
    drop(node);
    let node = open(&dir);
    unlock(&node);
    assert_eq!(identity(&node).0, phrase);
    assert!(node.buyer_wallet().escrow_domain().is_some());
    let again = escrow_keys(&node, 6);
    disjoint(&used, &again, "second restore");
    disjoint(&restored, &again, "second restore vs first restore");
}

/// A fresh phrase from another new install, for moving the wallet away and back.
fn fresh_phrase() -> String {
    let other = TempDir::new();
    let n = open(&other);
    unlock(&n);
    identity(&n).0
}
