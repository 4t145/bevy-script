//! `HostAccess` — the VM's callback interface to the host world.
//!
//! The VM is platform-agnostic: it executes bytecode and, for host opcodes
//! (`HostReadLeaf`, `QueryNext`, …), calls back through this trait. The host
//! (e.g. the Bevy integration in `bs-runtime`) implements it to bridge to real
//! ECS storage. **No method here mentions any host-specific type** — everything
//! crosses the boundary as `u32` handles, `LeafType`, and raw `u64` words — so
//! `bs-vm` stays free of Bevy.
//!
//! Handles are opaque `u32`s minted by the host:
//! - a **ref handle** points at a (possibly projected) reflect value,
//! - a **cursor handle** is a query iteration cursor.

use crate::memory::LinearMemory;
use crate::op::{LeafType, MemLayout};

/// The host-side reflect/query operations the VM invokes for host opcodes.
///
/// All fallible methods return `Err(String)` describing the failure; the VM
/// surfaces it as [`VmError::HostError`](crate::vm::VmError::HostError).
pub trait HostAccess {
    // ----- typeless field access (fallback path) -----

    /// Read a field by name from a host value, as a raw `u64`.
    ///
    /// # Errors
    /// Host-defined (bad handle, missing field, unsupported leaf type).
    fn get_field_raw(&self, handle: u32, name: &str) -> Result<u64, String>;

    /// Write a raw `u64` into a named field of a host value.
    ///
    /// # Errors
    /// Host-defined (bad handle, missing field, unsupported leaf type).
    fn set_field_raw(&mut self, handle: u32, name: &str, value: u64) -> Result<(), String>;

    // ----- projection + typed leaf access (hot path) -----

    /// Project a ref handle by field index, returning a child ref handle.
    ///
    /// # Errors
    /// Host-defined (bad handle).
    fn project(&mut self, ref_handle: u32, field: u16) -> Result<u32, String>;

    /// Read the leaf a ref handle points at as `ty`, returning a raw `u64`.
    ///
    /// # Errors
    /// Host-defined (bad handle, path walk failure, type mismatch).
    fn read_leaf_raw(&self, ref_handle: u32, ty: LeafType) -> Result<u64, String>;

    /// Write a raw `u64` into the leaf a ref handle points at as `ty`.
    ///
    /// # Errors
    /// Host-defined (bad handle, path walk failure, type mismatch, bad value).
    fn write_leaf_raw(&mut self, ref_handle: u32, ty: LeafType, value: u64) -> Result<(), String>;

    /// Overwrite the struct a ref handle points at by reading a script struct
    /// from linear `memory` at `addr`, per `layout`.
    ///
    /// The only host callback handed `&LinearMemory`: it walks the struct's
    /// bytes (recursing into nested-struct fields via their stored addresses)
    /// and rebuilds the reflect value.
    ///
    /// # Errors
    /// Host-defined (bad handle, not a struct, bad value).
    fn write_struct_from_memory(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        addr: u32,
        layout: &MemLayout,
    ) -> Result<(), String>;

    /// Serialize the reflect struct a ref handle points at into freshly
    /// allocated linear `memory` per `layout`, returning its base address.
    ///
    /// The reverse of [`write_struct_from_memory`](Self::write_struct_from_memory):
    /// reads the reflect value and writes it (allocating) into linear memory.
    ///
    /// # Errors
    /// Host-defined (bad handle, not a struct, unsupported field).
    fn read_struct_into_memory(
        &self,
        memory: &mut LinearMemory,
        ref_handle: u32,
        layout: &MemLayout,
    ) -> Result<u32, String>;

    // ----- opaque values (e.g. asset handles) -----

    /// Clone the opaque reflect value a ref handle points at into a fresh arena
    /// slot, returning the slot handle. The script holds the slot as an opaque
    /// value; it cannot inspect the contents. Backs [`Op::HostReadOpaque`].
    ///
    /// [`Op::HostReadOpaque`]: crate::op::Op::HostReadOpaque
    ///
    /// # Errors
    /// Host-defined (bad handle).
    fn read_opaque(&mut self, ref_handle: u32) -> Result<u32, String>;

    /// Clone the opaque value held in arena slot `value_slot` into the reflect
    /// field a ref handle points at. Backs [`Op::HostWriteOpaque`].
    ///
    /// [`Op::HostWriteOpaque`]: crate::op::Op::HostWriteOpaque
    ///
    /// # Errors
    /// Host-defined (bad handle, type mismatch).
    fn write_opaque(&mut self, ref_handle: u32, value_slot: u32) -> Result<(), String>;

