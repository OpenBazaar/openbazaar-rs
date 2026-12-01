use curve25519_dalek::scalar::Scalar;
use openbazaar_xmr::{SpendKey, XmrNetwork};

use crate::crypto::{basepoint_mul, lagrange_pair, point_to_bytes};
use crate::dkg::{
    build_threshold_keys, PartySecret, BUYER_PARTICIPANT, MODERATOR_PARTICIPANT, VENDOR_PARTICIPANT,
};
use crate::terms::{EscrowParams, Policy};
use crate::{
    BuyerConfirm, BuyerOpen, BuyerSession, Error, ModeratorKeys, VendorReply, VendorSession,
};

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

fn address(seed_byte: u8) -> openbazaar_xmr::MoneroAddress {
    SpendKey::from_seed_secret(&[seed_byte; 32])
        .view_keys()
        .subaddress(XmrNetwork::Stagenet, 1)
}

fn make_params(mod_record: crate::ModeratorRecord, tip: u64) -> EscrowParams {
    EscrowParams {
        network: XmrNetwork::Stagenet,
        order_id: [0x42; 16],
        moderator: mod_record,
        funding_piconero: 500_000_000_000, // 0.5 XMR
        created_height: tip,
        funding_deadline_height: tip + 30,
        dispute_deadline_height: tip + 120,
        buyer_payout: address(1),
        vendor_payout: address(2),
    }
}

#[test]
fn two_party_dkg_produces_matching_address_and_valid_2_of_3_shares_for_all_pairs() {
    let policy = test_policy();
    let tip = 2_000;
    let mod_keys = ModeratorKeys::random();
    let mod_record = mod_keys.record(0, policy).unwrap();
    let params = make_params(mod_record.clone(), tip);

    let buyer_secret = PartySecret::random();
    let vendor_secret = PartySecret::random();
    let expected_group_secret = *buyer_secret.spend_const() + *vendor_secret.spend_const();
    let b_mod_half = *buyer_secret.eval(MODERATOR_PARTICIPANT).unwrap();
    let v_mod_half = *vendor_secret.eval(MODERATOR_PARTICIPANT).unwrap();

    let (buyer_wait, open) =
        BuyerSession::open_with_secret(params, &mod_record, &policy, tip, buyer_secret).unwrap();
    let open = BuyerOpen::decode(&open.encode()).unwrap();

    let (vendor_wait, reply) =
        VendorSession::reply_with_secret(&open, &mod_record, &policy, tip, vendor_secret).unwrap();
    let reply = VendorReply::decode(&reply.encode()).unwrap();

    let (buyer_escrow, confirm) = buyer_wait.confirm(&reply).unwrap();
    let confirm = BuyerConfirm::decode(&confirm.encode()).unwrap();

    let vendor_escrow = vendor_wait.finish(&confirm).unwrap();

    assert_eq!(buyer_escrow.address(), vendor_escrow.address());
    assert_eq!(buyer_escrow.signed_terms(), vendor_escrow.signed_terms());

    // Decrypt both VEnc shares as the moderator and verify every 2-of-3 pair reconstructs `s = b_0 + v_0`.
    let dec_b = *open.buyer_mod_share.open(mod_keys.encryption_secret()).unwrap();
    let dec_v = *reply.vendor_mod_share.open(mod_keys.encryption_secret()).unwrap();
    assert_eq!(dec_b, b_mod_half);
    assert_eq!(dec_v, v_mod_half);

    let s_b = confirm.buyer_share_for_vendor; // f_B(2)
    let _ = s_b;
    let s_m = zeroize::Zeroizing::new(dec_b + dec_v);
    let mod_threshold = build_threshold_keys(
        &buyer_escrow.signed_terms().terms,
        MODERATOR_PARTICIPANT,
        s_m.clone(),
    )
    .unwrap();
    assert_eq!(mod_threshold.group_key().0, basepoint_mul(&expected_group_secret));

    // Verify pairwise Lagrange interpolation across {1, 2}, {1, 3}, {2, 3}.
    let s1 = buyer_escrow.signed_terms().terms.verification_share(BUYER_PARTICIPANT).unwrap();
    let s2 = buyer_escrow.signed_terms().terms.verification_share(VENDOR_PARTICIPANT).unwrap();
    let s3 = buyer_escrow.signed_terms().terms.verification_share(MODERATOR_PARTICIPANT).unwrap();
    let g_s = basepoint_mul(&expected_group_secret);
    for (p_a, pt_a, p_b, pt_b) in [
        (1u16, s1, 2u16, s2),
        (1u16, s1, 3u16, s3),
        (2u16, s2, 3u16, s3),
    ] {
        let la = lagrange_pair(p_a, p_b).unwrap();
        let lb = lagrange_pair(p_b, p_a).unwrap();
        assert_eq!(la * pt_a + lb * pt_b, g_s);
    }
}

