use monero_wallet::interface::ScannableBlock;
use monero_wallet::ringct::{RctProofs, RctPrunable};
use monero_wallet::transaction::{Input, Timelock, Transaction, TransactionPrefix};
use openbazaar_xmr::mock::MockChain;
use openbazaar_xmr::{
    BackendStatus, FeeRate, SpendKey, XmrChain, XmrNetwork, XmrWallet, CONFIRMATIONS,
};

use crate::funding::{scan_funding, FundingScan};
use crate::moderator::{MemoryRulingStore, Moderator, ModeratorKeys, ModeratorRuling};
use crate::spend::{SpendPreprocess, SpendProposal, SpendShare};
use crate::terms::{EscrowParams, Policy};
use crate::{
    BuyerEscrow, BuyerSession, Error, Party, VendorEscrow, VendorSession, BUYER_PARTICIPANT,
    MODERATOR_PARTICIPANT, VENDOR_PARTICIPANT,
};

const TORMAIL_MAX_BYTES: usize = 65_536;
const HALF_XMR: u64 = 500_000_000_000;

fn test_policy() -> Policy {
    Policy {
        min_funding_piconero: 1_000_000,
        min_funding_window: 10,
        min_delivery_window: 20,
        max_lifetime: 500,
        max_spend_fee_piconero: 50_000_000_000,
        fcmp_fork_height: None,
        fcmp_safety_margin: 20,
    }
}

struct Harness {
    chain: MockChain,
    policy: Policy,
    mod_keys: ModeratorKeys,
    mod_record: crate::ModeratorRecord,
    buyer_wallet: XmrWallet,
    vendor_wallet: XmrWallet,
    buyer_sub: u32,
    vendor_sub: u32,
    buyer: BuyerEscrow,
    vendor: VendorEscrow,
}

impl Harness {
    fn setup(funding_piconero: u64) -> Self {
        let chain = MockChain::new(XmrNetwork::Stagenet);
        let tip = chain.height();
        let policy = test_policy();
        let mod_keys = ModeratorKeys::random();
        let mod_record = mod_keys.record(5_000_000, policy).unwrap();

        let mut buyer_wallet = XmrWallet::new(
            XmrNetwork::Stagenet,
            SpendKey::from_seed_secret(&[11; 32]).view_keys(),
        );
        let mut vendor_wallet = XmrWallet::new(
            XmrNetwork::Stagenet,
            SpendKey::from_seed_secret(&[22; 32]).view_keys(),
        );
        let (buyer_sub, buyer_payout) = buyer_wallet.issue_subaddress();
        let (vendor_sub, vendor_payout) = vendor_wallet.issue_subaddress();

        let params = EscrowParams {
            network: XmrNetwork::Stagenet,
            order_id: [0xab; 16],
            moderator: mod_record.clone(),
            funding_piconero,
            created_height: tip,
            funding_deadline_height: tip + 40,
            dispute_deadline_height: tip + 150,
            buyer_payout,
            vendor_payout,
        };

        let (buyer_wait, open) = BuyerSession::open(params, &mod_record, &policy, tip).unwrap();
        let (vendor_wait, reply) = VendorSession::reply(&open, &mod_record, &policy, tip).unwrap();
        let (buyer, confirm) = buyer_wait.confirm(&reply).unwrap();
        let vendor = vendor_wait.finish(&confirm).unwrap();

        Self {
            chain,
            policy,
            mod_keys,
            mod_record,
            buyer_wallet,
            vendor_wallet,
            buyer_sub,
            vendor_sub,
            buyer,
            vendor,
        }
    }

    fn fund_and_confirm(&self, amounts: &[u64]) -> (FundingScan, FundingScan) {
        for &amount in amounts {
            self.chain.mine_to(self.buyer.address(), amount);
        }
        // Mine CONFIRMATIONS blocks so all funding outputs reach >= 10 confirmations.
        self.chain.mine(CONFIRMATIONS);
        let buyer_scan = self.buyer.scan_funding(&self.chain).unwrap();
        let vendor_scan = self.vendor.scan_funding(&self.chain).unwrap();
        assert_eq!(buyer_scan.funding_id, vendor_scan.funding_id);
        (buyer_scan, vendor_scan)
    }

