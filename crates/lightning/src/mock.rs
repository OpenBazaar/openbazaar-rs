//! An in-memory [`LightningRail`] for offline tests.
//!
//! Invoices are real signed BOLT 11 strings, so [`crate::decode_invoice`]
//! reads them. Mocks made with [`MockRail::linked`] share one ledger: paying
//! an invoice one of them issued settles it on the issuer. `inbound_sats`
//! starts at zero, so every invoice is a just-in-time one while an LSP is
//! set; [`MockRail::set_lsp_fee`] chooses what the "LSP" keeps, and
//! [`MockRail::set_inbound_sats`] gives the mock channel room instead.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ldk_node::bitcoin::hashes::{sha256, Hash};
use ldk_node::bitcoin::secp256k1::{Secp256k1, SecretKey};
use ldk_node::bitcoin::Network;
use ldk_node::lightning_invoice::{Currency, InvoiceBuilder, PaymentSecret};
use rand::RngCore;

use crate::config::PeerAddress;
use crate::rail::{
    decode_invoice, is_transient_ln_error, Balances, Channel, Incoming, IssuedInvoice, LightningRail, LnError, NodeInfo,
    Outgoing,
};

#[derive(Default)]
struct Ledger {
    /// payment hash -> (issuer id, amount, state)
    invoices: HashMap<String, (usize, u64, Incoming)>,
    preimages: HashMap<String, [u8; 32]>,
    next_id: usize,
}

struct State {
    outgoing: HashMap<String, Outgoing>,
    lightning_sats: u64,
    lsp_fee_msat: u64,
    lsp: bool,
    lsp_connected: bool,
    running: bool,
    fail_pay: Option<LnError>,
    fail_receive: VecDeque<LnError>,
    receive_delay: Option<Duration>,
    channels: Vec<Channel>,
    onchain_sats: u64,
    onchain_sends: Vec<(String, Option<u64>)>,
}

pub struct MockRail {
    id: usize,
    key: SecretKey,
    network: Network,
    ledger: Arc<Mutex<Ledger>>,
    state: Mutex<State>,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

impl MockRail {
    pub fn new(network: Network) -> Self {
        Self::on(network, Arc::default())
    }

    /// Another mock on the same ledger as `self`.
    pub fn linked(&self) -> Self {
        Self::on(self.network, Arc::clone(&self.ledger))
    }

    fn on(network: Network, ledger: Arc<Mutex<Ledger>>) -> Self {
        let id = {
            let mut ledger = guard(&ledger);
            ledger.next_id += 1;
            ledger.next_id
        };
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        Self {
            id,
            key: SecretKey::from_slice(&bytes).expect("32 random bytes are a key"),
            network,
            ledger,
            state: Mutex::new(State {
                outgoing: HashMap::new(),
                lightning_sats: 0,
                lsp_fee_msat: 0,
                lsp: true,
                lsp_connected: true,
                running: true,
                fail_pay: None,
                fail_receive: VecDeque::new(),
                receive_delay: None,
                channels: Vec::new(),
                onchain_sats: 0,
                onchain_sends: Vec::new(),
            }),
        }
    }

    pub fn set_lightning_sats(&self, sats: u64) {
        guard(&self.state).lightning_sats = sats;
    }

    /// A usable channel with `sats` of inbound room: invoices up to that need no LSP.
    pub fn set_inbound_sats(&self, sats: u64) {
        let mut state = guard(&self.state);
        let id = (state.channels.len() + 1).to_string();
        state.channels.push(Channel {
            id,
            peer: "02".to_string() + &"22".repeat(32),
            capacity_sats: sats,
            outbound_msat: 0,
            inbound_msat: sats * 1_000,
            ready: true,
            usable: true,
            funding_txid: None,
        });
    }

    pub fn set_lsp_fee(&self, msat: u64) {
        guard(&self.state).lsp_fee_msat = msat;
    }

    pub fn set_lsp(&self, on: bool) {
        let mut state = guard(&self.state);
        state.lsp = on;
        if !on {
            state.lsp_connected = false;
        }
    }

