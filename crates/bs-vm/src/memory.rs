//! Linear memory — the heap for all struct/array/enum/string data.
#![allow(dead_code, clippy::needless_range_loop)]
//!
//! All non-primitive values live in linear memory. The VM stack holds only
//! `u64` raw values — primitives are stored directly, struct/array/etc.
//! are stored as a `u32` address into this memory.
//!
//! ## Layout
//!
//! Memory is a flat `Vec<u8>`. Allocation bumps a cursor; deallocation
//! is deferred (arena style — freed when the VM resets between ticks).
//!
//! ## Type-safe access
//!
//! `load_u32`/`store_u32`/`load_f32`/`store_f32` etc. provide typed
//! access at byte offsets. The compiler computes offsets at compile time
//! from `TypeLayout`, so runtime access is a single pointer dereference.

use std::cell::UnsafeCell;

/// The linear memory heap. All struct/array/enum data lives here.
///
/// Thread-safety: `UnsafeCell` for interior mutability, safe because
/// the MIR borrow checker guarantees no aliased `&mut`.
/// `Send` is safe because the VM is single-threaded per tick.
pub struct LinearMemory {
    data: UnsafeCell<Vec<u8>>,
    /// Bump allocator cursor — next free byte.
    cursor: u32,
}

unsafe impl Send for LinearMemory {}

impl LinearMemory {
    /// Create a new memory with the given initial capacity.
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            data: UnsafeCell::new(Vec::with_capacity(cap)),
            cursor: 0,
        }
    }

    /// Allocate `size` bytes, returning the base address.
    /// Alignment is handled by the caller (compiler pads struct sizes).
    pub fn alloc(&mut self, size: u32) -> u32 {
        let addr = self.cursor;
        // Ensure capacity.
        let data = unsafe { &mut *self.data.get() };
        while data.len() < (self.cursor + size) as usize {
            data.push(0);
        }
        self.cursor += size;
        addr
    }

    /// Reset the memory — free all allocations.
    /// Called between VM ticks (system updates).
    pub fn reset(&mut self) {
        self.cursor = 0;
        let data = unsafe { &mut *self.data.get() };
        data.clear();
    }

    // ===== Typed loads =====

    /// Load a `u8` at `addr`.
    pub fn load_u8(&self, addr: u32) -> u8 {
        let data = unsafe { &*self.data.get() };
        data[addr as usize]
    }

    /// Load a `u16` at `addr`.
    pub fn load_u16(&self, addr: u32) -> u16 {
        let data = unsafe { &*self.data.get() };
        let i = addr as usize;
        u16::from_le_bytes([data[i], data[i + 1]])
    }

    /// Load a `u32` at `addr`.
    pub fn load_u32(&self, addr: u32) -> u32 {
        let data = unsafe { &*self.data.get() };
        let i = addr as usize;
        u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
    }

    /// Load a `u64` at `addr`.
    pub fn load_u64(&self, addr: u32) -> u64 {
        let data = unsafe { &*self.data.get() };
        let i = addr as usize;
        u64::from_le_bytes([
            data[i],
            data[i + 1],
            data[i + 2],
            data[i + 3],
            data[i + 4],
            data[i + 5],
            data[i + 6],
            data[i + 7],
        ])
    }

    /// Load an `f32` at `addr`.
    pub fn load_f32(&self, addr: u32) -> f32 {
        f32::from_bits(self.load_u32(addr))
    }

    /// Load an `f64` at `addr`.
    pub fn load_f64(&self, addr: u32) -> f64 {
        f64::from_bits(self.load_u64(addr))
    }

    // ===== Typed stores =====

    /// Store a `u8` at `addr`.
    pub fn store_u8(&self, addr: u32, val: u8) {
        let data = unsafe { &mut *self.data.get() };
        data[addr as usize] = val;
    }

    /// Store a `u16` at `addr`.
    pub fn store_u16(&self, addr: u32, val: u16) {
        let data = unsafe { &mut *self.data.get() };
        let i = addr as usize;
        let b = val.to_le_bytes();
        data[i] = b[0];
        data[i + 1] = b[1];
    }

    /// Store a `u32` at `addr`.
    pub fn store_u32(&self, addr: u32, val: u32) {
        let data = unsafe { &mut *self.data.get() };
        let i = addr as usize;
        let b = val.to_le_bytes();
        data[i] = b[0];
        data[i + 1] = b[1];
        data[i + 2] = b[2];
        data[i + 3] = b[3];
    }

    /// Store a `u64` at `addr`.
    pub fn store_u64(&self, addr: u32, val: u64) {
        let data = unsafe { &mut *self.data.get() };
        let i = addr as usize;
        let b = val.to_le_bytes();
        data[i..i + 8].copy_from_slice(&b);
    }

    /// Store an `f32` at `addr`.
    pub fn store_f32(&self, addr: u32, val: f32) {
        self.store_u32(addr, val.to_bits());
    }

    /// Store an `f64` at `addr`.
    pub fn store_f64(&self, addr: u32, val: f64) {
        self.store_u64(addr, val.to_bits());
    }

    /// Copy `len` bytes from `src` to `dst`.
    pub fn copy(&self, dst: u32, src: u32, len: u32) {
        let data = unsafe { &mut *self.data.get() };
        let dst_i = dst as usize;
        let src_i = src as usize;
        let len_i = len as usize;
        data.copy_within(src_i..src_i + len_i, dst_i);
    }

    /// Get the current allocation cursor (for save/restore in function calls).
    pub fn cursor(&self) -> u32 {
        self.cursor
    }

    /// Restore the cursor to a previous value (for arena-style cleanup).
    pub fn restore_cursor(&mut self, cursor: u32) {
        self.cursor = cursor;
    }
}