    /// Advance the tip past `funding_deadline_height` so dispute verification is allowed.
    fn advance_past_funding_deadline(&self) {
        let deadline = self.buyer.signed_terms().terms.params.funding_deadline_height;
        let tip = self.chain.height();
        if tip <= deadline {
            self.chain.mine(deadline - tip + 1);
        }
    }

    fn sync_wallet(chain: &MockChain, wallet: &mut XmrWallet) {
        loop {
            let step = wallet.sync_step(chain, 200).unwrap();
            if step.caught_up() {
                break;
            }
        }
    }
}

/// Cryptographically verify every CLSAG ring signature and 2-output RingCT shape in `tx`.
fn verify_clsags(tx: &Transaction, proposal: &SpendProposal) {
    assert_eq!(
        tx.prefix().outputs.len(),
        2,
        "every Monero escrow spend must have standard 2-output RingCT shape"
    );
    let msg_hash = tx.signature_hash().expect("signed tx has signature hash");
    let Transaction::V2 {
        prefix,
        proofs:
            Some(RctProofs {
                prunable:
                    RctPrunable::Clsag {
                        clsags,
                        pseudo_outs,
                        ..
                    },
                ..
            }),
    } = tx
    else {
        panic!("expected RingCT V2 CLSAG transaction");
    };
    assert_eq!(clsags.len(), proposal.inputs.len());
    assert_eq!(pseudo_outs.len(), proposal.inputs.len());

    // Match each tx input (sorted by key image) back to its proposal decoy ring via offsets.
    for ((input, clsag), pseudo_out) in prefix.inputs.iter().zip(clsags).zip(pseudo_outs) {
        let Input::ToKey {
            key_offsets,
            key_image,
            ..
        } = input
        else {
            panic!("expected ToKey input");
        };
        let matching = proposal
            .inputs
            .iter()
            .find(|inp| inp.decoys().offsets() == key_offsets.as_slice())
            .expect("tx input ring matches one proposal input");
        let ring = matching
            .decoys()
            .ring()
            .iter()
            .map(|pair| [pair[0].compress(), pair[1].compress()])
            .collect();
        clsag
            .verify(ring, key_image, pseudo_out, &msg_hash)
            .expect("FROSTLASS CLSAG signature must verify cryptographically");
    }
}

/// Complete a 2-round FROSTLASS spend between Buyer (1) and Vendor (2).
fn run_cooperative_spend(
    buyer: &BuyerEscrow,
    vendor: &VendorEscrow,
    buyer_scan: &FundingScan,
    vendor_scan: &FundingScan,
    winner: Party,
    attempt: u32,
    chain: &MockChain,
) -> Transaction {
    let proposal = buyer.propose_spend(buyer_scan, winner, attempt, chain).unwrap();
    let proposal = SpendProposal::decode(&proposal.encode()).unwrap();

    let (b_wait_pp, b_pp) = buyer
        .start_spend(buyer_scan, &proposal, winner, VENDOR_PARTICIPANT)
        .unwrap();
    let b_pp = SpendPreprocess::decode(&b_pp.encode()).unwrap();

    let (v_wait_pp, v_pp) = vendor
        .start_spend(vendor_scan, &proposal, winner, BUYER_PARTICIPANT)
        .unwrap();
    let v_pp = SpendPreprocess::decode(&v_pp.encode()).unwrap();

    let (b_wait_share, b_share) = b_wait_pp.sign(&v_pp).unwrap();
    let b_share = SpendShare::decode(&b_share.encode()).unwrap();

    let (v_wait_share, v_share) = v_wait_pp.sign(&b_pp).unwrap();
    let v_share = SpendShare::decode(&v_share.encode()).unwrap();

    let tx_buyer = b_wait_share.complete(&v_share).unwrap();
    let tx_vendor = v_wait_share.complete(&b_share).unwrap();
    assert_eq!(tx_buyer.hash(), tx_vendor.hash());
    verify_clsags(&tx_vendor, &proposal);
    tx_vendor
}

