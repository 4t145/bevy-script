//! Host-method ids — the shared contract between MIR codegen (which assigns the
//! id when lowering a recognized host call) and the runtime (which dispatches on
//! it). The VM (`bs-vm`) stays host-agnostic: `Op::HostMethod { method, .. }`
//! carries only this opaque `u32`, so exposing a new host method touches codegen
//! + runtime, never the VM opcode set.
//!
//! Ids are compile-time constants (like intrinsic import indices). Keep them
//! stable and dense.

/// `AssetServer::load(path)` — load an asset by path, return a `Handle`.
pub const ASSET_LOAD: u32 = 0;
/// `Assets::add(value)` — insert a freshly built asset, return a `Handle`.
pub const ASSET_ADD: u32 = 1;
/// `ButtonInput[T]::pressed(t)` — is the button currently held? Returns bool.
pub const BUTTON_PRESSED: u32 = 2;
/// `ButtonInput[T]::just_pressed(t)` — pressed this frame? Returns bool.
pub const BUTTON_JUST_PRESSED: u32 = 3;
/// `ButtonInput[T]::just_released(t)` — released this frame? Returns bool.
pub const BUTTON_JUST_RELEASED: u32 = 4;