    pub fn set_lsp_connected(&self, on: bool) {
        guard(&self.state).lsp_connected = on;
    }

    /// Queue errors returned by the next `receive` calls (then succeed).
    pub fn fail_next_receives(&self, errs: impl IntoIterator<Item = LnError>) {
        guard(&self.state).fail_receive.extend(errs);
    }

    /// Block the next `receive` call for `delay` (for invoice timeout tests).
    pub fn set_receive_delay(&self, delay: Option<Duration>) {
        guard(&self.state).receive_delay = delay;
    }

    pub fn set_onchain_sats(&self, sats: u64) {
        guard(&self.state).onchain_sats = sats;
    }

    /// Each on-chain send so far: the address, and the amount (`None` for a sweep).
    pub fn onchain_sends(&self) -> Vec<(String, Option<u64>)> {
        guard(&self.state).onchain_sends.clone()
    }

    pub fn fail_next_pay(&self, err: LnError) {
        guard(&self.state).fail_pay = Some(err);
    }

    /// Settle an invoice this mock issued, as if an outside wallet paid it.
    pub fn settle(&self, payment_hash: &str) -> bool {
        let fee = guard(&self.state).lsp_fee_msat;
        let mut ledger = guard(&self.ledger);
        match ledger.invoices.get_mut(payment_hash) {
            Some((issuer, amount, state)) if *issuer == self.id && *state == Incoming::Pending => {
                *state = Incoming::Paid { received_msat: amount.saturating_sub(fee), lsp_fee_msat: fee, at: now() };
                true
            }
            _ => false,
        }
    }

    fn currency(&self) -> Currency {
        match self.network {
            Network::Bitcoin => Currency::Bitcoin,
            Network::Signet => Currency::Signet,
            Network::Regtest => Currency::Regtest,
            _ => Currency::BitcoinTestnet,
        }
    }

    fn receive_once(&self, amount_msat: u64, description: &str, expiry_secs: u32) -> Result<IssuedInvoice, LnError> {
        let (lsp, room, delay, fail, connected) = {
            let mut state = guard(&self.state);
            let room = state.channels.iter().filter(|channel| channel.usable).map(|channel| channel.inbound_msat).max();
            let fail = state.fail_receive.pop_front();
            let delay = state.receive_delay.take();
            (state.lsp, room.unwrap_or(0), delay, fail, state.lsp_connected)
        };
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        if let Some(err) = fail {
            return Err(err);
        }
        let jit = amount_msat > room;
        if jit && !lsp {
            return Err(LnError::Insufficient("No channel can take this payment and no LSP is set. Open a channel first.".into()));
        }
        if jit && !connected {
            return Err(LnError::Failed("Network connection closed.".into()));
        }
        let mut preimage = [0u8; 32];
        rand::rng().fill_bytes(&mut preimage);
        let hash = sha256::Hash::hash(&preimage);
        let secp = Secp256k1::new();
        let invoice = InvoiceBuilder::new(self.currency())
            .description(description.to_string())
            .payment_hash(hash)
            .payment_secret(PaymentSecret(preimage))
            .amount_milli_satoshis(amount_msat)
            .current_timestamp()
            .expiry_time(Duration::from_secs(u64::from(expiry_secs)))
            .min_final_cltv_expiry_delta(144)
            .build_signed(|message| secp.sign_ecdsa_recoverable(message, &self.key))
            .map_err(|err| LnError::Failed(format!("{err:?}")))?;
        let payment_hash = hash.to_string();
        let mut ledger = guard(&self.ledger);
        ledger.invoices.insert(payment_hash.clone(), (self.id, amount_msat, Incoming::Pending));
        ledger.preimages.insert(payment_hash.clone(), preimage);
        Ok(IssuedInvoice {
            bolt11: invoice.to_string(),
            payment_hash,
            amount_msat,
            expires_at: now() + u64::from(expiry_secs),
            jit,
            lsp_fee_cap_msat: jit.then_some(amount_msat / 20),
        })
    }
}

impl LightningRail for MockRail {
    fn info(&self) -> NodeInfo {
        let state = guard(&self.state);
        NodeInfo {
            node_id: ldk_node::bitcoin::secp256k1::PublicKey::from_secret_key(&Secp256k1::new(), &self.key).to_string(),
            network: self.network,
            running: state.running,
            lsp: state.lsp.then(|| ("02".to_string() + &"11".repeat(32), state.lsp_connected)),
            best_height: 100,
            last_wallet_sync: Some(now()),
            last_lightning_sync: Some(now()),
        }
    }