#[test]
fn cooperative_release_pays_vendor_without_contacting_moderator() {
    let mut h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);

    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Vendor,
        0,
        &h.chain,
    );
    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);

    Harness::sync_wallet(&h.chain, &mut h.vendor_wallet);
    let received = h.vendor_wallet.received(h.vendor_sub);
    assert!(received.confirmed > HALF_XMR - h.policy.max_spend_fee_piconero);
    assert!(received.confirmed < HALF_XMR);
    assert_eq!(received.txids.len(), 1);
}

#[test]
fn cooperative_refund_pays_buyer() {
    let mut h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);

    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Buyer,
        0,
        &h.chain,
    );
    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);

    Harness::sync_wallet(&h.chain, &mut h.buyer_wallet);
    let received = h.buyer_wallet.received(h.buyer_sub);
    assert!(received.confirmed > HALF_XMR - h.policy.max_spend_fee_piconero);
    assert!(received.confirmed < HALF_XMR);
}

#[test]
fn external_wallet_multiple_funding_outputs_sweep_deterministically() {
    let mut h = Harness::setup(HALF_XMR);
    let part1 = 200_000_000_000;
    let part2 = 350_000_000_000;
    let (b_scan, v_scan) = h.fund_and_confirm(&[part1, part2]);
    assert_eq!(b_scan.outputs.len(), 2);
    assert_eq!(b_scan.total_piconero, part1 + part2);

    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Vendor,
        0,
        &h.chain,
    );
    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);

    Harness::sync_wallet(&h.chain, &mut h.vendor_wallet);
    let received = h.vendor_wallet.received(h.vendor_sub);
    assert!(received.confirmed > (part1 + part2) - h.policy.max_spend_fee_piconero);
    assert!(received.confirmed < part1 + part2);
}

#[test]
fn buyer_wins_dispute_and_moderator_cosigns_frostlass() {
    let mut h = Harness::setup(HALF_XMR);
    let (b_scan, _) = h.fund_and_confirm(&[HALF_XMR]);
    h.advance_past_funding_deadline();

    let letter = h
        .buyer
        .build_dispute_letter(&b_scan, b"package never arrived")
        .unwrap();
    assert!(
        letter.len() < TORMAIL_MAX_BYTES,
        "dispute letter {} bytes exceeds 64 KiB tormail cap",
        letter.len()
    );

    let store = MemoryRulingStore::default();
    let case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).unwrap();
    assert_eq!(case.claimant(), Party::Buyer);
    assert_eq!(case.memo(), b"package never arrived");

    let (ruled, ruling) = case.rule(&h.mod_keys, Party::Buyer, &store).unwrap();
    let ruling = ModeratorRuling::decode(&ruling.encode()).unwrap();
    assert_eq!(ruling.winner, Party::Buyer);

    // Winner (Buyer) proposes spend; Moderator (3) co-signs FROSTLASS.
    let proposal = h
        .buyer
        .propose_spend(&b_scan, Party::Buyer, 0, &h.chain)
        .unwrap();
    let (b_wait_pp, b_pp) = h
        .buyer
        .start_spend(&b_scan, &proposal, Party::Buyer, MODERATOR_PARTICIPANT)
        .unwrap();
    let (m_wait_pp, m_pp) = ruled.cosign_spend(&proposal).unwrap();

    let (b_wait_share, b_share) = b_wait_pp.sign(&m_pp).unwrap();
    let (m_wait_share, m_share) = m_wait_pp.sign(&b_pp).unwrap();
    let tx = b_wait_share.complete(&m_share).unwrap();
    let tx_mod = m_wait_share.complete(&b_share).unwrap();
    assert_eq!(tx.hash(), tx_mod.hash());
    verify_clsags(&tx, &proposal);

    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);

    Harness::sync_wallet(&h.chain, &mut h.buyer_wallet);
    let received = h.buyer_wallet.received(h.buyer_sub);
    assert!(received.confirmed > HALF_XMR - h.policy.max_spend_fee_piconero);
}

