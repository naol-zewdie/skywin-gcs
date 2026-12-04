//! Shared building blocks for every Skywin GCS core module.
//!
//! * [`codec`]: MAVLink frame decoding/encoding with the raw bytes kept (for routing and tlogs).
//! * [`px4`]: PX4 custom-mode encoding and flight-mode names.
//! * [`api`]: the versioned client <-> core WebSocket schema. TypeScript types are generated
//!   from it with ts-rs (`cargo test -p skywin-proto`).
//! * [`text`]: translatable text the core writes for operators (NF-07).

pub mod api;
pub mod codec;
pub mod live;
pub mod px4;
pub mod text;
pub mod time;

pub use mavlink;
pub use mavlink::dialects::common::MavMessage;

/// Version of the client <-> core message schema. Bump on any breaking change.
pub const SCHEMA_VERSION: u32 = 1;

/// Software version of the core, recorded in every audit entry and session record (NF-09).
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
