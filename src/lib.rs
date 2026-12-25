pub mod backend;
mod ledger;
pub mod mcp;
mod money;
pub mod network;
mod proposal;
pub const NAME: &str = env!("CARGO_PKG_NAME");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
