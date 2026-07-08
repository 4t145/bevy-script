//! bs-runtime — the Bevy integration layer for BevyScript.
//!
//! This is the only crate that depends on `bevy_*`. It bridges the
//! platform-agnostic VM (`bs-vm`) to a real Bevy `World`:
//!
//! - [`host`] — the reflect-backed [`HostArena`] implementing `bs_vm::HostAccess`,
//! - [`world_bridge`] — driving a system's query/resource access from its
//!   compiled signature against a real `World`.
//!
//! Coming next: `ScriptSystem` (`impl bevy_ecs::system::System`) and
//! `ScriptPlugin` (`impl bevy_app::Plugin`) wrapping compiled chunks.

pub mod access;
pub mod compile;
pub mod driver;
pub mod dynamic;
pub mod host;
pub mod intrinsics;
pub mod message;
pub mod native;
pub mod plugin;
pub mod script_system;
pub mod world_bridge;

pub use access::{are_compatible, build_access_set};
pub use compile::{CompiledModule, compile_loaded, compile_module, compile_path};
pub use dynamic::{LeafValue, ScriptComponent};
pub use host::{HostArena, HostValue};
pub use message::ScriptMessages;
pub use native::{
    NativeAssetRegistry, NativeInputRegistry, NativeMessageRegistry, NativeTypeRegistry,
};
pub use plugin::{ScriptLabel, ScriptPlugin, SystemArtifact};
pub use script_system::ScriptSystem;
pub use world_bridge::ComponentRegistry;
