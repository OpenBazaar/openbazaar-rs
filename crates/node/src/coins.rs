//! Which payment coins this node uses.
//!
//! Settings live in `coins.json` in the data dir. A missing file means every
//! coin stays on, so an existing install keeps the behavior it already had.
//! At least one of Bitcoin, Monero, and Zcash stays enabled. Lightning is a
//! Bitcoin rail: it cannot stay on when Bitcoin is off.
//!
//! Guest checkout names the same four rails (`btc`, `ln`, `xmr`, `zec`).
//! Card / Apple Pay (`fiat`, `card`) settle as Bitcoin, so they follow the
//! Bitcoin switch.
//!
//! Disabling a coin hides it in the shop and, after the next node start,
//! stops that coin's network work. A coin with funds, or with an open order,
//! sale, or escrow, cannot be turned off.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::http::{json_body, json_error, local_guard, Client};
use crate::watch::{COMPLETED, DECLINED, PAID, RELEASED, SETTLED, SHIPPED};
use crate::Node;

const FILE: &str = "coins.json";

/// The four payment rails the shop can turn on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoinSet {
    pub bitcoin: bool,
    pub lightning: bool,
    pub monero: bool,
    pub zcash: bool,
}

impl Default for CoinSet {
    fn default() -> Self {
        Self { bitcoin: true, lightning: true, monero: true, zcash: true }
    }
}

impl CoinSet {
    pub fn any_on(self) -> bool {
        self.bitcoin || self.monero || self.zcash
    }

    /// Whether this node still uses the rail named by checkout or the gateway.
    /// Unknown names are refused. `fiat` and `card` are Bitcoin.
    pub fn allows_rail(self, rail: &str) -> bool {
        match rail.trim().to_ascii_lowercase().as_str() {
            "" | "btc" | "bitcoin" | "onchain" | "on-chain" | "fiat" | "card" => self.bitcoin,
            "ln" | "lightning" => self.bitcoin && self.lightning,
            "xmr" | "monero" => self.monero,
            "zec" | "zcash" => self.zcash,
            _ => false,
        }
    }

    fn normalized(mut self) -> Self {
        if !self.bitcoin {
            self.lightning = false;
        }
        self
    }

    pub fn to_json(self) -> Value {
        json!({
            "bitcoin": self.bitcoin,
            "lightning": self.lightning,
            "monero": self.monero,
            "zcash": self.zcash,
        })
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let flag = |key: &str, default: bool| match value.get(key) {
            None => Ok(default),
            Some(Value::Bool(on)) => Ok(*on),
            Some(_) => Err(format!("{key} must be true or false.")),
        };
        Ok(Self {
            bitcoin: flag("bitcoin", true)?,
            lightning: flag("lightning", true)?,
            monero: flag("monero", true)?,
            zcash: flag("zcash", true)?,
        }
        .normalized())
    }
}

/// Read `coins.json`. A missing or unreadable file keeps every coin on.
pub fn load(dir: &Path) -> CoinSet {
    let path = dir.join(FILE);
    let Ok(text) = fs::read_to_string(&path) else {
        return CoinSet::default();
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| CoinSet::from_json(&value).ok())
        .unwrap_or_default()
}

