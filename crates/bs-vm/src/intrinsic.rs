//! Intrinsic method registry and built-in implementations.
//!
//! Intrinsics are method-shaped host functions (`f32::sqrt`, `Vec::push`, …)
//! whose receiver is `args[0]` and method arguments are `args[1..]`.
//!
//! They are NOT a global hardcoded set. An [`IntrinsicRegistry`] owns the
//! `(type, method) -> ImportFn` mapping. [`IntrinsicRegistry::with_builtins`]
//! seeds it with the standard library intrinsics, and a host can
//! [`register`](IntrinsicRegistry::register) its own before compilation.
//!
//! ## Two-phase use
//!
//! - **Compile time**: the compiler calls [`IntrinsicRegistry::lookup`] to decide
//!   which `(type, method)` pairs are intrinsics and assigns each an `import_idx`.
//! - **Link time**: [`IntrinsicRegistry::build_table`] turns the ordered import
//!   keys into the indexed `Vec<ImportFn>` consumed by [`Vm::set_imports`].
//!
//! At runtime the VM resolves `CallImport { import_idx }` by O(1) index into
//! that table, so the registry is not consulted on the hot path.
//!
//! [`Vm::set_imports`]: crate::vm::Vm::set_imports

use std::collections::HashMap;

use crate::memory::LinearMemory;
use crate::op::ImportFn;
use crate::value::{decode_f32, encode_f32};
use crate::vm::VmError;

/// Registry of intrinsic method implementations, keyed by `(type, method)`.
///
/// Seed it with [`with_builtins`](Self::with_builtins) and extend it with
/// [`register`](Self::register). It is consulted only during compilation and
/// linking, never at VM runtime.
#[derive(Clone, Default)]
pub struct IntrinsicRegistry {
    fns: HashMap<(String, String), ImportFn>,
}

impl IntrinsicRegistry {
    /// Create an empty registry with no intrinsics registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a registry pre-seeded with the standard built-in intrinsics.
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register_builtins();
        reg
    }

    /// Register (or override) the intrinsic for `(type_name, method_name)`.
    pub fn register(
        &mut self,
        type_name: impl Into<String>,
        method_name: impl Into<String>,
        f: ImportFn,
    ) {
        self.fns.insert((type_name.into(), method_name.into()), f);
    }

    /// Look up the intrinsic implementation for `(type_name, method_name)`.
    pub fn lookup(&self, type_name: &str, method_name: &str) -> Option<ImportFn> {
        self.fns
            .get(&(type_name.to_string(), method_name.to_string()))
            .copied()
    }

    /// Build the import function table from ordered import keys.
    ///
    /// The resulting `Vec<ImportFn>` is indexed by `import_idx`: entry `i`
    /// corresponds to `import_keys[i]`. Keys with no registered intrinsic map
    /// to [`unknown_intrinsic`], which errors if ever called.
    pub fn build_table(&self, import_keys: &[(String, String)]) -> Vec<ImportFn> {
        import_keys
            .iter()
            .map(|(type_name, method_name)| {
                self.lookup(type_name, method_name)
                    .unwrap_or(unknown_intrinsic as ImportFn)
            })
            .collect()
    }

    fn register_builtins(&mut self) {
        self.register("f32", "sqrt", f32_sqrt);
        self.register("f32", "abs", f32_abs);
        self.register("f32", "sin", f32_sin);
        self.register("f32", "cos", f32_cos);
        self.register("f32", "tan", f32_tan);
        self.register("f32", "floor", f32_floor);
        self.register("f32", "ceil", f32_ceil);
        self.register("f32", "round", f32_round);
        self.register("f32", "clamp", f32_clamp);
        self.register("f32", "min", f32_min);
        self.register("f32", "max", f32_max);
        self.register("Vec", "index", array_index);
        self.register("Vec", "get", array_index);
        self.register("Vec", "set_mut", array_set_mut);
        self.register("Vec", "len", array_len);
        self.register("Vec", "push", array_push);
        self.register("String", "len", string_len);
        self.register("String", "to_uppercase", string_to_uppercase);
        self.register("String", "to_lowercase", string_to_lowercase);
        self.register("String", "trim", string_trim);
    }
}