    // ----- enum access -----

    /// Read the current variant index of the enum a ref handle points at.
    ///
    /// # Errors
    /// Host-defined (bad handle, not an enum).
    fn variant_raw(&self, ref_handle: u32) -> Result<u32, String>;

    /// Overwrite the enum a ref handle points at with a unit variant.
    ///
    /// # Errors
    /// Host-defined (bad handle, not an enum, variant out of range).
    fn set_unit_variant(&mut self, ref_handle: u32, variant: u32) -> Result<(), String>;

    /// Overwrite the enum a ref handle points at with `variant` carrying a tuple
    /// payload. `slots` describes each field (leaf or nested struct); `words`
    /// holds the corresponding raw stack words (a leaf's value, or a struct's
    /// linear-memory address). Struct slots are read from `memory` per layout.
    ///
    /// # Errors
    /// Host-defined (bad handle, not an enum, variant out of range, bad value).
    fn set_variant_payload(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        variant: u32,
        slots: &[crate::op::PayloadSlot],
        words: &[u64],
    ) -> Result<(), String>;

    // ----- query iteration -----

    /// Open an iteration cursor over query `query_idx`, returning its handle.
    fn query_iter(&mut self, query_idx: u16) -> u32;

    /// Advance a query cursor to the next row, returning whether one exists.
    ///
    /// # Errors
    /// Host-defined (bad cursor handle).
    fn query_next(&mut self, cursor: u32) -> Result<bool, String>;

    /// Return a ref handle to field `field` of a cursor's current row.
    ///
    /// # Errors
    /// Host-defined (bad cursor, no current row, field out of range).
    fn query_row_field(&mut self, cursor: u32, field: u16) -> Result<u32, String>;

    /// Random-access query `query_idx` by `entity` (Bevy's `Query::get`) and
    /// build an `Option` value in linear `memory`: `Some(cursor)` positioned at
    /// that entity, or `None`. Returns the `Option`'s base address.
    ///
    /// # Errors
    /// Host-defined (bad query index).
    fn query_get(
        &mut self,
        memory: &mut LinearMemory,
        query_idx: u16,
        entity: u64,
    ) -> Result<u32, String>;

    // ----- deferred structured effects (Commands / MessageWriter) -----

    /// Perform a structured deferred effect ([`Op::HostEffect`]). `kind` selects
    /// the command; `key` is the script type id; `args` are the popped stack
    /// words (per [`EffectKind::arity`]); `layout` reads a built value from
    /// `memory` when the effect carries one. Returns the effect's `u64` result
    /// (an `EntityCommands` handle, or `0` for unit effects).
    ///
    /// One method for the whole command family — new commands add an
    /// [`EffectKind`] variant and a match arm here, not a new trait method.
    ///
    /// [`Op::HostEffect`]: crate::op::Op::HostEffect
    ///
    /// # Errors
    /// Host-defined (bad handle, bad value).
    fn host_effect(
        &mut self,
        memory: &LinearMemory,
        kind: crate::op::EffectKind,
        key: u32,
        args: &[u64],
        layout: &MemLayout,
    ) -> Result<u64, String>;

    // ----- synchronous value-returning host methods -----

    /// Perform a synchronous host method that needs World/host state and returns
    /// a value ([`Op::HostMethod`]). `kind` selects the method; `key` is a script
    /// type id the host maps to what it needs (e.g. the asset type for a load);
    /// `args` are the popped stack words (per [`HostMethodKind::arity`]). Returns
    /// the `u64` result — typically an arena slot handle for an opaque return
    /// (e.g. an asset `Handle`).
    ///
    /// One method for the family — new value-returning host methods add a
    /// [`HostMethodKind`] variant and a match arm here, not a new trait method.
    ///
    /// [`Op::HostMethod`]: crate::op::Op::HostMethod
    /// [`HostMethodKind`]: crate::op::HostMethodKind
    /// [`HostMethodKind::arity`]: crate::op::HostMethodKind::arity
    ///
    /// # Errors
    /// Host-defined (unknown type, load failure).
    fn host_method(
        &mut self,
        memory: &LinearMemory,
        kind: crate::op::HostMethodKind,
        key: u32,
        args: &[u64],
        layout: &MemLayout,
    ) -> Result<u64, String>;
}
