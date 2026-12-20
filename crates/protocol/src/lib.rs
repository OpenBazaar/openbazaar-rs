//! Signed store and listing records, plus the private order and dispute types.
//!
//! A listing's address is the hash of its canonical body. Orders are not
//! catalog records. Payment and escrow values in this crate are types only.

#![forbid(unsafe_code)]

mod commerce;
#[cfg(test)]
mod commerce_tests;
mod content;
mod coupon;
mod dispute;
mod dispute_fee;
#[cfg(test)]
mod dispute_fee_tests;
mod encode;
mod error;
mod escrow;
mod fixture_labels;
mod fixtures;
mod keys;
mod labeler;
mod listing;
mod listing_details;
#[cfg(test)]
mod listing_v6_tests;
mod moderator_profile;
pub mod plain_text;
pub mod public_text;
mod offer;
mod order;
mod payment;
pub mod pricing;
#[cfg(test)]
mod pricing_tests;
mod reputation;
mod review;
mod admission;
mod catalog_index;
mod pow_lease;
mod classified;
mod seed;
mod terms;
#[cfg(test)]
mod terms_tests;
mod shipping;
mod sign;
mod signed;
mod store;
mod taxonomy;
mod variants;

pub use commerce::{Availability, Commerce, Condition, Pricing, Purchase, Returns, Sale, Tier, MAX_SPECIFICS, MAX_TIERS};
pub use content::{ContentLabel, ContentRating, ContentTags};
pub use dispute::{DisputeEnvelope, DisputePlaintext};
pub use dispute_fee::{
    CaseAccepted, DisputeDecision, FeeInvoice, FeePayment, FeeReceipt, FeeRequest, SignedCaseAccepted,
    SignedDisputeDecision, SignedFeeReceipt, SignedFeeRequest, DECISION_BUYER, DECISION_DENIED_BUYER,
    DECISION_DENIED_VENDOR, DECISION_RECUSED, DECISION_VENDOR,
};
pub use error::Error;
pub use escrow::{EscrowBranch, EscrowTerms};
pub use fixture_labels::{fixture_label_sets, fixture_labeler_key};
pub use fixtures::{
    fixture_catalog, fixture_dispute, fixture_keys, fixture_media, fixture_order, fixture_store_keys,
    package_rate, Catalog, FixtureKeys, FixtureStoreKeys, Moderator,
};
pub use keys::KeyRole;
pub use labeler::{resolve_labels, LabelEntry, LabelSet, LabelTarget, ResolvedLabel};
pub use listing::{Listing, ListingHash, ListingKind};
pub use listing_details::{FiatPrice, ListingDetails, ListingId, MAX_IMAGES};
pub use coupon::{Coupon, Discount, SignedCoupon, MAX_COUPON_LISTINGS};
pub use moderator_profile::{
    ModeratorProfile, SignedModeratorProfile, MAX_MODERATOR_DESCRIPTION, MAX_MODERATOR_LANGUAGES, MAX_MODERATOR_TERMS,
};
pub use offer::{Bid, Offer, SignedOffer};
pub use order::{OrderEnvelope, OrderPlaintext};
pub use reputation::{
    accept_bond, bond_script, ruling_digest, Bond, BondLock, DisputeOutcome, PublicRuling, SignedBond,
    SignedDisputeOutcome, SignedPublicRuling, FAVORED_BUYER, FAVORED_VENDOR, MAINNET_BOND_REFUSAL, MIN_BOND_LOCK,
    MIN_BOND_SATS, NETWORK_MAINNET, NETWORK_TESTNET4,
};
pub use review::{Receipt, Reply, Review, SignedReceipt, SignedReply, SignedReview, MAX_REVIEW_TEXT};
pub use shipping::{Service, Shipping, MAX_SERVICES, MAX_SERVICE_REGIONS};
pub use signed::{Signed, Terms};
pub use taxonomy::{taxonomy_name, TAXONOMY};
pub use variants::{Axis, Variant, VariantId, Variants, MAX_AXES, MAX_AXIS_VALUES, MAX_VARIANTS};
pub use admission::{store_fee_key, store_fee_secret, Admission, ADMISSION_LEN};
pub use catalog_index::{AdmissionIndex, CatalogIndex, MAX_INDEX_ENTRIES};
pub use classified::{
    add_days, day_from_unix, Classified, ClassifiedCategory, ClassifiedKind, SignedClassified,
    DEFAULT_LIFE_DAYS, MAX_BODY, MAX_LIFE_DAYS, MAX_TITLE,
};
pub use payment::DirectPay;
pub use pow_lease::{
    epoch_at, leading_zero_bits, PublishingLease, PRODUCTION_DIFFICULTY, PRODUCTION_EPOCH_SECS,
    TEST_DIFFICULTY, TEST_EPOCH_SECS,
};
pub use seed::{SeedDocument, MAX_INTRODUCTIONS};
pub use terms::{
    notice_blocks, DirectoryTerms, HeadView, Refusal, TermsEntry, TermsSchedule, EPOCH_BLOCKS, FEE_CONFS, FEE_SATS, MAX_EPOCH_BLOCKS,
    MAX_TERMS, MIN_FEE_SATS, NOTICE_BLOCKS, RELAX_NOTICE_BLOCKS, SKEW_BLOCKS, TERMS_ENTRY_LEN,
};
pub use sign::{secret_from_label, xonly};
pub use store::{CountryCode, Store, StoreDetails, StoreId, StoreProfile, MAX_NAME};