    fn ensure_lsp_connected(&self) -> Result<(), LnError> {
        let mut state = guard(&self.state);
        if !state.lsp {
            return Ok(());
        }
        state.lsp_connected = true;
        Ok(())
    }

    fn balances(&self) -> Balances {
        let state = guard(&self.state);
        Balances { lightning_sats: state.lightning_sats, onchain_total_sats: state.onchain_sats, onchain_spendable_sats: state.onchain_sats, ..Balances::default() }
    }

    fn channels(&self) -> Vec<Channel> {
        guard(&self.state).channels.clone()
    }

    fn receive(&self, amount_msat: u64, description: &str, expiry_secs: u32) -> Result<IssuedInvoice, LnError> {
        self.receive_once(amount_msat, description, expiry_secs).or_else(|err| {
            if !is_transient_ln_error(&err) {
                return Err(err);
            }
            let _ = self.ensure_lsp_connected();
            self.receive_once(amount_msat, description, expiry_secs)
        })
    }

    fn incoming(&self, payment_hash: &str) -> Incoming {
        match guard(&self.ledger).invoices.get(payment_hash) {
            Some((issuer, _, state)) if *issuer == self.id => state.clone(),
            _ => Incoming::Unknown,
        }
    }

    fn pay(&self, bolt11: &str, _max_fee_msat: u64) -> Result<String, LnError> {
        let info = decode_invoice(bolt11, self.network)?;
        let amount = info.amount_msat.ok_or_else(|| LnError::Invalid("That invoice has no amount.".into()))?;
        let mut state = guard(&self.state);
        if let Some(err) = state.fail_pay.take() {
            return Err(err);
        }
        if state.lightning_sats.saturating_mul(1_000) < amount {
            return Err(LnError::Insufficient("Not enough funds for that.".into()));
        }
        state.lightning_sats -= amount.div_ceil(1_000);
        let mut ledger = guard(&self.ledger);
        let preimage = ledger.preimages.get(&info.payment_hash).copied();
        state.outgoing.insert(info.payment_hash.clone(), Outgoing::Paid { fee_msat: 0, at: now(), preimage });
        drop(state);
        if let Some((issuer, _, paid)) = ledger.invoices.get_mut(&info.payment_hash) {
            if *issuer != self.id && *paid == Incoming::Pending {
                *paid = Incoming::Paid { received_msat: amount, lsp_fee_msat: 0, at: now() };
            }
        }
        Ok(info.payment_hash)
    }

    fn outgoing(&self, payment_hash: &str) -> Outgoing {
        guard(&self.state).outgoing.get(payment_hash).cloned().unwrap_or(Outgoing::Unknown)
    }

    fn onchain_address(&self) -> Result<String, LnError> {
        Ok("bcrt1qmockaddress".into())
    }

    fn sweep_onchain(&self, address: &str) -> Result<String, LnError> {
        let mut state = guard(&self.state);
        state.onchain_sats = 0;
        state.onchain_sends.push((address.to_string(), None));
        Ok("00".repeat(32))
    }

    fn send_onchain(&self, address: &str, sats: u64) -> Result<String, LnError> {
        let mut state = guard(&self.state);
        if state.onchain_sats < sats {
            return Err(LnError::Insufficient("Not enough on-chain funds for that.".into()));
        }
        state.onchain_sats -= sats;
        state.onchain_sends.push((address.to_string(), Some(sats)));
        Ok("11".repeat(32))
    }

