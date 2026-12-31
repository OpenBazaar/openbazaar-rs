//! Restore the node wallet from a BIP 39 recovery phrase.
//!
//! | route | state | body | answer |
//! |---|---|---|---|
//! | `GET /wallet/restore` | any | | what a restore would replace, and whether one is waiting for a restart |
//! | `POST /wallet/restore` | setup or unlocked | `{phrase, passphrase?, confirmReplace?}` | `{pending, restartRequired}` |
//! | `DELETE /wallet/restore` | any | | `{pending: false}` |
//!
//! A restore never edits the wallet the node is running. The phrase is sealed
//! with the vault key into `wallets/node.restore/seed.obv`, the same tier a new
//! install keeps its first phrase in, and the next start swaps that folder in
//! before any wallet opens ([`apply_staged`]). The wallet it replaces is moved
//! to `wallets/node.replaced-<unix time>`, still sealed, and never deleted. The
//! chain filter cache is dropped so the restored addresses are scanned from the
//! wallet start height again.
//!
//! After the swap the restored phrase follows the path of any phrase made
//! while locked: the next passphrase setup or unlock moves it into the spend
//! tier (`spend.obv`). The user typed the phrase, so the backup counts as
//! confirmed (the `restored` marker, which holds nothing secret).
//!
//! Replacing a wallet that has a passphrase, coins, history, or listings needs
//! `confirmReplace: true`, and a wallet with a passphrase needs it again.
//! Paired devices cannot reach these routes (`remote::policy`). Nothing here
//! logs the phrase or puts it in an error.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bdk_wallet::keys::bip39::{Language, Mnemonic};
use serde_json::{json, Map, Value};
use zeroize::Zeroizing;

use crate::http::{json_body, json_error, local_guard, Client};
use crate::lock_http::lock_error;
use crate::vault::{write_secret, Vault};
use crate::wallet_keys::{self, SEED_FILE};
use crate::wallet_lock::{LockError, State, WalletLock};
use crate::{Error, Node};

/// The staged wallet folder, next to `wallets/node`.
pub(crate) const STAGED: &str = "node.restore";
/// In a restored wallet folder until its backup is marked confirmed.
pub(crate) const MARKER: &str = "restored";
const NODE_WALLET: &str = "node";
const WORD_COUNTS: [usize; 5] = [12, 15, 18, 21, 24];
const MAX_BODY: usize = 4 * 1024;

pub(crate) enum Route {
    Info,
    Stage,
    Cancel,
}

pub(crate) enum RestoreError {
    /// 400: the phrase or the request is not usable. Never quotes the phrase.
    Invalid(String),
    /// 409: replacing the current wallet needs `confirmReplace`.
    Confirm,
    /// 409: the phrase is the one this wallet already uses.
    Same,
    Lock(LockError),
    Failed(String),
}

impl From<LockError> for RestoreError {
    fn from(err: LockError) -> Self {
        RestoreError::Lock(err)
    }
}

impl From<Error> for RestoreError {
    fn from(err: Error) -> Self {
        RestoreError::Failed(err.to_string())
    }
}

/// Lowercase the words, drop list numbering (`1.` or `1)`) and extra spaces, and
/// check the count, each word, and the checksum. Errors name a word by its
/// position, never by what was typed.
pub(crate) fn normalize(input: &str) -> Result<Zeroizing<String>, String> {
    let words: Zeroizing<Vec<String>> = Zeroizing::new(
        input
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(|token| token.trim_matches(|c: char| c == '.' || c == ')' || c == '('))
            .filter(|token| !token.is_empty() && !token.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_lowercase)
            .collect(),
    );
    if words.is_empty() {
        return Err("Enter your recovery phrase.".into());
    }
    if !WORD_COUNTS.contains(&words.len()) {
        return Err(format!(
            "A recovery phrase has 12 or 24 words. This has {}.",
            words.len()
        ));
    }
    if let Some(position) = words.iter().position(|word| Language::English.find_word(word).is_none()) {
        return Err(format!(
            "Word {} is not in the recovery word list. Check its spelling.",
            position + 1
        ));
    }
    let phrase = Zeroizing::new(words.join(" "));
    Mnemonic::parse_in_normalized(Language::English, &phrase).map_err(|_| {
        "Every word is in the list, but the words do not form a valid recovery phrase. Check their order and spelling.".to_string()
    })?;
    Ok(phrase)
}

fn staged(wallets: &Path) -> PathBuf {
    wallets.join(STAGED)
}

/// Overwrite and remove a staged restore, if there is one.
pub(crate) fn discard(wallets: &Path) -> Result<(), Error> {
    let dir = staged(wallets);
    if !dir.exists() {
        return Ok(());
    }
    let seed = dir.join(SEED_FILE);
    if let Ok(meta) = fs::metadata(&seed) {
        let _ = fs::write(&seed, vec![0u8; meta.len() as usize]);
    }
    fs::remove_dir_all(&dir).map_err(|err| Error::Detail(format!("{} could not be removed: {err}", dir.display())))
}