#[test]
fn vendor_wins_dispute_and_moderator_cosigns_frostlass() {
    let mut h = Harness::setup(HALF_XMR);
    let (_, v_scan) = h.fund_and_confirm(&[HALF_XMR]);
    h.advance_past_funding_deadline();

    let letter = h
        .vendor
        .build_dispute_letter(&v_scan, b"delivered with proof of delivery")
        .unwrap();
    assert!(letter.len() < TORMAIL_MAX_BYTES);

    let store = MemoryRulingStore::default();
    let case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).unwrap();
    assert_eq!(case.claimant(), Party::Vendor);

    let (ruled, ruling) = case.rule(&h.mod_keys, Party::Vendor, &store).unwrap();
    ruling.verify().unwrap();

    let proposal = h
        .vendor
        .propose_spend(&v_scan, Party::Vendor, 0, &h.chain)
        .unwrap();
    let (v_wait_pp, v_pp) = h
        .vendor
        .start_spend(&v_scan, &proposal, Party::Vendor, MODERATOR_PARTICIPANT)
        .unwrap();
    let (m_wait_pp, m_pp) = ruled.cosign_spend(&proposal).unwrap();

    let (v_wait_share, v_share) = v_wait_pp.sign(&m_pp).unwrap();
    let (m_wait_share, m_share) = m_wait_pp.sign(&v_pp).unwrap();
    let tx = v_wait_share.complete(&m_share).unwrap();
    let tx_mod = m_wait_share.complete(&v_share).unwrap();
    assert_eq!(tx.hash(), tx_mod.hash());
    verify_clsags(&tx, &proposal);

    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);

    Harness::sync_wallet(&h.chain, &mut h.vendor_wallet);
    let received = h.vendor_wallet.received(h.vendor_sub);
    assert!(received.confirmed > HALF_XMR - h.policy.max_spend_fee_piconero);
}

#[test]
fn mid_signing_restart_succeeds_with_fresh_attempt_and_rejects_stale_attempt() {
    let mut h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);

    // Attempt 0 starts, then Buyer "restarts" (drops its in-memory SpendAwaitingPreprocess).
    let proposal0 = h
        .buyer
        .propose_spend(&b_scan, Party::Vendor, 0, &h.chain)
        .unwrap();
    let (b_wait_0, b_pp_0) = h
        .buyer
        .start_spend(&b_scan, &proposal0, Party::Vendor, VENDOR_PARTICIPANT)
        .unwrap();
    drop(b_wait_0);

    // Attempt 1 begins cleanly with fresh nonces & proposal_salt.
    let proposal1 = h
        .buyer
        .propose_spend(&b_scan, Party::Vendor, 1, &h.chain)
        .unwrap();
    let (v_wait_1, _) = h
        .vendor
        .start_spend(&v_scan, &proposal1, Party::Vendor, BUYER_PARTICIPANT)
        .unwrap();
    // Stale preprocess from attempt 0 is rejected by attempt 1.
    assert!(matches!(v_wait_1.sign(&b_pp_0), Err(Error::BadProposal(_))));

    // Fresh attempt 1 completes end-to-end and pays Vendor.
    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Vendor,
        1,
        &h.chain,
    );
    h.chain.publish(&tx).unwrap();
    h.chain.mine(CONFIRMATIONS);
    Harness::sync_wallet(&h.chain, &mut h.vendor_wallet);
    assert!(h.vendor_wallet.received(h.vendor_sub).confirmed > 0);
}

