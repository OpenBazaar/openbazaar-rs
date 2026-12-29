//! Coin settings: defaults, persistence, last-coin refusal, and Monero-only catalog.

use std::fs;

use serde_json::json;

use crate::coins::{load, CoinSet};
use crate::harness::{fund_node_wallet, open_node, request, unreachable_escrow, MockChain, TempDir};
use crate::network::{NetworkMode, ServeOptions};

#[test]
fn a_missing_coins_file_keeps_every_coin_on() {
    let dir = TempDir::new();
    let coins = load(&dir.0);
    assert_eq!(coins, CoinSet::default());
    assert!(coins.bitcoin && coins.lightning && coins.monero && coins.zcash);
}

#[test]
fn leftover_rail_flags_do_not_block_a_monero_only_start() {
    let dir = TempDir::new();
    fs::create_dir_all(dir.0.join("testnet4")).unwrap();
    fs::write(
        dir.0.join("testnet4").join("coins.json"),
        r#"{"bitcoin":false,"lightning":false,"monero":true,"zcash":false}"#,
    )
    .unwrap();
    let data = dir.0.to_str().unwrap();
    let flags = [
        "--network",
        "testnet4",
        "--data-dir",
        data,
        "--lightning",
        "--xmr-daemon",
        "http://127.0.0.1:18081",
        "--zec-indexer",
        "https://zec.example.org",
    ];
    ServeOptions::parse(&flags.iter().map(|text| text.to_string()).collect::<Vec<_>>())
        .expect("disabled rails must not refuse startup");
    assert!(
        ServeOptions::parse(&["--lightning".into()]).is_err(),
        "Lightning still needs a proxy while Bitcoin is on"
    );
}

#[test]
fn guest_checkout_rail_names_follow_the_same_coin_switches() {
    let all = CoinSet::default();
    for rail in ["btc", "bitcoin", "ln", "lightning", "xmr", "monero", "zec", "zcash", "fiat", "card"] {
        assert!(all.allows_rail(rail), "{rail}");
    }
    let monero_only = CoinSet { bitcoin: false, lightning: true, monero: true, zcash: false };
    assert!(monero_only.allows_rail("xmr"));
    assert!(!monero_only.allows_rail("btc"));
    assert!(!monero_only.allows_rail("ln"), "Lightning needs Bitcoin");
    assert!(!monero_only.allows_rail("fiat"), "Card / Apple Pay settle as Bitcoin");
    assert!(!monero_only.allows_rail("card"));
    assert!(!monero_only.allows_rail("zec"));
    assert!(!all.allows_rail("doge"));
}

#[test]
fn coin_settings_persist_and_refuse_turning_the_last_coin_off() {
    let chain = MockChain::new();
    let dir = TempDir::new();
    let node = open_node(&dir.0, NetworkMode::Testnet4, &chain, 1, unreachable_escrow());
    let (status, coins) = request(&node, "GET", "/coins", "");
    assert!(status.contains("200"), "{status} {coins}");
    assert_eq!(coins["bitcoin"], true);
    assert_eq!(coins["restartRequired"], false);

    let (status, refused) = request(
        &node,
        "PUT",
        "/coins",
        &json!({"bitcoin": false, "lightning": false, "monero": false, "zcash": false}).to_string(),
    );
    assert!(status.contains("400"), "{status} {refused}");

    let (status, saved) = request(
        &node,
        "PUT",
        "/coins",
        &json!({"bitcoin": false, "lightning": true, "monero": true, "zcash": false}).to_string(),
    );
    assert!(status.contains("200"), "{status} {saved}");
    assert_eq!(saved["bitcoin"], false);
    assert_eq!(saved["lightning"], false, "Lightning cannot stay on without Bitcoin");
    assert_eq!(saved["monero"], true);
    assert_eq!(saved["restartRequired"], true);
    drop(node);

    let again = load(&dir.0);
    assert!(!again.bitcoin && !again.lightning && again.monero && !again.zcash);
    let text = fs::read_to_string(dir.0.join("coins.json")).unwrap();
    assert!(text.contains("\"monero\": true"), "{text}");
}

#[test]
fn monero_only_hides_bitcoin_on_the_catalog_and_refuses_a_bitcoin_checkout() {
    let chain = MockChain::new();
    let dir = TempDir::new();
    fs::create_dir_all(&dir.0).unwrap();
    fs::write(
        dir.0.join("coins.json"),
        r#"{"bitcoin":false,"lightning":false,"monero":true,"zcash":false}"#,
    )
    .unwrap();
    let node = open_node(&dir.0, NetworkMode::Testnet4, &chain, 1, unreachable_escrow());
    assert!(!node.bitcoin_on());
    assert!(node.monero_on());

    let (status, catalog) = request(&node, "GET", "/catalog", "");
    assert!(status.contains("200"), "{status}");
    assert_eq!(catalog["coins"]["bitcoin"], false);
    assert_eq!(catalog["coins"]["monero"], true);
    let listing = catalog["listings"].as_array().unwrap().iter().find(|item| item["seller"] == "Marlow Goods").unwrap();
    assert_eq!(listing["acceptsBtc"], false);
    assert_eq!(listing["acceptsLightning"], false);

    let hash = listing["hash"].as_str().unwrap();
    let (status, refused) = request(
        &node,
        "POST",
        "/checkout",
        &json!({
            "shipTo": {"name": "Ada Brooks", "street": "14 Larch Lane", "city": "Portland", "region": "Oregon", "postalCode": "97202"},
            "packages": [{"settlement": "direct", "lines": [{"listingHash": hash, "quantity": 1}]}]
        })
        .to_string(),
    );
    assert!(status.contains("400"), "{status} {refused}");
    assert!(
        refused["error"].as_str().unwrap_or("").contains("Bitcoin is off")
            || refused.to_string().contains("Bitcoin is off"),
        "{refused}"
    );

    let reads = chain.tip_reads();
    node.watch_once().unwrap();
    assert_eq!(chain.tip_reads(), reads, "a Monero-only node does not ask the Bitcoin chain for a tip");
}

#[test]
fn bitcoin_stays_on_when_the_wallet_still_holds_funds() {
    let chain = MockChain::new();
    let dir = TempDir::new();
    let node = open_node(&dir.0, NetworkMode::Testnet4, &chain, 1, unreachable_escrow());
    fund_node_wallet(&node, &chain, 50_000);
    node.sync_buyer_wallet().unwrap();
    let (status, refused) = request(
        &node,
        "PUT",
        "/coins",
        &json!({"bitcoin": false, "lightning": false, "monero": true, "zcash": false}).to_string(),
    );
    assert!(status.contains("409"), "{status} {refused}");
    assert_eq!(request(&node, "GET", "/coins", "").1["bitcoin"], true);
}