/// At start, before any wallet opens: swap a staged restore in. The old
/// wallet folder is kept as `wallets/node.replaced-<unix time>`. Returns the
/// folder it was moved to, or `None` when nothing was staged.
pub(crate) fn apply_staged(data_dir: &Path) -> Result<Option<PathBuf>, Error> {
    let wallets = data_dir.join("wallets");
    let dir = staged(&wallets);
    if !dir.join(SEED_FILE).exists() {
        if dir.exists() {
            discard(&wallets)?;
        }
        return Ok(None);
    }
    let io = |err: std::io::Error| Error::Detail(err.to_string());
    let live = wallets.join(NODE_WALLET);
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut backup = wallets.join(format!("node.replaced-{stamp}"));
    let mut n = 1;
    while backup.exists() {
        backup = wallets.join(format!("node.replaced-{stamp}-{n}"));
        n += 1;
    }
    if live.exists() {
        fs::rename(&live, &backup).map_err(io)?;
    }
    fs::rename(&dir, &live).map_err(io)?;
    let filters = data_dir.join("filters");
    if filters.exists() {
        fs::remove_dir_all(&filters).map_err(io)?;
    }
    eprintln!(
        "ob-node: the node wallet was restored from a recovery phrase; the wallet it replaced is kept in {}",
        backup.display()
    );
    Ok(Some(backup))
}

/// At start, right after the node wallet opens: a restored wallet gets its own
/// random escrow branch, so the escrow keys it hands out never repeat one an
/// earlier install of the same phrase used (see Seed::restored_escrow_key).
/// The branch is kept in state.obv, so later starts keep it.
pub(crate) fn start_escrow_domain(wallet: &mut crate::wallet::NodeWallet) -> Result<(), Error> {
    if wallet.dir.join(MARKER).exists() {
        wallet.start_escrow_domain()?;
    }
    Ok(())
}

/// At start, once the lock is open: a restored wallet in a node that already
/// has a passphrase counts as backed up. Before setup the marker waits for
/// [`Node::setup_wallet`].
pub(crate) fn settle_marker(wallet_dir: &Path, lock: &WalletLock) -> Result<(), Error> {
    let marker = wallet_dir.join(MARKER);
    if !marker.exists() || lock.state() == State::Setup {
        return Ok(());
    }
    lock.mark_backup_confirmed().map_err(|err| Error::Detail(format!("{err:?}")))?;
    fs::remove_file(&marker).map_err(|err| Error::Detail(err.to_string()))
}

/// Setup of a restored wallet: mark the backup confirmed and drop the marker.
/// `true` when the wallet in `wallet_dir` was restored.
pub(crate) fn finish_restored_setup(wallet_dir: &Path, lock: &WalletLock) -> Result<bool, LockError> {
    let marker = wallet_dir.join(MARKER);
    if !marker.exists() {
        return Ok(false);
    }
    lock.mark_backup_confirmed()?;
    fs::remove_file(&marker).map_err(|err| LockError::Failed(err.to_string()))?;
    Ok(true)
}

fn phrase_text(bytes: Vec<u8>) -> Result<Zeroizing<String>, Error> {
    String::from_utf8(bytes)
        .map(Zeroizing::new)
        .map_err(|_| Error::Detail("the backup phrase could not be read".into()))
}

impl Node {
    fn wallets_dir(&self) -> PathBuf {
        self.data_dir.join("wallets")
    }

    pub(crate) fn restore_pending(&self) -> bool {
        staged(&self.wallets_dir()).join(SEED_FILE).exists()
    }

    /// What a restore would replace.
    pub(crate) fn restore_info(&self) -> Value {
        let (balance, transactions) = {
            let wallet = self.buyer_wallet();
            (wallet.wallet.balance().total().to_sat(), wallet.wallet.transactions().count())
        };
        let listings = self.own_listings().current().count();
        let state = self.lock.state();
        let confirm = state != State::Setup || balance > 0 || transactions > 0 || listings > 0;
        json!({
            "pending": self.restore_pending(),
            "restored": self.buyer_wallet().dir.join(MARKER).exists(),
            "state": state.as_str(),
            "network": self.network.as_str(),
            "confirmReplace": confirm,
            "current": {
                "balanceSats": balance,
                "transactions": transactions,
                "listings": listings,
                "hasPassphrase": state != State::Setup,
                "backupConfirmed": self.lock.backup_confirmed(),
            },
            "wordCounts": WORD_COUNTS,
        })
    }

    /// The phrase of the running node wallet, from whichever tier holds it.
    fn current_phrase(&self, dir: &Path) -> Result<Option<Zeroizing<String>>, Error> {
        if let Some(bytes) = self.lock.vault().read_sealed(&dir.join(SEED_FILE))? {
            return phrase_text(bytes).map(Some);
        }
        match self.lock.spend_key() {
            Ok(key) => wallet_keys::read_phrase(dir, &key).map(Some),
            Err(_) => Ok(None),
        }
    }