#[test]
fn ruling_store_prevents_equivocation_and_dual_rulings_prove_equivocation() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);
    h.advance_past_funding_deadline();

    let b_letter = h.buyer.build_dispute_letter(&b_scan, b"buyer claim").unwrap();
    let v_letter = h.vendor.build_dispute_letter(&v_scan, b"vendor claim").unwrap();

    let store = MemoryRulingStore::default();
    let b_case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &b_letter, &h.chain).unwrap();
    let (_, ruling_buyer) = b_case.rule(&h.mod_keys, Party::Buyer, &store).unwrap();

    // Ruling for Vendor on the same RulingStore is refused with AlreadyRuled.
    let v_case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &v_letter, &h.chain).unwrap();
    assert_eq!(
        v_case.rule(&h.mod_keys, Party::Vendor, &store).err(),
        Some(Error::AlreadyRuled)
    );

    // If a malicious moderator bypassed its store and signed both rulings, anyone can prove equivocation.
    let bypass_store = MemoryRulingStore::default();
    let v_case2 =
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &v_letter, &h.chain).unwrap();
    let (_, ruling_vendor) = v_case2
        .rule(&h.mod_keys, Party::Vendor, &bypass_store)
        .unwrap();
    assert!(ruling_buyer.is_equivocation(&ruling_vendor));
    assert!(!ruling_buyer.is_equivocation(&ruling_buyer));
}

#[test]
fn moderator_rejects_dispute_after_cooperative_release_via_block_scan() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);
    // Close the funding window before the cooperative spend so the 0-amount change back to
    // the escrow ViewPair lands after h_F and does not alter funding_id.
    h.advance_past_funding_deadline();

    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Vendor,
        0,
        &h.chain,
    );
    h.chain.publish(&tx).unwrap();
    h.chain.mine(1);

    // Buyer tries to file a dispute after the escrow was already cooperatively released.
    let letter = h.buyer.build_dispute_letter(&b_scan, b"late claim").unwrap();
    let err = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).err();
    assert_eq!(err, Some(Error::AlreadySpent));
}

#[test]
fn moderator_rejects_dispute_past_deadline_and_wrong_moderator() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, _) = h.fund_and_confirm(&[HALF_XMR]);
    h.advance_past_funding_deadline();
    let letter = h.buyer.build_dispute_letter(&b_scan, b"claim").unwrap();

    // Wrong moderator record is refused before decryption.
    let other_mod_keys = ModeratorKeys::random();
    let other_mod_record = other_mod_keys.record(0, h.policy).unwrap();
    assert_eq!(
        Moderator::verify_letter(&other_mod_keys, &other_mod_record, &letter, &h.chain).err(),
        Some(Error::ModeratorMismatch)
    );

    // Advance chain past dispute_deadline_height -> DisputeWindowClosed.
    let deadline = h.buyer.signed_terms().terms.params.dispute_deadline_height;
    let to_mine = (deadline + 1).saturating_sub(h.chain.height());
    h.chain.mine(to_mine);
    assert_eq!(
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).err(),
        Some(Error::DisputeWindowClosed)
    );
}

#[test]
fn moderator_rejects_dispute_before_funding_deadline() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, _) = h.fund_and_confirm(&[HALF_XMR]);
    let letter = h.buyer.build_dispute_letter(&b_scan, b"too early").unwrap();

    let funding_deadline = h.buyer.signed_terms().terms.params.funding_deadline_height;
    assert!(
        h.chain.height() <= funding_deadline,
        "test requires tip still inside the funding window"
    );
    assert_eq!(
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).err(),
        Some(Error::FundingWindowOpen)
    );
}