impl Default for LinearMemory {
    fn default() -> Self {
        Self::with_capacity(4096)
    }
}

/// The size in bytes of a value of a given `ValType` in linear memory.
pub fn val_type_size(vt: ValType) -> u32 {
    match vt {
        ValType::I8 | ValType::U8 | ValType::Bool => 1,
        ValType::I16 | ValType::U16 => 2,
        ValType::I32 | ValType::U32 | ValType::F32 => 4,
        ValType::I64 | ValType::U64 | ValType::F64 => 8,
    }
}

/// A struct type's memory layout — field offsets and total size.
///
/// Computed at compile time from `TypeMap::struct_fields`.
/// Fields are laid out sequentially with natural alignment
/// (each field aligned to its own size).
#[derive(Debug, Clone, PartialEq)]
pub struct TypeLayout {
    /// (field_name, field_type, byte_offset) in declaration order.
    pub fields: Vec<(String, ValType, u16)>,
    /// Total size of the struct in bytes (aligned to max field align).
    pub total_size: u16,
}

impl TypeLayout {
    /// Compute a `TypeLayout` from field name→type pairs.
    ///
    /// Fields are laid out sequentially with natural alignment:
    /// each field is aligned to its own size (1/2/4/8 bytes).
    /// Non-numeric fields (struct/array/etc.) are stored as a
    /// `u32` address (4 bytes, 4-aligned).
    pub fn compute(fields: &[(String, bs_types::ty::Ty)]) -> Self {
        Self::compute_with(fields, ty_to_val_type)
    }

    /// Like [`compute`](Self::compute), but resolves each field's [`ValType`]
    /// through the given `resolve` closure.
    ///
    /// The built-in [`compute`](Self::compute) guesses numeric types from
    /// hardcoded builtin `DefId`s (fragile — it has no `DefMap`). Callers that
    /// hold a `DefMap` should pass a name-based resolver here for correctness.
    pub fn compute_with(
        fields: &[(String, bs_types::ty::Ty)],
        resolve: impl Fn(&bs_types::ty::Ty) -> Option<ValType>,
    ) -> Self {
        let mut offset: u16 = 0;
        let mut result = Vec::with_capacity(fields.len());
        let mut max_align: u16 = 1;

        for (name, ty) in fields {
            let vt = resolve(ty);
            let size = match vt {
                Some(vt) => val_type_size(vt) as u16,
                None => 4, // non-numeric → handle (u32 address)
            };
            let align = size.min(8);
            // Align offset up.
            offset = (offset + align - 1) & !(align - 1);
            let vt_resolved = vt.unwrap_or(ValType::U32); // handle treated as U32
            result.push((name.clone(), vt_resolved, offset));
            offset += size;
            max_align = max_align.max(align);
        }
        // Pad total size to max alignment.
        let total_size = (offset + max_align - 1) & !(max_align - 1);
        TypeLayout {
            fields: result,
            total_size,
        }
    }

    /// Look up a field's byte offset by name.
    pub fn field_offset(&self, name: &str) -> Option<u16> {
        self.fields
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, _, offset)| *offset)
    }

    /// Look up a field's type by name.
    pub fn field_type(&self, name: &str) -> Option<ValType> {
        self.fields
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, vt, _)| *vt)
    }
}

/// Try to convert a `Ty` to a `ValType`. Returns `None` for non-numeric
/// types (struct/array/enum — stored as handles).
fn ty_to_val_type(ty: &bs_types::ty::Ty) -> Option<ValType> {
    match ty {
        bs_types::ty::Ty::Named { def_id, .. } => {
            // The def_map is not available here, so we use the
            // DefId-based approach: builtins i32=DefId(3), f32=DefId(10), etc.
            // This is fragile — a better approach would pass def_map.
            // For now, match on common builtin DefIds.
            match def_id.0 {
                1 => Some(ValType::I8),
                2 => Some(ValType::I16),
                3 => Some(ValType::I32),
                4 => Some(ValType::I64),
                5 => Some(ValType::U8),
                6 => Some(ValType::U16),
                7 => Some(ValType::U32),
                8 => Some(ValType::U64),
                10 => Some(ValType::F32),
                11 => Some(ValType::F64),
                12 => Some(ValType::Bool),
                _ => None,
            }
        }
        _ => None,
    }
}

// Re-export ValType from op for convenience.
pub use crate::op::ValType;