/// Fallback for an `import_idx` whose key has no registered intrinsic.
///
/// # Errors
///
/// Always returns [`VmError::HostError`]; reaching it means the compiler
/// assigned an import index for a `(type, method)` the registry can't satisfy.
pub fn unknown_intrinsic(_mem: &mut LinearMemory, _args: &[u64]) -> Result<u64, VmError> {
    Err(VmError::HostError("unknown intrinsic".to_string()))
}

/// Byte offset of the element payload in the array/string memory layout.
/// The first 4 bytes hold the `u32` length.
const ELEM_BASE: u32 = 4;

/// Size in bytes of an array element slot (one raw 64-bit word).
const ELEM_SIZE: u32 = 8;

// ----- f32 intrinsics -----

fn f32_sqrt(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).sqrt()))
}

fn f32_abs(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).abs()))
}

fn f32_sin(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).sin()))
}

fn f32_cos(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).cos()))
}

fn f32_tan(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).tan()))
}

fn f32_floor(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).floor()))
}

fn f32_ceil(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).ceil()))
}

fn f32_round(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).round()))
}

fn f32_clamp(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let f = decode_f32(args[0]);
    let lo = decode_f32(args[1]);
    let hi = decode_f32(args[2]);
    Ok(encode_f32(f.clamp(lo, hi)))
}

fn f32_min(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).min(decode_f32(args[1]))))
}

fn f32_max(_mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    Ok(encode_f32(decode_f32(args[0]).max(decode_f32(args[1]))))
}

// ----- Array intrinsics -----
// Receiver is a linear memory address. Layout: [u32 len][elem0..elemN].

fn array_index(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let addr = args[0] as u32;
    let index = args[1] as u32;
    Ok(mem.load_u64(addr + ELEM_BASE + index * ELEM_SIZE))
}

fn array_set_mut(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let addr = args[0] as u32;
    let index = args[1] as u32;
    let value = args[2];
    mem.store_u64(addr + ELEM_BASE + index * ELEM_SIZE, value);
    Ok(0)
}

fn array_len(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let addr = args[0] as u32;
    Ok(mem.load_u32(addr) as u64)
}

fn array_push(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let addr = args[0] as u32;
    let value = args[1];
    let len = mem.load_u32(addr);
    let new_len = len + 1;
    let new_addr = mem.alloc(ELEM_BASE + new_len * ELEM_SIZE);
    mem.copy(new_addr, addr, ELEM_BASE + len * ELEM_SIZE);
    mem.store_u64(new_addr + ELEM_BASE + len * ELEM_SIZE, value);
    mem.store_u32(new_addr, new_len);
    Ok(new_addr as u64)
}

// ----- String intrinsics -----
// Receiver is a linear memory address. Layout: [u32 len][bytes...].

fn string_len(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    let addr = args[0] as u32;
    Ok(mem.load_u32(addr) as u64)
}

fn string_to_uppercase(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    string_transform(mem, args[0], str::to_uppercase)
}

fn string_to_lowercase(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    string_transform(mem, args[0], str::to_lowercase)
}

fn string_trim(mem: &mut LinearMemory, args: &[u64]) -> Result<u64, VmError> {
    string_transform(mem, args[0], |s| s.trim().to_string())
}

/// Read a string from linear memory, transform it, write the result back.
fn string_transform<F>(mem: &mut LinearMemory, addr_val: u64, f: F) -> Result<u64, VmError>
where
    F: FnOnce(&str) -> String,
{
    let addr = addr_val as u32;
    let len = mem.load_u32(addr) as usize;
    let mut s = String::new();
    for i in 0..len {
        s.push(mem.load_u8(addr + ELEM_BASE + i as u32) as char);
    }
    let result = f(&s);
    let new_addr = mem.alloc(ELEM_BASE + result.len() as u32);
    mem.store_u32(new_addr, result.len() as u32);
    for (i, &b) in result.as_bytes().iter().enumerate() {
        mem.store_u8(new_addr + ELEM_BASE + i as u32, b);
    }
    Ok(new_addr as u64)
}
