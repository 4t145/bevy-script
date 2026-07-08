//! Host-side (bevy/glam-coupled) intrinsic implementations.
//!
//! `bs-vm`'s [`IntrinsicRegistry::with_builtins`] seeds the host-agnostic
//! intrinsics (`f32::sqrt`, `Vec::push`, `String::len`, …). This module extends
//! that set with intrinsics whose semantics come from Bevy's own math types —
//! `Vec3` vector ops and `Transform::looking_at` — implemented by calling the
//! real `glam`/`bevy_transform` APIs so script-side results match Bevy exactly.
//!
//! Keeping these here (not in `bs-vm`) preserves the VM's host-agnostic layering:
//! the VM never links Bevy, and the set of Bevy-flavored intrinsics can grow
//! without touching the VM crate.
//!
//! ## Memory contract
//!
//! An intrinsic receives the receiver as `args[0]` and method arguments as
//! `args[1..]`. A struct-typed value (`Vec3`, `Transform`) is passed as its
//! linear-memory address; a nested struct field is itself stored as an address
//! (see the struct layout in `bs-mir`). Returning a struct means allocating it
//! in linear memory and returning its address.

use bevy_math::{Quat, Vec3};
use bs_vm::{IntrinsicRegistry, LinearMemory, VmError};

/// Byte offsets of `Vec3 { x, y, z }`'s f32 fields in linear memory. All three
/// are 4-byte f32 laid out sequentially (see `TypeLayout::compute`).
const VEC3_X: u32 = 0;
const VEC3_Y: u32 = 4;
const VEC3_Z: u32 = 8;
/// Size of a `Vec3` in linear memory (three f32).
const VEC3_SIZE: u32 = 12;

/// Byte offsets of `Transform { translation, rotation, scale }`'s fields. Each
/// field is a nested struct stored **by address** (a 4-byte u32 slot), so the
/// slots are at 0/4/8.
const TRANSFORM_TRANSLATION: u32 = 0;
const TRANSFORM_ROTATION: u32 = 4;
const TRANSFORM_SCALE: u32 = 8;
/// Size of a `Transform` in linear memory (three address slots).
const TRANSFORM_SIZE: u32 = 12;

/// Byte offsets of `Quat { x, y, z, w }`'s f32 fields in linear memory.
const QUAT_X: u32 = 0;
const QUAT_Y: u32 = 4;
const QUAT_Z: u32 = 8;
const QUAT_W: u32 = 12;
/// Size of a `Quat` in linear memory (four f32).
const QUAT_SIZE: u32 = 16;

/// Build the full intrinsic registry: `bs-vm`'s host-agnostic builtins plus the
/// Bevy/glam-coupled intrinsics defined here.
pub(crate) fn registry_with_host_intrinsics() -> IntrinsicRegistry {
    let mut reg = IntrinsicRegistry::with_builtins();
    reg.register("Vec3", "length", vec3_length);
    reg.register("Vec3", "normalize", vec3_normalize);
    reg.register("Vec3", "dot", vec3_dot);
    reg.register("Vec3", "cross", vec3_cross);
    reg.register("Vec3", "distance", vec3_distance);
    reg.register("Transform", "from_translation", transform_from_translation);
    reg.register("Transform", "looking_at", transform_looking_at);
    reg
}

/// Read a `Vec3` from linear memory at `addr`.
fn load_vec3(mem: &LinearMemory, addr: u32) -> Vec3 {
    Vec3::new(
        f32::from_bits(mem.load_u32(addr + VEC3_X)),
        f32::from_bits(mem.load_u32(addr + VEC3_Y)),
        f32::from_bits(mem.load_u32(addr + VEC3_Z)),
    )
}

/// Allocate a `Vec3` in linear memory and return its address.
fn store_vec3(mem: &mut LinearMemory, v: Vec3) -> u32 {
    let addr = mem.alloc(VEC3_SIZE);
    mem.store_u32(addr + VEC3_X, v.x.to_bits());
    mem.store_u32(addr + VEC3_Y, v.y.to_bits());
    mem.store_u32(addr + VEC3_Z, v.z.to_bits());
    addr
}

/// Allocate a `Quat` in linear memory and return its address.
fn store_quat(mem: &mut LinearMemory, q: Quat) -> u32 {
    let addr = mem.alloc(QUAT_SIZE);
    mem.store_u32(addr + QUAT_X, q.x.to_bits());
    mem.store_u32(addr + QUAT_Y, q.y.to_bits());
    mem.store_u32(addr + QUAT_Z, q.z.to_bits());
    mem.store_u32(addr + QUAT_W, q.w.to_bits());
    addr
}

// ----- Vec3 intrinsics -----

fn vec3_length(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok((load_vec3(mem, args[0] as u32).length().to_bits() as u64) & 0xFFFF_FFFF)
}

fn vec3_normalize(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let v = load_vec3(mem, args[0] as u32).normalize_or_zero();
    Ok(store_vec3(mem, v) as u64)
}

fn vec3_dot(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let a = load_vec3(mem, args[0] as u32);
    let b = load_vec3(mem, args[1] as u32);
    Ok(a.dot(b).to_bits() as u64)
}

fn vec3_cross(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let a = load_vec3(mem, args[0] as u32);
    let b = load_vec3(mem, args[1] as u32);
    Ok(store_vec3(mem, a.cross(b)) as u64)
}

fn vec3_distance(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let a = load_vec3(mem, args[0] as u32);
    let b = load_vec3(mem, args[1] as u32);
    Ok(a.distance(b).to_bits() as u64)
}

// ----- Transform intrinsics -----

/// `Transform::from_translation(t)` — a new `Transform` at `t` with identity
/// rotation and unit scale. Allocates the whole `Transform` (three nested
/// structs, each by address).
fn transform_from_translation(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let t = bevy_transform::components::Transform::from_translation(load_vec3(mem, args[0] as u32));
    Ok(store_transform(mem, &t) as u64)
}

/// `Transform::looking_at(&self, target, up)` — a copy of the receiver rotated so
/// its forward axis points at `target`. Reads the receiver's translation/scale,
/// applies the real `bevy_transform` look-at, and writes a fresh `Transform`.
fn transform_looking_at(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let self_addr = args[0] as u32;
    let translation = load_vec3(mem, mem.load_u32(self_addr + TRANSFORM_TRANSLATION));
    let scale = load_vec3(mem, mem.load_u32(self_addr + TRANSFORM_SCALE));
    let target = load_vec3(mem, args[1] as u32);
    let up = load_vec3(mem, args[2] as u32);

    let mut t = bevy_transform::components::Transform::from_translation(translation);
    t.scale = scale;
    t = t.looking_at(target, up);
    Ok(store_transform(mem, &t) as u64)
}

/// Allocate a `Transform` in linear memory: three nested-struct slots, each
/// holding the address of its freshly-allocated `Vec3`/`Quat`. Returns the
/// `Transform`'s base address.
fn store_transform(mem: &mut LinearMemory, t: &bevy_transform::components::Transform) -> u32 {
    let translation_addr = store_vec3(mem, t.translation);
    let rotation_addr = store_quat(mem, t.rotation);
    let scale_addr = store_vec3(mem, t.scale);
    let base = mem.alloc(TRANSFORM_SIZE);
    mem.store_u32(base + TRANSFORM_TRANSLATION, translation_addr);
    mem.store_u32(base + TRANSFORM_ROTATION, rotation_addr);
    mem.store_u32(base + TRANSFORM_SCALE, scale_addr);
    base
}
