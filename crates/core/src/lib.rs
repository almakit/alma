//! Event-sourced store for the self model.
//!
//! The event log is the source of truth (append-only); facets are a projection
//! that can always be rebuilt by replaying the log.

pub mod catalog;
pub mod cold_start;
pub mod craft;
pub mod dimensions;
pub mod grants;
pub mod lens;
pub mod model;
pub mod onboarding;
pub mod portability;
pub mod profile;
pub mod proposals;
pub mod reconcile;
pub mod seed;
mod sql;
pub mod store;

pub use catalog::{catalog, CatalogEntry, LensTier};
pub use cold_start::CandidateFacet;
pub use dimensions::{
    propose_save, validate_dimension, validate_known_dimension, SaveProposal, SuggestionPriority,
};
pub use grants::{AccessError, Grant};
pub use lens::{parse_lens, LensInput};
pub use portability::{export_self, import_self, ImportedSelf, SelfKey};
pub use profile::parse_profile;
pub use proposals::{Proposal, ProposalStatus};
pub use reconcile::reconcile;
pub use store::Store;