#[test]
fn additional_funding_after_deadline_cannot_open_opposite_ruling_branch() {
    // Late-confirmed outputs change funding_id without creating a new escrow. The store keys
    // on terms_digest alone, and is_equivocation detects opposite winners across funding ids.
    let h = Harness::setup(HALF_XMR);
    let funding_deadline = h.buyer.signed_terms().terms.params.funding_deadline_height;
    let late_extra = 100_000_000_000;

    // Primary funding confirmed well before the deadline.
    h.chain.mine_to(h.buyer.address(), HALF_XMR);
    h.chain.mine(CONFIRMATIONS);

    // Place an extra output at h_F, then advance tip just past h_F so disputes are allowed
    // but the extra output still lacks CONFIRMATIONS and is excluded from funding_id.
    let tip = h.chain.height();
    assert!(tip + 1 < funding_deadline);
    h.chain.mine(funding_deadline - tip - 1);
    assert_eq!(h.chain.height(), funding_deadline - 1);
    h.chain.mine_to(h.buyer.address(), late_extra);
    assert_eq!(h.chain.height(), funding_deadline);
    h.chain.mine(1);
    assert!(h.chain.height() > funding_deadline);

    let early_buyer = h.buyer.scan_funding(&h.chain).unwrap();
    let early_vendor = h.vendor.scan_funding(&h.chain).unwrap();
    assert_eq!(early_buyer.funding_id, early_vendor.funding_id);
    assert_eq!(early_buyer.outputs.len(), 1);
    assert_eq!(early_buyer.total_piconero, HALF_XMR);

    let b_letter = h
        .buyer
        .build_dispute_letter(&early_buyer, b"buyer claim on partial conf set")
        .unwrap();
    let store = MemoryRulingStore::default();
    let b_case =
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &b_letter, &h.chain).unwrap();
    let (_, ruling_buyer) = b_case.rule(&h.mod_keys, Party::Buyer, &store).unwrap();

    // Advance until the late output reaches CONFIRMATIONS; funding_id grows.
    let late_height = funding_deadline;
    let need_tip = late_height + CONFIRMATIONS - 1;
    let tip = h.chain.height();
    if tip < need_tip {
        h.chain.mine(need_tip - tip);
    }
    let late_buyer = h.buyer.scan_funding(&h.chain).unwrap();
    let late_vendor = h.vendor.scan_funding(&h.chain).unwrap();
    assert_eq!(late_buyer.outputs.len(), 2);
    assert_eq!(late_buyer.total_piconero, HALF_XMR + late_extra);
    assert_ne!(late_buyer.funding_id, early_buyer.funding_id);
    assert_eq!(late_buyer.funding_id, late_vendor.funding_id);

    let v_letter = h
        .vendor
        .build_dispute_letter(&late_vendor, b"vendor claim on enlarged funding")
        .unwrap();
    let v_case =
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &v_letter, &h.chain).unwrap();
    assert_ne!(v_case.funding().funding_id, ruling_buyer.funding_id);
    assert_eq!(
        v_case.rule(&h.mod_keys, Party::Vendor, &store).err(),
        Some(Error::AlreadyRuled)
    );

    // Bypassing the store still yields a transferable equivocation proof across funding_ids.
    let bypass = MemoryRulingStore::default();
    let v_case2 =
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &v_letter, &h.chain).unwrap();
    let (_, ruling_vendor) = v_case2
        .rule(&h.mod_keys, Party::Vendor, &bypass)
        .unwrap();
    assert_ne!(ruling_buyer.funding_id, ruling_vendor.funding_id);
    assert!(ruling_buyer.is_equivocation(&ruling_vendor));
}

#[test]
fn cosigner_rejects_tampered_proposal_wrong_winner_or_excessive_fee() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);

    // Proposal says Buyer, Vendor expects Vendor -> BadProposal.
    let buyer_prop = h
        .buyer
        .propose_spend(&b_scan, Party::Buyer, 0, &h.chain)
        .unwrap();
    assert!(matches!(
        h.vendor
            .start_spend(&v_scan, &buyer_prop, Party::Vendor, BUYER_PARTICIPANT),
        Err(Error::BadProposal(_))
    ));

    // Moderator ruled Buyer, winner submits proposal paying Vendor -> BadProposal.
    h.advance_past_funding_deadline();
    let letter = h.buyer.build_dispute_letter(&b_scan, b"claim").unwrap();
    let store = MemoryRulingStore::default();
    let case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).unwrap();
    let (ruled, _) = case.rule(&h.mod_keys, Party::Buyer, &store).unwrap();
    let vendor_prop = h
        .vendor
        .propose_spend(&v_scan, Party::Vendor, 0, &h.chain)
        .unwrap();
    assert!(matches!(ruled.cosign_spend(&vendor_prop), Err(Error::BadProposal(_))));

    // Excessive fee rate exceeding max_spend_fee_piconero -> BadProposal.
    let mut high_fee_prop = buyer_prop;
    high_fee_prop.fee_rate = FeeRate::new(100_000_000_000, 10_000).unwrap();
    assert!(matches!(ruled.cosign_spend(&high_fee_prop), Err(Error::BadProposal(_))));
}

