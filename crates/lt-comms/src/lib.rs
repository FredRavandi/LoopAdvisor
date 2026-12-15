//! Read-only data sources.
//!
//! Every source implements [`ReadOnlySource`], which has read methods only.
//! There is no way through this crate's public API to send a value to a
//! controller (`CLAUDE.md` §1.2, layer 2).
//!
//! M0 provides [`SimSource`] (built-in simulated plant) and [`ReplaySource`]
//! (recorded sessions and simple historian CSV). The live Logix source and
//! the CIP allowlist proxy are added in M3 inside the private `cip` module.

mod cip;
pub mod replay;
pub mod sim;
pub mod source;

pub use replay::ReplaySource;
pub use sim::{SimScenario, SimSource};
pub use source::{ReadOnlySource, SourceError};