    fn open_channel(&self, peer: &PeerAddress, sats: u64) -> Result<String, LnError> {
        let mut state = guard(&self.state);
        let id = (state.channels.len() + 1).to_string();
        state.channels.push(Channel {
            id: id.clone(),
            peer: peer.node_id.to_string(),
            capacity_sats: sats,
            outbound_msat: sats * 1_000,
            inbound_msat: 0,
            ready: false,
            usable: false,
            funding_txid: None,
        });
        Ok(id)
    }

    fn close_channel(&self, id: &str, _force: bool) -> Result<(), LnError> {
        let mut state = guard(&self.state);
        let before = state.channels.len();
        state.channels.retain(|channel| channel.id != id);
        if state.channels.len() == before {
            return Err(LnError::Invalid("No channel with that id.".into()));
        }
        Ok(())
    }

    fn stop(&self) {
        guard(&self.state).running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_mocks_pay_each_other_with_real_invoices() {
        let seller = MockRail::new(Network::Signet);
        let buyer = seller.linked();
        buyer.set_lightning_sats(10_000);
        seller.set_lsp_fee(1_000);
        let invoice = seller.receive(5_000_000, "order 1", 600).unwrap();
        let info = decode_invoice(&invoice.bolt11, Network::Signet).unwrap();
        assert_eq!(info.amount_msat, Some(5_000_000));
        assert_eq!(info.payment_hash, invoice.payment_hash);
        assert_eq!(info.description, "order 1");
        assert!(decode_invoice(&invoice.bolt11, Network::Bitcoin).is_err());
        assert_eq!(seller.incoming(&invoice.payment_hash), Incoming::Pending);
        assert_eq!(buyer.pay(&invoice.bolt11, 1_000).unwrap(), invoice.payment_hash);
        assert!(matches!(seller.incoming(&invoice.payment_hash), Incoming::Paid { received_msat: 5_000_000, .. }));
        assert!(matches!(buyer.outgoing(&invoice.payment_hash), Outgoing::Paid { .. }));
        assert_eq!(buyer.balances().lightning_sats, 5_000);

        let second = seller.receive(1_000_000, "order 2", 600).unwrap();
        assert!(seller.settle(&second.payment_hash));
        assert_eq!(seller.incoming(&second.payment_hash), Incoming::Paid { received_msat: 999_000, lsp_fee_msat: 1_000, at: now() });
    }

    #[test]
    fn transient_lsp_disconnect_reconnects_and_retries_once() {
        let seller = MockRail::new(Network::Signet);
        seller.set_lsp_connected(false);
        seller.fail_next_receives([LnError::Failed(
            "Failed to connect to peer through the proxy: Resource temporarily unavailable (os error 11)".into(),
        )]);
        let invoice = seller.receive(1_000_000, "order", 600).expect("retry after reconnect");
        assert!(invoice.jit);
        assert_eq!(seller.info().lsp.map(|(_, connected)| connected), Some(true));
        assert!(is_transient_ln_error(&LnError::Failed("Network connection closed.".into())));
    }

    #[test]
    fn a_paid_invoice_yields_its_preimage_and_inbound_room_skips_the_lsp() {
        let moderator = MockRail::new(Network::Signet);
        let filer = moderator.linked();
        filer.set_lightning_sats(10_000);
        moderator.set_lsp(false);
        assert!(moderator.receive(5_000_000, "fee", 600).is_err());
        moderator.set_inbound_sats(5_000);
        let invoice = moderator.receive(5_000_000, "fee", 600).unwrap();
        assert!(!invoice.jit);
        assert_eq!(invoice.lsp_fee_cap_msat, None);
        filer.pay(&invoice.bolt11, 1_000).unwrap();
        let Outgoing::Paid { preimage: Some(preimage), .. } = filer.outgoing(&invoice.payment_hash) else {
            panic!("paid with a preimage");
        };
        assert_eq!(sha256::Hash::hash(&preimage).to_string(), invoice.payment_hash);
    }
}