fn save(dir: &Path, coins: CoinSet) -> Result<(), String> {
    let path = dir.join(FILE);
    let tmp = dir.join("coins.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&coins.to_json()).map_err(|err| err.to_string())?)
        .map_err(|err| err.to_string())?;
    fs::rename(&tmp, &path).map_err(|err| err.to_string())
}

pub(crate) struct CoinState {
    pub current: Mutex<CoinSet>,
    pub started: CoinSet,
    dir: PathBuf,
}

impl CoinState {
    pub(crate) fn open(dir: &Path) -> Self {
        let started = load(dir);
        Self { current: Mutex::new(started), started, dir: dir.to_path_buf() }
    }

    pub(crate) fn get(&self) -> CoinSet {
        *self.current.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl Node {
    pub(crate) fn coins(&self) -> CoinSet {
        self.coins.get()
    }

    pub(crate) fn bitcoin_on(&self) -> bool {
        self.coins().bitcoin
    }

    pub(crate) fn lightning_on(&self) -> bool {
        let coins = self.coins();
        coins.bitcoin && coins.lightning
    }

    pub(crate) fn monero_on(&self) -> bool {
        self.coins().monero
    }

    pub(crate) fn zcash_on(&self) -> bool {
        self.coins().zcash
    }

    /// Guest checkout and the shop share these rail names.
    pub(crate) fn rail_on(&self, rail: &str) -> bool {
        self.coins().allows_rail(rail)
    }

    /// What the store named `seller` signed about on-chain Bitcoin.
    pub(crate) fn accepts_bitcoin(&self, seller: &str) -> bool {
        self.catalog()
            .stores
            .iter()
            .find(|store| store.name == seller)
            .map(|store| store.details.as_ref().map_or(true, |details| details.accepts_bitcoin))
            .unwrap_or(true)
    }

    pub(crate) fn coins_value(&self) -> Value {
        let current = self.coins();
        let started = self.coins.started;
        json!({
            "bitcoin": current.bitcoin,
            "lightning": current.lightning,
            "monero": current.monero,
            "zcash": current.zcash,
            "started": started.to_json(),
            "restartRequired": current != started,
            "network": {
                "bitcoin": started.bitcoin,
                "lightning": started.bitcoin && started.lightning,
                "monero": started.monero,
                "zcash": started.zcash,
            },
        })
    }

    pub(crate) fn set_coins(&self, next: CoinSet) -> Result<Value, (u16, String)> {
        let next = next.normalized();
        if !next.any_on() {
            return Err((400, "Keep at least one of Bitcoin, Monero, or Zcash on.".into()));
        }
        if next.lightning && !next.bitcoin {
            return Err((400, "Lightning needs Bitcoin. Turn Bitcoin on first.".into()));
        }
        let current = self.coins();
        if current.bitcoin && !next.bitcoin {
            self.refuse_disable_bitcoin()?;
        }
        if current.lightning && !next.lightning {
            self.refuse_disable_lightning()?;
        }
        if current.monero && !next.monero {
            self.refuse_disable_monero()?;
        }
        if current.zcash && !next.zcash {
            self.refuse_disable_zcash()?;
        }
        save(&self.coins.dir, next).map_err(|err| (500, err))?;
        *self.coins.current.lock().unwrap_or_else(|err| err.into_inner()) = next;
        self.drop_declined_store_rails(current, next);
        Ok(self.coins_value())
    }

    /// A store cannot keep taking a coin this node just turned off.
    fn drop_declined_store_rails(&self, current: CoinSet, next: CoinSet) {
        if current.bitcoin && !next.bitcoin {
            let _ = self.set_accepts_bitcoin(false);
        }
        if current.monero && !next.monero {
            if let Some(store) = self.own_record() {
                let _ = self.set_accepts_xmr(&store.name, false);
            }
        }
        if current.lightning && !next.lightning {
            if let Some(store) = self.own_record() {
                let _ = self.set_accepts_lightning(&store.name, false, false);
            }
        }
        if current.zcash && !next.zcash {
            if let Some(store) = self.own_record() {
                let _ = self.set_accepts_zec(&store.name, false);
            }
        }
    }

    fn refuse_disable_bitcoin(&self) -> Result<(), (u16, String)> {
        let wallet = self.buyer_wallet();
        if wallet.balance().total().to_sat() > 0 {
            return Err((409, "This Bitcoin wallet still has funds. Send them out before turning Bitcoin off.".into()));
        }
        drop(wallet);
        for wallet in self.store_wallets.values() {
            if wallet.lock().unwrap_or_else(|err| err.into_inner()).balance().total().to_sat() > 0 {
                return Err((409, "A store Bitcoin wallet still has funds. Send them out before turning Bitcoin off.".into()));
            }
        }
        if self.open_on_rail("btc") || self.has_open_escrow() {
            return Err((409, "An open Bitcoin order, sale, or escrow is still using this coin.".into()));
        }
        Ok(())
    }

    fn refuse_disable_lightning(&self) -> Result<(), (u16, String)> {
        if let Some(rail) = self.ln.rail() {
            let balances = rail.balances();
            if balances.lightning_sats > 0 || balances.onchain_total_sats > 0 {
                return Err((409, "This Lightning wallet still has funds. Close channels and sweep them before turning Lightning off.".into()));
            }
        }
        if self.open_on_rail("ln") {
            return Err((409, "An open Lightning order or sale is still using this coin.".into()));
        }
        Ok(())
    }

    fn refuse_disable_monero(&self) -> Result<(), (u16, String)> {
        if let Some(wallet) = self.xmr.buyer().wallet.as_ref() {
            let balance = wallet.balance();
            if balance.unlocked > 0 || balance.pending > 0 {
                return Err((409, "This Monero wallet still has funds. Send them out before turning Monero off.".into()));
            }
        }
        if self.open_on_rail("xmr") {
            return Err((409, "An open Monero order or sale is still using this coin.".into()));
        }
        Ok(())
    }

    fn refuse_disable_zcash(&self) -> Result<(), (u16, String)> {
        if let Some(wallet) = self.zec.own().wallet.as_ref() {
            let balance = wallet.balance();
            if balance.confirmed > 0 || balance.pending > 0 {
                return Err((409, "This Zcash wallet still has funds. Send them out before turning Zcash off.".into()));
            }
        }
        if self.open_on_rail("zec") {
            return Err((409, "An open Zcash order or sale is still using this coin.".into()));
        }
        Ok(())
    }

    fn open_on_rail(&self, rail: &str) -> bool {
        let orders = self.orders();
        for order in orders.on_network() {
            if settled(&order.status) {
                continue;
            }
            if order_rail(order.payment.as_ref()) == rail {
                return true;
            }
        }
        drop(orders);
        let sales = self.sales.lock().unwrap_or_else(|err| err.into_inner());
        let open = sales.list().any(|sale| {
            let status = sale["status"].as_str().unwrap_or("");
            !settled(status) && order_rail(sale.get("payment")) == rail
        });
        open
    }

    fn has_open_escrow(&self) -> bool {
        self.orders().on_network().any(|order| order.settlement == "escrow" && !settled(&order.status))
    }

    /// Sign the own store again so it takes or declines on-chain Bitcoin.
    pub(crate) fn set_accepts_bitcoin(&self, accept: bool) -> Result<(), crate::xmr::AcceptError> {
        use crate::xmr::AcceptError;
        if accept && !self.bitcoin_on() {
            return Err(AcceptError::Off);
        }
        let store = self.own_record().ok_or_else(|| AcceptError::Unknown("Save the store once before choosing what it accepts.".into()))?;
        if !accept {
            let details = store.details.as_ref();
            let other = details.is_some_and(|d| d.accepts_xmr || d.accepts_lightning || d.accepts_zec);
            if !other {
                return Err(AcceptError::Failed("Keep at least one payment coin on this store.".into()));
            }
        }
        let secret = self.store_secret(&store.id).ok_or(AcceptError::Locked)?;
        let rating = store.rating.unwrap_or(openbazaar_protocol::ContentRating::General);
        let rails = crate::own_store::Rails { bitcoin: accept, ..crate::own_store::Rails::of(Some(&store)) };
        self.publish_own(rating, rails, &secret).map_err(|err| AcceptError::Failed(err.to_string()))
    }
}

fn settled(status: &str) -> bool {
    matches!(status, PAID | COMPLETED | DECLINED | RELEASED | SETTLED | SHIPPED)
}

fn order_rail(payment: Option<&Value>) -> &str {
    payment.and_then(|payment| payment["rail"].as_str()).unwrap_or("btc")
}

pub(crate) fn response(
    node: &Node,
    client: &Client,
    head: &str,
    method: &str,
    path: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Option<Vec<u8>> {
    if path != "/coins" && path != "/coins/store" {
        return None;
    }
    if let Err(response) = local_guard(node, client, head, origin) {
        return Some(response);
    }
    Some(match (method, path) {
        ("GET", "/coins") => json_body("200 OK", &node.coins_value(), origin),
        ("PUT", "/coins") => match read_coins(body) {
            Ok(coins) => match node.set_coins(coins) {
                Ok(value) => json_body("200 OK", &value, origin),
                Err((409, message)) => json_error("409 Conflict", &message, origin),
                Err((400, message)) => json_error("400 Bad Request", &message, origin),
                Err((_, message)) => json_error("500 Internal Server Error", &message, origin),
            },
            Err(message) => json_error("400 Bad Request", &message, origin),
        },
        ("PUT", "/coins/store") => match read_store(body) {
            Ok((accept,)) => match node.set_accepts_bitcoin(accept) {
                Ok(()) => json_body("200 OK", &node.coins_value(), origin),
                Err(crate::xmr::AcceptError::Locked) => json_error("423 Locked", "Unlock the wallet to sign the store record.", origin),
                Err(crate::xmr::AcceptError::Off) => json_error("409 Conflict", "Bitcoin is off on this node.", origin),
                Err(crate::xmr::AcceptError::Unknown(message) | crate::xmr::AcceptError::Failed(message)) => {
                    json_error("400 Bad Request", &message, origin)
                }
            },
            Err(message) => json_error("400 Bad Request", &message, origin),
        },
        _ => json_error("405 Method Not Allowed", "That method is not allowed.", origin),
    })
}

/// `acceptsBtc` on each listing, and the node's coin settings.
pub(crate) fn add_btc_flags(node: &Node, value: &mut Value) {
    if let Some(listings) = value["listings"].as_array_mut() {
        for listing in listings {
            let seller = listing["seller"].as_str().unwrap_or_default();
            listing["acceptsBtc"] = json!(node.bitcoin_on() && node.accepts_bitcoin(seller));
        }
    }
    if let Some(stores) = value["stores"].as_array_mut() {
        for store in stores {
            let name = store["name"].as_str().unwrap_or_default();
            store["acceptsBtc"] = json!(node.accepts_bitcoin(name));
        }
    }
    value["coins"] = node.coins_value();
}

fn read_coins(body: &[u8]) -> Result<CoinSet, String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| "The request could not be read.".to_string())?;
    CoinSet::from_json(&value)
}

fn read_store(body: &[u8]) -> Result<(bool,), String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| "The request could not be read.".to_string())?;
    let Some(map) = value.as_object() else {
        return Err("That field is not part of this request.".into());
    };
    if map.keys().any(|key| key != "accept") {
        return Err("That field is not part of this request.".into());
    }
    match map.get("accept") {
        Some(Value::Bool(accept)) => Ok((*accept,)),
        _ => Err("accept must be true or false.".into()),
    }
}

