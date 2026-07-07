//! Raw value helpers — the stack is `Vec<u64>`, these functions
//! provide type-safe encoding/decoding of primitives in `u64`.
//!
//! Non-primitive values (struct/array/enum/string) are stored as
//! a `u32` address into [`LinearMemory`](crate::memory::LinearMemory),
//! which fits in the low 32 bits of a `u64`.

/// A raw value on the VM stack — just 64 bits.
pub type RawValue = u64;

// ===== Encoding: primitive → u64 =====

pub fn encode_i8(v: i8) -> RawValue {
    v as i64 as u64
}
pub fn encode_i16(v: i16) -> RawValue {
    v as i64 as u64
}
pub fn encode_i32(v: i32) -> RawValue {
    v as i64 as u64
}
pub fn encode_i64(v: i64) -> RawValue {
    v as u64
}
pub fn encode_u8(v: u8) -> RawValue {
    v as u64
}
pub fn encode_u16(v: u16) -> RawValue {
    v as u64
}
pub fn encode_u32(v: u32) -> RawValue {
    v as u64
}
pub fn encode_u64(v: u64) -> RawValue {
    v
}
pub fn encode_f32(v: f32) -> RawValue {
    v.to_bits() as u64
}
pub fn encode_f64(v: f64) -> RawValue {
    v.to_bits()
}
pub fn encode_bool(v: bool) -> RawValue {
    v as u64
}
pub fn encode_unit() -> RawValue {
    0
}
pub fn encode_addr(addr: u32) -> RawValue {
    addr as u64
}

// ===== Fat pointer (interface dispatch) =====
//
// A fat pointer encodes (data_addr: u32, vtable_idx: u16) in a single u64:
//   bits 0-31  = data_addr (linear memory address of the object)
//   bits 32-47 = vtable_idx (index into the VM's vtable table)
//   bits 48-63 = 0 (reserved)

/// Encode a fat pointer from (data_addr, vtable_idx).
pub fn encode_fat_ptr(data_addr: u32, vtable_idx: u16) -> RawValue {
    (data_addr as u64) | ((vtable_idx as u64) << 32)
}

/// Decode a fat pointer's data address.
pub fn fat_ptr_addr(v: RawValue) -> u32 {
    v as u32
}

/// Decode a fat pointer's vtable index.
pub fn fat_ptr_vtable(v: RawValue) -> u16 {
    ((v >> 32) & 0xFFFF) as u16
}

// ===== Decoding: u64 → primitive =====

pub fn decode_i8(v: RawValue) -> i8 {
    v as i8
}
pub fn decode_i16(v: RawValue) -> i16 {
    v as i16
}
pub fn decode_i32(v: RawValue) -> i32 {
    v as i32
}
pub fn decode_i64(v: RawValue) -> i64 {
    v as i64
}
pub fn decode_u8(v: RawValue) -> u8 {
    v as u8
}
pub fn decode_u16(v: RawValue) -> u16 {
    v as u16
}
pub fn decode_u32(v: RawValue) -> u32 {
    v as u32
}
pub fn decode_u64(v: RawValue) -> u64 {
    v
}
pub fn decode_f32(v: RawValue) -> f32 {
    f32::from_bits(v as u32)
}
pub fn decode_f64(v: RawValue) -> f64 {
    f64::from_bits(v)
}
pub fn decode_bool(v: RawValue) -> bool {
    v != 0
}
pub fn decode_addr(v: RawValue) -> u32 {
    v as u32
}

/// Convert a raw value to its string representation for `StringConcat`.
pub fn raw_to_string(v: RawValue, type_hint: &crate::op::ValType) -> String {
    match type_hint {
        crate::op::ValType::I8 => decode_i8(v).to_string(),
        crate::op::ValType::I16 => decode_i16(v).to_string(),
        crate::op::ValType::I32 => decode_i32(v).to_string(),
        crate::op::ValType::I64 => decode_i64(v).to_string(),
        crate::op::ValType::U8 => decode_u8(v).to_string(),
        crate::op::ValType::U16 => decode_u16(v).to_string(),
        crate::op::ValType::U32 => decode_u32(v).to_string(),
        crate::op::ValType::U64 => decode_u64(v).to_string(),
        crate::op::ValType::F32 => decode_f32(v).to_string(),
        crate::op::ValType::F64 => decode_f64(v).to_string(),
        crate::op::ValType::Bool => decode_bool(v).to_string(),
    }
}
