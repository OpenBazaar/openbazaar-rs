#![no_main]

use libfuzzer_sys::fuzz_target;
use openbazaar_protocol::{
    Admission, AdmissionIndex, Bid, Bond, CaseAccepted, CatalogIndex, Classified, Coupon,
    DisputeDecision, DisputeOutcome, DisputeEnvelope, FeeReceipt, FeeRequest, LabelSet, Listing,
    ModeratorProfile, Offer, OrderEnvelope, PublicRuling, PublishingLease, Receipt, Reply, Review,
    SeedDocument, Signed, Store,
};

fuzz_target!(|data: &[u8]| {
    let _ = Store::decode(data);
    let _ = Listing::decode(data);
    let _ = OrderEnvelope::decode(data);
    let _ = DisputeEnvelope::decode(data);
    let _ = LabelSet::decode(data);
    let _ = LabelSet::decode_all(data);
    let _ = CatalogIndex::decode(data);
    let _ = AdmissionIndex::decode(data);
    let _ = Admission::decode(data);
    let _ = SeedDocument::decode(data);
    let _ = PublishingLease::decode(data);
    let _ = Bid::decode(data);

    if let Ok(signed) = Signed::<Classified>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<ModeratorProfile>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<DisputeOutcome>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<PublicRuling>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Bond>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Receipt>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Review>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Reply>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Coupon>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<Offer>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<FeeRequest>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<FeeReceipt>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<CaseAccepted>::decode(data) {
        let _ = signed.verify();
    }
    if let Ok(signed) = Signed::<DisputeDecision>::decode(data) {
        let _ = signed.verify();
    }
});
