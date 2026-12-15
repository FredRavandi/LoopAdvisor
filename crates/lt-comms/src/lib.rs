//! Read-only data sources.
//!
//! Every source implements [`ReadOnlySource`], which has read methods only.
//! There is no way through this crate's public API to send a value to a
//! controller (`CLAUDE.md` §1.2, layer 2).
//!
//! [`SimSource`] runs built-in or TOML simulation scenarios ([`scenario`]);
//! [`ReplaySource`] plays recorded sessions and simple historian CSV. The
//! live Logix source and the CIP allowlist proxy are added in M3 inside the
//! private `cip` module.

mod cip;
pub mod replay;
pub mod scenario;
pub mod sim;
pub mod source;

pub use replay::ReplaySource;
pub use scenario::SimScenario;
pub use sim::SimSource;
pub use source::{ReadOnlySource, SourceError};
