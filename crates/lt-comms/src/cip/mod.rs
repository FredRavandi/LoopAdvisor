//! Live Logix source and CIP allowlist proxy (M3).
//!
//! Layout:
//!
//! - `wire`: EtherNet/IP and CIP frame layouts (pure parsers and builders);
//! - `policy`: the allowlist (pure);
//! - `proxy`: the loopback relay that applies the policy to every frame;
//! - `attrs`: libplctag attribute strings from validated parts;
//! - `ffi`: the only `unsafe` code in the workspace, a read-only wrapper
//!   around libplctag;
//! - `identity`: the controller identity read, through the proxy;
//! - `decode`: values, tag listings and templates (pure);
//! - `tagmap`: built-in and user tag maps (pure);
//! - `source`: [`CipSource`], the only part reachable from outside, and only
//!   through the `ReadOnlySource` trait.
//!
//! Only types that describe what to connect to, and the source itself, are
//! public. Nothing else in this module can reach the network from outside
//! the crate (`CLAUDE.md` §1.2, layer 2).

#[cfg(test)]
mod abtest;
mod attrs;
mod decode;
mod ffi;
mod identity;
mod policy;
mod proxy;
mod source;
mod tagmap;
#[cfg(test)]
mod tests;
mod wire;

pub use attrs::{AttrError, CipPath, PlcFamily};
pub use proxy::{CapturedFrame, Direction, ProxyStats};
pub use source::{
    CipSource, ConnectSpec, DEFAULT_POLL_S, LoopSelection, MAX_REQUESTS_PER_S, MIN_POLL_S,
};
pub use tagmap::{DiscoveryOptions, TagMapFile, kind_name};

/// Name and version of the CIP library linked into this crate, for the
/// About box (other crates must not name it themselves; `check-readonly`).
pub const COMMS_LIBRARY: &str = "libplctag 2.6.3 (Mozilla Public License 2.0)";

/// The licence notice of [`COMMS_LIBRARY`], shipped with the application.
pub const COMMS_LIBRARY_LICENCE: &str = include_str!("../../licenses/libplctag-MPL-2.0.txt");
