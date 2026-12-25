pub mod bot_activity;
pub const COLLECTOR_BUILD_ID: &str = env!("AITM_BUILD_ID");

pub mod conversation;
pub mod hooks;
pub mod ipc;
pub mod locale;
pub mod model;
pub mod monitor_clients;
#[cfg(target_os = "macos")]
pub mod permission;
pub mod store;
pub use model::*;
pub mod discovery;
pub mod inventory;
pub mod navigation;
pub mod process;
pub mod prompt;
pub mod session_clusters;
pub mod setup;
pub mod streams;
pub mod telemetry;
pub mod tool_calls;
pub mod tool_indexer;
pub mod update;
pub mod usage;
pub mod workspace;

pub mod collector;
pub mod doctor;
