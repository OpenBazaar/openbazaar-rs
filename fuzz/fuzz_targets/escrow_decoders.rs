#![no_main]

use libfuzzer_sys::fuzz_target;
use openbazaar_escrow::{
    read_profile, BuyerOpen, BuyerSignatures, EscrowTerms, ModeratorRecord, ModeratorRuling,
    ReleaseSignature, SignedClaim, SignedRefund, SignedTerms, VendorReply,
};

fuzz_target!(|data: &[u8]| {
    let _ = read_profile(data);
    let _ = ModeratorRecord::from_bytes(data);
    let _ = EscrowTerms::decode(data);
    let _ = SignedTerms::decode(data);
    let _ = BuyerOpen::from_bytes(data);
    let _ = VendorReply::from_bytes(data);
    let _ = BuyerSignatures::from_bytes(data);
    let _ = ReleaseSignature::from_bytes(data);
    let _ = SignedRefund::from_bytes(data);
    let _ = SignedClaim::from_bytes(data);
    let _ = ModeratorRuling::from_bytes(data);
});