#[test]
fn dkg_rejects_bad_pok_and_poisoned_moderator_venc() {
    let policy = test_policy();
    let tip = 2_000;
    let mod_keys = ModeratorKeys::random();
    let mod_record = mod_keys.record(0, policy).unwrap();
    let params = make_params(mod_record.clone(), tip);

    let (buyer_wait, mut open) = BuyerSession::open(params, &mod_record, &policy, tip).unwrap();

    // Tamper buyer's commitment -> PoK fails on vendor side.
    let mut bad_pok_open = open.clone();
    bad_pok_open.buyer_commit.spend_const = point_to_bytes(&basepoint_mul(&Scalar::from(99u64)));
    assert_eq!(
        VendorSession::reply(&bad_pok_open, &mod_record, &policy, tip).err(),
        Some(Error::BadProof)
    );

    // Poison buyer's VEnc -> vendor refuses before replying.
    open.buyer_mod_share.corrupt_bit(5);
    assert_eq!(
        VendorSession::reply(&open, &mod_record, &policy, tip).err(),
        Some(Error::BadProof)
    );

    // Now test vendor poisoning its VEnc -> buyer refuses before funding.
    let (_, clean_open) =
        BuyerSession::open(make_params(mod_record.clone(), tip), &mod_record, &policy, tip)
            .unwrap();
    let (_, mut reply) = VendorSession::reply(&clean_open, &mod_record, &policy, tip).unwrap();
    reply.vendor_mod_share.corrupt_bit(12);
    assert_eq!(buyer_wait.confirm(&reply).err(), Some(Error::BadProof));
}

#[test]
fn dkg_rejects_mismatched_scalar_share_or_view_half() {
    let policy = test_policy();
    let tip = 2_000;
    let mod_keys = ModeratorKeys::random();
    let mod_record = mod_keys.record(0, policy).unwrap();
    let params = make_params(mod_record.clone(), tip);

    let (buyer_wait, open) = BuyerSession::open(params, &mod_record, &policy, tip).unwrap();
    let (vendor_wait, mut reply) = VendorSession::reply(&open, &mod_record, &policy, tip).unwrap();

    // Corrupt vendor_share_for_buyer.
    let mut bad_share_reply = reply.clone();
    bad_share_reply.vendor_share_for_buyer += Scalar::ONE;
    assert_eq!(
        BuyerSession::open(open.params.clone(), &mod_record, &policy, tip)
            .unwrap()
            .0
            .confirm(&bad_share_reply)
            .err(),
        Some(Error::BadProof)
    );

    // Corrupt vendor_view_half.
    reply.vendor_view_half += Scalar::ONE;
    assert_eq!(buyer_wait.confirm(&reply).err(), Some(Error::BadProof));

    // Corrupt buyer_share_for_vendor in round 3.
    let (buyer_wait2, open2) = BuyerSession::open(open.params, &mod_record, &policy, tip).unwrap();
    let (vendor_wait2, reply2) = VendorSession::reply(&open2, &mod_record, &policy, tip).unwrap();
    let (_, mut confirm2) = buyer_wait2.confirm(&reply2).unwrap();
    confirm2.buyer_share_for_vendor += Scalar::ONE;
    assert_eq!(vendor_wait2.finish(&confirm2).err(), Some(Error::BadProof));
    drop(vendor_wait);
}

#[test]
fn policy_enforces_fcmp_horizon_windows_and_distinct_payouts() {
    let tip = 2_000;
    let mut policy = test_policy();
    policy.fcmp_fork_height = Some(tip + 100);
    policy.fcmp_safety_margin = 20;

    let mod_keys = ModeratorKeys::random();
    let mod_record = mod_keys.record(0, policy).unwrap();

    // dispute_deadline = tip + 120 > fork - margin (tip + 80) -> refused!
    let params = make_params(mod_record.clone(), tip);
    assert_eq!(
        BuyerSession::open(params.clone(), &mod_record, &policy, tip).err(),
        Some(Error::HeightsOutOfRange)
    );

    // Bring dispute_deadline inside safe FCMP++ horizon -> accepted!
    let mut safe = params.clone();
    safe.funding_deadline_height = tip + 20;
    safe.dispute_deadline_height = tip + 70;
    assert!(BuyerSession::open(safe.clone(), &mod_record, &policy, tip).is_ok());

    // Identical buyer and vendor payout addresses -> refused!
    let mut same_addr = safe.clone();
    same_addr.vendor_payout = same_addr.buyer_payout;
    assert!(matches!(
        BuyerSession::open(same_addr, &mod_record, &policy, tip),
        Err(Error::InvalidParams(_))
    ));

    // Mainnet address on a stagenet escrow -> refused!
    let mut wrong_net = safe;
    wrong_net.buyer_payout = SpendKey::from_seed_secret(&[9; 32])
        .view_keys()
        .subaddress(XmrNetwork::Mainnet, 1);
    assert!(matches!(
        BuyerSession::open(wrong_net, &mod_record, &policy, tip),
        Err(Error::InvalidParams(_))
    ));
}