    /// `POST /wallet/restore`: check the phrase and stage it for the next start.
    pub(crate) fn stage_restore(&self, phrase: &str, passphrase: &str, confirm: bool) -> Result<Value, RestoreError> {
        let phrase = normalize(phrase).map_err(RestoreError::Invalid)?;
        match self.lock.state() {
            State::Setup => {}
            State::Locked => return Err(LockError::Locked(State::Locked).into()),
            State::Unlocked => self.lock.verify(passphrase)?,
        }
        let dir = self.buyer_wallet().dir.clone();
        if self.current_phrase(&dir)?.is_some_and(|current| current.as_str() == phrase.as_str()) {
            return Err(RestoreError::Same);
        }
        if self.restore_info()["confirmReplace"] == true && !confirm {
            return Err(RestoreError::Confirm);
        }
        let wallets = self.wallets_dir();
        discard(&wallets)?;
        let target = staged(&wallets);
        fs::create_dir_all(&target).map_err(|err| Error::Detail(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).map_err(|err| Error::Detail(err.to_string()))?;
        }
        let vault: &Vault = self.lock.vault();
        let seed = target.join(SEED_FILE);
        vault.write_sealed(&seed, phrase.as_bytes())?;
        let back = vault.read_sealed(&seed)?.map(Zeroizing::new);
        if back.as_deref().map(Vec::as_slice) != Some(phrase.as_bytes()) {
            discard(&wallets)?;
            return Err(RestoreError::Failed("the staged phrase did not read back".into()));
        }
        write_secret(&target.join(MARKER), b"")?;
        eprintln!("ob-node: a wallet restore is staged; it takes effect when the node starts again");
        Ok(json!({ "pending": true, "restartRequired": true }))
    }
}

fn read_body(body: &[u8], origin: Option<&str>) -> Result<Map<String, Value>, Vec<u8>> {
    if body.len() > MAX_BODY {
        return Err(json_error("400 Bad Request", "That request is too large.", origin));
    }
    let allowed = ["phrase", "passphrase", "confirmReplace"];
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) if map.keys().all(|key| allowed.contains(&key.as_str())) => Ok(map),
        _ => Err(json_error("400 Bad Request", "The request could not be read.", origin)),
    }
}

pub(crate) fn response(node: &Node, client: &Client, head: &str, route: Route, body: &[u8], origin: Option<&str>) -> Vec<u8> {
    if let Err(response) = local_guard(node, client, head, origin) {
        return response;
    }
    match route {
        Route::Info => json_body("200 OK", &node.restore_info(), origin),
        Route::Cancel => match discard(&node.wallets_dir()) {
            Ok(()) => json_body("200 OK", &node.restore_info(), origin),
            Err(err) => {
                eprintln!("ob-node: wallet restore: {err}");
                json_error("500 Internal Server Error", "The waiting restore could not be removed.", origin)
            }
        },
        Route::Stage => {
            let map = match read_body(body, origin) {
                Ok(map) => map,
                Err(response) => return response,
            };
            let text = |key: &str| map.get(key).and_then(Value::as_str).unwrap_or("");
            let confirm = map.get("confirmReplace") == Some(&Value::Bool(true));
            match node.stage_restore(text("phrase"), text("passphrase"), confirm) {
                Ok(value) => json_body("200 OK", &value, origin),
                Err(RestoreError::Invalid(message)) => json_body(
                    "400 Bad Request",
                    &json!({ "error": message, "code": "invalid_phrase" }),
                    origin,
                ),
                Err(RestoreError::Confirm) => json_body(
                    "409 Conflict",
                    &json!({
                        "error": "Restoring replaces the wallet this node uses now. Confirm that you want to replace it.",
                        "code": "confirm_replace",
                    }),
                    origin,
                ),
                Err(RestoreError::Same) => json_body(
                    "409 Conflict",
                    &json!({ "error": "This node already uses that recovery phrase.", "code": "same_phrase" }),
                    origin,
                ),
                Err(RestoreError::Lock(err)) => lock_error(err, origin),
                Err(RestoreError::Failed(detail)) => {
                    eprintln!("ob-node: wallet restore: {detail}");
                    json_error(
                        "500 Internal Server Error",
                        "The restore could not be saved. Details are in the node log.",
                        origin,
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[test]
    fn phrases_are_normalized_and_checked_without_echoing_words() {
        assert_eq!(normalize(PHRASE).unwrap().as_str(), PHRASE);
        let messy = "  1. Abandon 2) abandon\nabandon, abandon abandon abandon\tabandon abandon abandon abandon abandon ABOUT ";
        assert_eq!(normalize(messy).unwrap().as_str(), PHRASE);
        assert_eq!(normalize("").unwrap_err(), "Enter your recovery phrase.");
        assert!(normalize("abandon abandon abandon").unwrap_err().contains("This has 3."));
        let typo = PHRASE.replacen("about", "aboutt", 1);
        let err = normalize(&typo).unwrap_err();
        assert!(err.starts_with("Word 12 "), "{err}");
        assert!(!err.contains("aboutt"));
        let checksum = PHRASE.replacen("about", "abandon", 1);
        assert!(normalize(&checksum).unwrap_err().contains("do not form a valid recovery phrase"));
        let long = "abandon ".repeat(23) + "art";
        assert_eq!(normalize(&long).unwrap().split(' ').count(), 24);
    }
}