/// Wrapper over `MockChain` that can inject a non-zero `additional_timelock`
/// or duplicate an output key (burning bug) in a specific block.
struct TamperedChain<'a> {
    inner: &'a MockChain,
    lock_block: Option<u64>,
    duplicate_block: Option<u64>,
}

impl XmrChain for TamperedChain<'_> {
    fn status(&self) -> BackendStatus {
        self.inner.status()
    }
    fn tip(&self) -> Result<u64, String> {
        self.inner.tip()
    }
    fn block_hash(&self, number: u64) -> Result<[u8; 32], String> {
        self.inner.block_hash(number)
    }
    fn blocks(&self, from: u64, to: u64) -> Result<Vec<ScannableBlock>, String> {
        let mut blocks = self.inner.blocks(from, to)?;
        for (height, sb) in (from..=to).zip(&mut blocks) {
            if self.lock_block == Some(height) {
                let Transaction::V2 { prefix, proofs } = sb.block.miner_transaction().clone() else {
                    continue;
                };
                let locked_miner = Transaction::V2 {
                    prefix: TransactionPrefix {
                        additional_timelock: Timelock::Block(height as usize + 10_000),
                        ..prefix
                    },
                    proofs,
                };
                sb.block = monero_wallet::block::Block::new(
                    sb.block.header.clone(),
                    locked_miner,
                    sb.block.transactions.clone(),
                )
                .unwrap();
            }
            if self.duplicate_block == Some(height) {
                let Transaction::V2 { mut prefix, proofs } = sb.block.miner_transaction().clone()
                else {
                    continue;
                };
                if let Some(first_out) = prefix.outputs.first().cloned() {
                    prefix.outputs.push(first_out);
                }
                let dup_miner = Transaction::V2 { prefix, proofs };
                sb.block = monero_wallet::block::Block::new(
                    sb.block.header.clone(),
                    dup_miner,
                    sb.block.transactions.clone(),
                )
                .unwrap();
            }
        }
        Ok(blocks)
    }
    fn fee_rate(&self) -> Result<FeeRate, String> {
        self.inner.fee_rate()
    }
    fn decoys(
        &self,
        outputs: Vec<monero_wallet::WalletOutput>,
        height: u64,
    ) -> Result<Vec<monero_wallet::OutputWithDecoys>, String> {
        self.inner.decoys(outputs, height)
    }
    fn publish(&self, tx: &Transaction) -> Result<(), String> {
        self.inner.publish(tx)
    }
    fn pool_hashes(&self) -> Result<Vec<[u8; 32]>, String> {
        self.inner.pool_hashes()
    }
    fn pool_transactions(
        &self,
        hashes: &[[u8; 32]],
    ) -> Result<Vec<([u8; 32], Transaction<monero_wallet::transaction::Pruned>)>, String> {
        self.inner.pool_transactions(hashes)
    }
}

#[test]
fn funding_scan_rejects_unconfirmed_timelocked_and_deduplicates_burning_bug() {
    let h = Harness::setup(HALF_XMR);
    h.chain.mine_to(h.buyer.address(), HALF_XMR);
    let funding_height = h.chain.height();

    // Only 1 confirmation -> refused (requires CONFIRMATIONS = 10).
    assert!(matches!(
        h.buyer.scan_funding(&h.chain),
        Err(Error::BadFunding(_))
    ));

    // Mine to 10 confirmations.
    h.chain.mine(CONFIRMATIONS - 1);

    // Non-zero additional_timelock (`unlock_time`) -> rejected!
    let locked_chain = TamperedChain {
        inner: &h.chain,
        lock_block: Some(funding_height),
        duplicate_block: None,
    };
    let p = &h.buyer.signed_terms().terms.params;
    assert!(matches!(
        scan_funding(
            &locked_chain,
            h.buyer.view_pair(),
            p.created_height,
            p.funding_deadline_height,
            p.funding_piconero
        ),
        Err(Error::BadFunding(_))
    ));

    // Burning bug (duplicate output key) -> counted only once, never doubled.
    let dup_chain = TamperedChain {
        inner: &h.chain,
        lock_block: None,
        duplicate_block: Some(funding_height),
    };
    let scan = scan_funding(
        &dup_chain,
        h.buyer.view_pair(),
        p.created_height,
        p.funding_deadline_height,
        p.funding_piconero,
    )
    .unwrap();
    assert_eq!(scan.outputs.len(), 1);
    assert_eq!(scan.total_piconero, HALF_XMR);
}

#[test]
fn moderator_reconstructed_key_image_matches_frostlass_tx_and_rejects_tampered_letter() {
    let h = Harness::setup(HALF_XMR);
    let (b_scan, v_scan) = h.fund_and_confirm(&[HALF_XMR]);
    h.advance_past_funding_deadline();

    let mut letter = h.buyer.build_dispute_letter(&b_scan, b"check ki").unwrap();
    let case = Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).unwrap();
    assert_eq!(case.key_images().len(), 1);
    let expected_ki = case.key_images()[0];

    // Cooperative spend via FROSTLASS must produce the exact same Monero key image.
    let tx = run_cooperative_spend(
        &h.buyer,
        &h.vendor,
        &b_scan,
        &v_scan,
        Party::Vendor,
        0,
        &h.chain,
    );
    let Input::ToKey { key_image, .. } = &tx.prefix().inputs[0] else {
        panic!("expected ToKey input");
    };
    assert_eq!(key_image.to_bytes(), expected_ki);

    // Tampering a byte in the memo breaks the letter signature.
    let len = letter.len();
    letter[len - 70] ^= 0x01;
    assert_eq!(
        Moderator::verify_letter(&h.mod_keys, &h.mod_record, &letter, &h.chain).err(),
        Some(Error::BadSignature)
    );
}



#[test]
fn snapshots_roundtrip_across_all_escrow_stages_and_complete_dispute_spend() {
    let mut fx = Harness::setup(2_000_000_000);
    let buyer_snap = fx.buyer.encode_snapshot();
    fx.buyer = BuyerEscrow::decode_snapshot(&buyer_snap).unwrap();
    let vendor_snap = fx.vendor.encode_snapshot();
    fx.vendor = VendorEscrow::decode_snapshot(&vendor_snap).unwrap();

    let (buyer_scan, _) = fx.fund_and_confirm(&[2_000_000_000]);
    fx.advance_past_funding_deadline();

    let letter = fx.buyer.build_dispute_letter(&buyer_scan, b"never arrived").unwrap();
    let case = Moderator::verify_letter(&fx.mod_keys, &fx.mod_record, &letter, &fx.chain).unwrap();
    let case_snap = case.encode_snapshot();
    let case = crate::ModeratorCase::decode_snapshot(&case_snap).unwrap();
    assert_eq!(case.memo(), b"never arrived");

    let store = MemoryRulingStore::default();
    let (ruled, ruling) = case.rule(&fx.mod_keys, Party::Buyer, &store).unwrap();
    ruling.verify().unwrap();
    let ruled_snap = ruled.encode_snapshot();
    let ruled = crate::ModeratorRuledCase::decode_snapshot(&ruled_snap).unwrap();

    let proposal = fx.buyer.propose_spend(&buyer_scan, Party::Buyer, 1, &fx.chain).unwrap();
    let (b_pre, b_pre_msg) = fx.buyer.start_spend(&buyer_scan, &proposal, Party::Buyer, MODERATOR_PARTICIPANT).unwrap();
    let (m_pre, m_pre_msg) = ruled.cosign_spend(&proposal).unwrap();
    let (b_share_state, _b_share) = b_pre.sign(&m_pre_msg).unwrap();
    let (_m_share_state, m_share) = m_pre.sign(&b_pre_msg).unwrap();
    let tx = b_share_state.complete(&m_share).unwrap();
    verify_clsags(&tx, &proposal);
}
