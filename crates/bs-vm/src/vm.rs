//! The VM — executes [`Chunk`]s using a stack-based interpreter
//! with linear memory for struct/array/enum data.
#![allow(clippy::manual_checked_ops)]
//!
//! ## Execution model
//!
//! - **Stack**: `Vec<u64>` — all values are 64-bit raw words.
//!   Primitives stored directly, struct/array/etc. as memory addresses.
//! - **Linear memory**: [`LinearMemory`] holds all struct/array/enum data.
//! - **Call frames**: separate `Vec<CallFrame>` for function calls.
//! - **Locals**: stored in the stack, addressed via `fp + offset`.
//!
//! ## Type safety
//!
//! Numeric opcodes encode the type (e.g. `I32Add`, `F32Mul`), so the VM
//! does zero runtime type dispatch. Memory access opcodes (`MemLoad*Off`)
//! use compile-time offsets from `TypeLayout`.

use thiserror::Error;

use crate::host_access::HostAccess;
use crate::memory::LinearMemory;
use crate::op::{Chunk, ConstValue, Op};
use crate::value::{
    decode_addr, decode_bool, decode_f32, decode_f64, decode_i32, decode_i64, decode_u32,
    decode_u64, encode_bool, encode_unit,
};

/// VM execution errors.
#[derive(Debug, Error)]
pub enum VmError {
    #[error("stack underflow")]
    StackUnderflow,

    #[error("host error: {0}")]
    HostError(String),

    #[error("invalid jump target: {0}")]
    InvalidJump(usize),

    #[error("memory access out of bounds: addr={addr} size={size}")]
    MemoryOutOfBounds { addr: u32, size: u32 },

    #[error("division by zero")]
    DivByZero,

    #[error("not implemented: {0}")]
    NotImplemented(&'static str),

    #[error("type error: expected {expected}, got {actual}")]
    TypeError {
        expected: &'static str,
        actual: String,
    },
}

/// A call frame — saved state for function returns.
#[derive(Debug, Clone, Copy)]
struct CallFrame {
    return_ip: usize,
    return_chunk: usize,
    base: usize,
}

/// Control flow signal from op execution.
enum ControlFlow {
    Continue,
    Return,
}

/// The VM — holds chunks, a stack, call frames, linear memory, and a host.
///
/// Generic over the host `H`, which implements [`HostAccess`] to bridge host
/// opcodes (reflect field access, query iteration) to real storage. The VM
/// itself is platform-agnostic.
pub struct Vm<H: HostAccess> {
    chunks: Vec<Chunk>,
    stack: Vec<u64>,
    call_frames: Vec<CallFrame>,
    memory: LinearMemory,
    host: H,
    vtables: Vec<Vec<u32>>,
    /// Import function table: import_idx → intrinsic implementation.
    /// Populated at VM init with all intrinsic method implementations.
    import_fns: Vec<crate::op::ImportFn>,
    ip: usize,
    current_chunk: usize,
}

impl<H: HostAccess> Vm<H> {
    /// Create a new VM with the given chunks and host.
    pub fn new(chunks: Vec<Chunk>, host: H) -> Self {
        Self {
            chunks,
            stack: Vec::with_capacity(256),
            call_frames: Vec::with_capacity(32),
            memory: LinearMemory::with_capacity(64 * 1024),
            host,
            vtables: Vec::new(),
            import_fns: Vec::new(),
            ip: 0,
            current_chunk: 0,
        }
    }

    /// Set the import function table.
    pub fn set_imports(&mut self, imports: Vec<crate::op::ImportFn>) {
        self.import_fns = imports;
    }

    /// Register a vtable. Returns its index.
    pub fn register_vtable(&mut self, methods: Vec<u32>) -> u16 {
        let idx = self.vtables.len() as u16;
        self.vtables.push(methods);
        idx
    }

    /// Number of registered vtables.
    pub fn vtables_len(&self) -> usize {
        self.vtables.len()
    }

    /// Set a vtable at a specific index (used for pre-allocated vtable indices).
    pub fn set_vtable(&mut self, idx: usize, methods: Vec<u32>) {
        if idx >= self.vtables.len() {
            self.vtables.resize(idx + 1, Vec::new());
        }
        self.vtables[idx] = methods;
    }

    /// Borrow the linear memory.
    pub fn memory(&self) -> &LinearMemory {
        &self.memory
    }

    /// Borrow the linear memory mutably.
    pub fn memory_mut(&mut self) -> &mut LinearMemory {
        &mut self.memory
    }

    /// Borrow the host.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// Borrow the host mutably.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Consume the VM and return its host, e.g. to read back mutated arena
    /// state after `run`.
    pub fn into_host(self) -> H {
        self.host
    }

    /// Push a raw value onto the stack before running.
    pub fn push(&mut self, value: u64) {
        self.stack.push(value);
    }

    /// Run the entry chunk (chunk 0), return the top of stack.
    pub fn run(&mut self) -> Result<u64, VmError> {
        let local_count = self.chunks[0].local_count as usize;
        while self.stack.len() < local_count {
            self.stack.push(encode_unit());
        }

        self.current_chunk = 0;
        self.ip = 0;

        loop {
            let op = self.chunks[self.current_chunk].ops.get(self.ip).cloned();
            let Some(op) = op else {
                break;
            };
            self.ip += 1;

            match self.execute_op(op) {
                Ok(ControlFlow::Continue) => {}
                Ok(ControlFlow::Return) => break,
                Err(e) => return Err(e),
            }
        }

        self.stack.pop().ok_or(VmError::StackUnderflow)
    }

    fn execute_op(&mut self, op: Op) -> Result<ControlFlow, VmError> {
        match op {
            // ===== Stack & constants =====
            Op::Const(idx) => {
                let c = self.chunks[self.current_chunk].get_const(idx);
                let raw = const_to_raw(c);
                self.stack.push(raw);
            }
            Op::Unit => {
                self.stack.push(encode_unit());
            }
            Op::Drop => {
                self.stack.pop().ok_or(VmError::StackUnderflow)?;
            }
            Op::Dup => {
                let &v = self.stack.last().ok_or(VmError::StackUnderflow)?;
                self.stack.push(v);
            }

            // ===== Locals =====
            Op::LocalGet(offset) => {
                let fp = self.frame_base();
                let v = self
                    .stack
                    .get(fp + offset as usize)
                    .copied()
                    .ok_or(VmError::StackUnderflow)?;
                self.stack.push(v);
            }
            Op::LocalSet(offset) => {
                let fp = self.frame_base();
                let v = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let slot = self
                    .stack
                    .get_mut(fp + offset as usize)
                    .ok_or(VmError::StackUnderflow)?;
                *slot = v;
            }

            // ===== Typed integer arithmetic =====
            Op::I32Add => self.bin_arith_i32(|a, b| a.wrapping_add(b))?,
            Op::I32Sub => self.bin_arith_i32(|a, b| a.wrapping_sub(b))?,
            Op::I32Mul => self.bin_arith_i32(|a, b| a.wrapping_mul(b))?,
            Op::I32DivS => self.bin_arith_i32(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::I32RemS => self.bin_arith_i32(|a, b| if b == 0 { 0 } else { a % b })?,
            Op::I32Neg => self.un_arith_i32(|a| a.wrapping_neg())?,

            Op::I64Add => self.bin_arith_i64(|a, b| a.wrapping_add(b))?,
            Op::I64Sub => self.bin_arith_i64(|a, b| a.wrapping_sub(b))?,
            Op::I64Mul => self.bin_arith_i64(|a, b| a.wrapping_mul(b))?,
            Op::I64DivS => self.bin_arith_i64(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::I64RemS => self.bin_arith_i64(|a, b| if b == 0 { 0 } else { a % b })?,
            Op::I64Neg => self.un_arith_i64(|a| a.wrapping_neg())?,

            Op::U8Add => self.bin_arith_u8(|a, b| a.wrapping_add(b))?,
            Op::U8Sub => self.bin_arith_u8(|a, b| a.wrapping_sub(b))?,
            Op::U8Mul => self.bin_arith_u8(|a, b| a.wrapping_mul(b))?,
            Op::U8DivU => self.bin_arith_u8(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::U8RemU => self.bin_arith_u8(|a, b| if b == 0 { 0 } else { a % b })?,

            Op::U16Add => self.bin_arith_u16(|a, b| a.wrapping_add(b))?,
            Op::U16Sub => self.bin_arith_u16(|a, b| a.wrapping_sub(b))?,
            Op::U16Mul => self.bin_arith_u16(|a, b| a.wrapping_mul(b))?,
            Op::U16DivU => self.bin_arith_u16(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::U16RemU => self.bin_arith_u16(|a, b| if b == 0 { 0 } else { a % b })?,

            Op::U32Add => self.bin_arith_u32(|a, b| a.wrapping_add(b))?,
            Op::U32Sub => self.bin_arith_u32(|a, b| a.wrapping_sub(b))?,
            Op::U32Mul => self.bin_arith_u32(|a, b| a.wrapping_mul(b))?,
            Op::U32DivU => self.bin_arith_u32(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::U32RemU => self.bin_arith_u32(|a, b| if b == 0 { 0 } else { a % b })?,

            Op::U64Add => self.bin_arith_u64(|a, b| a.wrapping_add(b))?,
            Op::U64Sub => self.bin_arith_u64(|a, b| a.wrapping_sub(b))?,
            Op::U64Mul => self.bin_arith_u64(|a, b| a.wrapping_mul(b))?,
            Op::U64DivU => self.bin_arith_u64(|a, b| if b == 0 { 0 } else { a / b })?,
            Op::U64RemU => self.bin_arith_u64(|a, b| if b == 0 { 0 } else { a % b })?,

            // ===== Typed float arithmetic =====
            Op::F32Add => self.bin_arith_f32(|a, b| a + b)?,
            Op::F32Sub => self.bin_arith_f32(|a, b| a - b)?,
            Op::F32Mul => self.bin_arith_f32(|a, b| a * b)?,
            Op::F32Div => self.bin_arith_f32(|a, b| if b == 0.0 { f32::NAN } else { a / b })?,
            Op::F32Neg => self.un_arith_f32(|a| -a)?,

            Op::F64Add => self.bin_arith_f64(|a, b| a + b)?,
            Op::F64Sub => self.bin_arith_f64(|a, b| a - b)?,
            Op::F64Mul => self.bin_arith_f64(|a, b| a * b)?,
            Op::F64Div => self.bin_arith_f64(|a, b| if b == 0.0 { f64::NAN } else { a / b })?,
            Op::F64Neg => self.un_arith_f64(|a| -a)?,

            // ===== Typed integer comparison =====
            Op::I32Eq => self.bin_cmp_i32(|a, b| a == b)?,
            Op::I32Ne => self.bin_cmp_i32(|a, b| a != b)?,
            Op::I32LtS => self.bin_cmp_i32(|a, b| a < b)?,
            Op::I32LeS => self.bin_cmp_i32(|a, b| a <= b)?,
            Op::I32GtS => self.bin_cmp_i32(|a, b| a > b)?,
            Op::I32GeS => self.bin_cmp_i32(|a, b| a >= b)?,

            Op::I64Eq => self.bin_cmp_i64(|a, b| a == b)?,
            Op::I64Ne => self.bin_cmp_i64(|a, b| a != b)?,
            Op::I64LtS => self.bin_cmp_i64(|a, b| a < b)?,
            Op::I64LeS => self.bin_cmp_i64(|a, b| a <= b)?,
            Op::I64GtS => self.bin_cmp_i64(|a, b| a > b)?,
            Op::I64GeS => self.bin_cmp_i64(|a, b| a >= b)?,

            Op::U8Eq => self.bin_cmp_u8(|a, b| a == b)?,
            Op::U8Ne => self.bin_cmp_u8(|a, b| a != b)?,
            Op::U8LtU => self.bin_cmp_u8(|a, b| a < b)?,
            Op::U8LeU => self.bin_cmp_u8(|a, b| a <= b)?,
            Op::U8GtU => self.bin_cmp_u8(|a, b| a > b)?,
            Op::U8GeU => self.bin_cmp_u8(|a, b| a >= b)?,

            Op::U16Eq => self.bin_cmp_u16(|a, b| a == b)?,
            Op::U16Ne => self.bin_cmp_u16(|a, b| a != b)?,
            Op::U16LtU => self.bin_cmp_u16(|a, b| a < b)?,
            Op::U16LeU => self.bin_cmp_u16(|a, b| a <= b)?,
            Op::U16GtU => self.bin_cmp_u16(|a, b| a > b)?,
            Op::U16GeU => self.bin_cmp_u16(|a, b| a >= b)?,

            Op::U32Eq => self.bin_cmp_u32(|a, b| a == b)?,
            Op::U32Ne => self.bin_cmp_u32(|a, b| a != b)?,
            Op::U32LtU => self.bin_cmp_u32(|a, b| a < b)?,
            Op::U32LeU => self.bin_cmp_u32(|a, b| a <= b)?,
            Op::U32GtU => self.bin_cmp_u32(|a, b| a > b)?,
            Op::U32GeU => self.bin_cmp_u32(|a, b| a >= b)?,

            Op::U64Eq => self.bin_cmp_u64(|a, b| a == b)?,
            Op::U64Ne => self.bin_cmp_u64(|a, b| a != b)?,
            Op::U64LtU => self.bin_cmp_u64(|a, b| a < b)?,
            Op::U64LeU => self.bin_cmp_u64(|a, b| a <= b)?,
            Op::U64GtU => self.bin_cmp_u64(|a, b| a > b)?,
            Op::U64GeU => self.bin_cmp_u64(|a, b| a >= b)?,

            // ===== Float comparison =====
            Op::F32Eq => self.bin_cmp_f32(|a, b| a == b)?,
            Op::F32Ne => self.bin_cmp_f32(|a, b| a != b)?,
            Op::F32Lt => self.bin_cmp_f32(|a, b| a < b)?,
            Op::F32Le => self.bin_cmp_f32(|a, b| a <= b)?,
            Op::F32Gt => self.bin_cmp_f32(|a, b| a > b)?,
            Op::F32Ge => self.bin_cmp_f32(|a, b| a >= b)?,

            Op::F64Eq => self.bin_cmp_f64(|a, b| a == b)?,
            Op::F64Ne => self.bin_cmp_f64(|a, b| a != b)?,
            Op::F64Lt => self.bin_cmp_f64(|a, b| a < b)?,
            Op::F64Le => self.bin_cmp_f64(|a, b| a <= b)?,
            Op::F64Gt => self.bin_cmp_f64(|a, b| a > b)?,
            Op::F64Ge => self.bin_cmp_f64(|a, b| a >= b)?,

            // ===== Boolean =====
            Op::Not => {
                let v = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.stack.push(encode_bool(!decode_bool(v)));
            }

            // ===== Control flow =====
            Op::Jump(target) => {
                self.ip = target;
            }
            Op::JumpIf(target) => {
                let v = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                if decode_bool(v) {
                    self.ip = target;
                }
            }
            Op::JumpIfNot(target) => {
                let v = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                if !decode_bool(v) {
                    self.ip = target;
                }
            }
            Op::BranchIf(target) => {
                let &v = self.stack.last().ok_or(VmError::StackUnderflow)?;
                if decode_bool(v) {
                    self.ip = target;
                }
            }
            Op::BranchIfNot(target) => {
                let &v = self.stack.last().ok_or(VmError::StackUnderflow)?;
                if !decode_bool(v) {
                    self.ip = target;
                }
            }

            // ===== Functions =====
            Op::Call { fn_idx, argc } => {
                let frame = CallFrame {
                    return_ip: self.ip,
                    return_chunk: self.current_chunk,
                    base: self.stack.len() - argc as usize,
                };
                self.call_frames.push(frame);
                self.current_chunk = fn_idx as usize;
                self.ip = 0;
                let callee_locals = self.chunks[fn_idx as usize].local_count as usize;
                while self.stack.len() < frame.base + callee_locals {
                    self.stack.push(encode_unit());
                }
            }
            Op::Return => {
                let ret = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                if self.call_frames.is_empty() {
                    self.stack.push(ret);
                    return Ok(ControlFlow::Return);
                }
                self.pop_frame();
                self.stack.push(ret);
            }
            Op::ReturnUnit => {
                if self.call_frames.is_empty() {
                    self.stack.push(encode_unit());
                    return Ok(ControlFlow::Return);
                }
                self.pop_frame();
                self.stack.push(encode_unit());
            }

            // ===== Memory: struct operations =====
            Op::StructNew { layout_idx } => {
                let layout = match self.chunks[self.current_chunk].get_const(layout_idx) {
                    ConstValue::StructLayout { total_size, .. } => *total_size as u32,
                    _ => {
                        return Err(VmError::TypeError {
                            expected: "struct layout",
                            actual: "non-layout constant".to_string(),
                        });
                    }
                };
                let addr = self.memory.alloc(layout);
                self.stack.push(addr as u64);
            }
            Op::MemLoadU8Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_u8(addr + offset as u32) as u64);
            }
            Op::MemLoadU16Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_u16(addr + offset as u32) as u64);
            }
            Op::MemLoadU32Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_u32(addr + offset as u32) as u64);
            }
            Op::MemLoadU64Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack.push(self.memory.load_u64(addr + offset as u32));
            }
            Op::MemLoadF32Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_f32(addr + offset as u32).to_bits() as u64);
            }
            Op::MemLoadF64Off(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_f64(addr + offset as u32).to_bits());
            }
            Op::MemLoadHandleOff(offset) => {
                let addr = self.pop_addr()?;
                self.stack
                    .push(self.memory.load_u32(addr + offset as u32) as u64);
            }
            Op::MemStoreU8Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory.store_u8(addr + offset as u32, value as u8);
            }
            Op::MemStoreU16Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory.store_u16(addr + offset as u32, value as u16);
            }
            Op::MemStoreU32Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory.store_u32(addr + offset as u32, value as u32);
            }
            Op::MemStoreU64Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory.store_u64(addr + offset as u32, value);
            }
            Op::MemStoreF32Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory
                    .store_f32(addr + offset as u32, f32::from_bits(value as u32));
            }
            Op::MemStoreF64Off(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory
                    .store_f64(addr + offset as u32, f64::from_bits(value));
            }
            Op::MemStoreHandleOff(offset) => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let addr = self.pop_addr()?;
                self.memory.store_u32(addr + offset as u32, value as u32);
            }

            // ===== Memory: array operations =====
            Op::ArrayNew { elem_size, len } => {
                let total = 4 + len as u32 * elem_size as u32;
                let addr = self.memory.alloc(total);
                self.memory.store_u32(addr, len as u32);
                // Pop elements in reverse order and store them.
                for i in (0..len as usize).rev() {
                    let val = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                    let offset = 4 + i * elem_size as usize;
                    match elem_size {
                        1 => self.memory.store_u8(addr + offset as u32, val as u8),
                        2 => self.memory.store_u16(addr + offset as u32, val as u16),
                        4 => self.memory.store_u32(addr + offset as u32, val as u32),
                        8 => self.memory.store_u64(addr + offset as u32, val),
                        _ => {
                            return Err(VmError::TypeError {
                                expected: "valid elem_size",
                                actual: format!("elem_size={elem_size}"),
                            });
                        }
                    }
                }
                self.stack.push(addr as u64);
            }
            Op::ArrayGet { elem_size } => {
                let index = self.stack.pop().ok_or(VmError::StackUnderflow)? as u32;
                let addr = self.pop_addr()?;
                let data_offset = 4 + index * elem_size as u32;
                let val = match elem_size {
                    1 => self.memory.load_u8(addr + data_offset) as u64,
                    2 => self.memory.load_u16(addr + data_offset) as u64,
                    4 => self.memory.load_u32(addr + data_offset) as u64,
                    8 => self.memory.load_u64(addr + data_offset),
                    _ => {
                        return Err(VmError::TypeError {
                            expected: "valid elem_size",
                            actual: format!("elem_size={elem_size}"),
                        });
                    }
                };
                self.stack.push(val);
            }
            Op::ArraySet { elem_size } => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let index = self.stack.pop().ok_or(VmError::StackUnderflow)? as u32;
                let addr = self.pop_addr()?;
                let data_offset = 4 + index * elem_size as u32;
                match elem_size {
                    1 => self.memory.store_u8(addr + data_offset, value as u8),
                    2 => self.memory.store_u16(addr + data_offset, value as u16),
                    4 => self.memory.store_u32(addr + data_offset, value as u32),
                    8 => self.memory.store_u64(addr + data_offset, value),
                    _ => {
                        return Err(VmError::TypeError {
                            expected: "valid elem_size",
                            actual: format!("elem_size={elem_size}"),
                        });
                    }
                }
            }
            Op::ArrayLen => {
                let addr = self.pop_addr()?;
                let len = self.memory.load_u32(addr); // len at offset 0
                self.stack.push(len as u64);
            }

            // ===== Memory: tuple operations =====
            Op::TupleNew { size } => {
                let addr = self.memory.alloc(size as u32);
                self.stack.push(addr as u64);
            }

            // ===== Enum operations =====
            Op::EnumNew {
                variant,
                payload_size,
            } => {
                let addr = self.memory.alloc(4 + payload_size as u32);
                self.memory.store_u32(addr, variant);
                self.stack.push(addr as u64);
            }
            Op::EnumGetVariant => {
                let addr = self.pop_addr()?;
                let variant = self.memory.load_u32(addr); // variant at offset 0
                self.stack.push(variant as u64);
            }
            Op::EnumMatch { variant, target } => {
                let addr = self.pop_addr()?;
                let actual = self.memory.load_u32(addr);
                if actual == variant {
                    // Push payload address (offset 4).
                    self.stack.push((addr + 4) as u64);
                } else {
                    self.ip = target;
                }
            }

            // ===== String operations =====
            Op::StringNew { const_idx } => {
                let s = match self.chunks[self.current_chunk].get_const(const_idx) {
                    ConstValue::String(s) => s.clone(),
                    _ => {
                        return Err(VmError::TypeError {
                            expected: "string constant",
                            actual: "non-string".to_string(),
                        });
                    }
                };
                // Layout: [u32 len][bytes...]
                let addr = self.memory.alloc(4 + s.len() as u32);
                self.memory.store_u32(addr, s.len() as u32);
                for (i, &b) in s.as_bytes().iter().enumerate() {
                    self.memory.store_u8(addr + 4 + i as u32, b);
                }
                self.stack.push(addr as u64);
            }
            Op::StringConcat { count } => {
                let mut parts = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    parts.push(self.stack.pop().ok_or(VmError::StackUnderflow)?);
                }
                parts.reverse();
                let mut result = String::new();
                for part_addr in parts {
                    let len = self.memory.load_u32(part_addr as u32);
                    for i in 0..len {
                        result.push(self.memory.load_u8(part_addr as u32 + 4 + i) as char);
                    }
                }
                let addr = self.memory.alloc(4 + result.len() as u32);
                self.memory.store_u32(addr, result.len() as u32);
                for (i, &b) in result.as_bytes().iter().enumerate() {
                    self.memory.store_u8(addr + 4 + i as u32, b);
                }
                self.stack.push(addr as u64);
            }
            Op::StringLen => {
                let addr = self.pop_addr()?;
                let len = self.memory.load_u32(addr);
                self.stack.push(len as u64);
            }

            // ===== Interface dispatch =====
            Op::MakeFatPtr { vtable_idx } => {
                let data_addr = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let fat_ptr = crate::value::encode_fat_ptr(data_addr as u32, vtable_idx);
                self.stack.push(fat_ptr);
            }
            Op::CallIndirect { method_idx, argc } => {
                // Pop args (argc = number of args, NOT including fat_ptr).
                let mut args = Vec::with_capacity(argc as usize);
                for _ in 0..argc {
                    args.push(self.stack.pop().ok_or(VmError::StackUnderflow)?);
                }
                args.reverse();
                // Pop fat pointer.
                let fat_ptr = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let data_addr = crate::value::fat_ptr_addr(fat_ptr);
                let vtable_idx = crate::value::fat_ptr_vtable(fat_ptr);

                // Look up vtable[method_idx] → fn_idx.
                let vtable = self.vtables.get(vtable_idx as usize).ok_or_else(|| {
                    VmError::HostError(format!("invalid vtable index {vtable_idx}"))
                })?;
                let fn_idx = *vtable.get(method_idx as usize).ok_or_else(|| {
                    VmError::HostError(format!("invalid method slot {method_idx}"))
                })?;

                // Push data_addr as first arg (self), then other args.
                let total_argc = (args.len() + 1) as u8; // +1 for self
                // Push Unit placeholder for Local(0) (return value).
                self.stack.push(0); // Unit
                // Push self (data_addr).
                self.stack.push(data_addr as u64);
                // Push other args.
                for arg in args {
                    self.stack.push(arg);
                }

                // Call the function.
                let frame = CallFrame {
                    return_ip: self.ip,
                    return_chunk: self.current_chunk,
                    base: self.stack.len() - total_argc as usize - 1, // -1 for Unit
                };
                self.call_frames.push(frame);
                self.current_chunk = fn_idx as usize;
                self.ip = 0;
                let callee_locals = self.chunks[fn_idx as usize].local_count as usize;
                while self.stack.len() < frame.base + callee_locals {
                    self.stack.push(0);
                }
            }

            // ===== Host =====
            Op::HostGetField { name_idx } => {
                let name = self.const_str(name_idx)?.to_string();
                let host_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let result = self
                    .host
                    .get_field_raw(host_handle as u32, &name)
                    .map_err(VmError::HostError)?;
                self.stack.push(result);
            }
            Op::HostSetField { name_idx } => {
                let name = self.const_str(name_idx)?.to_string();
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let host_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .set_field_raw(host_handle as u32, &name, value)
                    .map_err(VmError::HostError)?;
            }
            Op::HostFieldIdx { field } => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let child = self
                    .host
                    .project(ref_handle as u32, field)
                    .map_err(VmError::HostError)?;
                self.stack.push(child as u64);
            }
            Op::HostReadLeaf { ty } => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let result = self
                    .host
                    .read_leaf_raw(ref_handle as u32, ty)
                    .map_err(VmError::HostError)?;
                self.stack.push(result);
            }
            Op::HostWriteLeaf { ty } => {
                let value = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let host_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .write_leaf_raw(host_handle as u32, ty, value)
                    .map_err(VmError::HostError)?;
            }
            Op::HostWriteStruct { layout } => {
                let addr = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                // Borrow `&self.memory` alongside `&mut self.host` — distinct
                // fields, so the borrow checker allows it (as with `CallImport`).
                self.host
                    .write_struct_from_memory(&self.memory, ref_handle as u32, addr as u32, &layout)
                    .map_err(VmError::HostError)?;
            }
            Op::HostReadStruct { layout } => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                // Borrow `&mut self.memory` alongside `&self.host` — distinct
                // fields, so the borrow checker allows it.
                let addr = self
                    .host
                    .read_struct_into_memory(&mut self.memory, ref_handle as u32, &layout)
                    .map_err(VmError::HostError)?;
                self.stack.push(addr as u64);
            }
            Op::HostReadOpaque => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let slot = self
                    .host
                    .read_opaque(ref_handle as u32)
                    .map_err(VmError::HostError)?;
                self.stack.push(slot as u64);
            }
            Op::HostWriteOpaque => {
                let value_slot = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .write_opaque(ref_handle as u32, value_slot as u32)
                    .map_err(VmError::HostError)?;
            }
            Op::HostVariant => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let variant = self
                    .host
                    .variant_raw(ref_handle as u32)
                    .map_err(VmError::HostError)?;
                self.stack.push(variant as u64);
            }
            Op::HostSetVariant { variant } => {
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .set_unit_variant(ref_handle as u32, variant)
                    .map_err(VmError::HostError)?;
            }
            Op::HostSetVariantDyn => {
                let variant = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .set_unit_variant(ref_handle as u32, variant as u32)
                    .map_err(VmError::HostError)?;
            }
            Op::HostSetVariantPayload { variant, payload } => {
                // Payload words were pushed in field order; pop them in reverse.
                let mut words = vec![0u64; payload.len()];
                for word in words.iter_mut().rev() {
                    *word = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                }
                let ref_handle = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                self.host
                    .set_variant_payload(&self.memory, ref_handle as u32, variant, &payload, &words)
                    .map_err(VmError::HostError)?;
            }
            Op::QueryIter { query_idx } => {
                let cursor = self.host.query_iter(query_idx);
                self.stack.push(cursor as u64);
            }
            Op::QueryNext => {
                let cursor = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let has_row = self
                    .host
                    .query_next(cursor as u32)
                    .map_err(VmError::HostError)?;
                self.stack.push(encode_bool(has_row));
            }
            Op::QueryRowField { field } => {
                let cursor = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                let ref_handle = self
                    .host
                    .query_row_field(cursor as u32, field)
                    .map_err(VmError::HostError)?;
                self.stack.push(ref_handle as u64);
            }
            Op::QueryGet { query_idx } => {
                let entity = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                // Borrow `&mut self.memory` alongside `&mut self.host` — distinct
                // fields, so the borrow checker allows it.
                let addr = self
                    .host
                    .query_get(&mut self.memory, query_idx, entity)
                    .map_err(VmError::HostError)?;
                self.stack.push(addr as u64);
            }
            Op::HostEffect { kind, key, layout } => {
                // Pop `arity` args (pushed in order → pop in reverse), invoke the
                // host, push the result (handle or unit).
                let mut args = vec![0u64; kind.arity()];
                for slot in args.iter_mut().rev() {
                    *slot = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                }
                let result = self
                    .host
                    .host_effect(&self.memory, kind, key, &args, &layout)
                    .map_err(VmError::HostError)?;
                self.stack.push(result);
            }
            Op::HostMethod { method, key, args } => {
                let mut words = vec![0u64; args.len()];
                for slot in words.iter_mut().rev() {
                    *slot = self.stack.pop().ok_or(VmError::StackUnderflow)?;
                }
                let result = self
                    .host
                    .host_method(&self.memory, method, key, &words, &args)
                    .map_err(VmError::HostError)?;
                self.stack.push(result);
            }
            Op::CallImport { import_idx, argc } => {
                let mut args = Vec::with_capacity(argc as usize);
                for _ in 0..argc {
                    args.push(self.stack.pop().ok_or(VmError::StackUnderflow)?);
                }
                args.reverse();
                let import_fn = self
                    .import_fns
                    .get(import_idx as usize)
                    .copied()
                    .ok_or_else(|| {
                        VmError::HostError(format!("invalid import index {import_idx}"))
                    })?;
                let result = import_fn(&mut self.memory, &args)?;
                self.stack.push(result);
            }
            Op::HostCall { name_idx, argc } => {
                let name = self.const_str(name_idx)?.to_string();
                let mut args = Vec::with_capacity(argc as usize);
                for _ in 0..argc {
                    args.push(self.stack.pop().ok_or(VmError::StackUnderflow)?);
                }
                args.reverse();
                let result = self
                    .dispatch_host_fn(&name, &args)
                    .map_err(VmError::HostError)?;
                self.stack.push(result);
            }
        }

        Ok(ControlFlow::Continue)
    }

    /// Dispatch a global host function call.
    fn dispatch_host_fn(&mut self, name: &str, args: &[u64]) -> Result<u64, String> {
        match name {
            "print" | "println" => {
                if let Some(&v) = args.first() {
                    println!("{}", v as i32);
                }
                Ok(0)
            }
            _ => Err(format!("unknown host function `{name}`")),
        }
    }

    fn pop_addr(&mut self) -> Result<u32, VmError> {
        let v = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        Ok(decode_addr(v))
    }

    fn frame_base(&self) -> usize {
        self.call_frames.last().map(|f| f.base).unwrap_or(0)
    }

    fn pop_frame(&mut self) {
        let frame = self.call_frames.pop().expect("frame exists");
        self.stack.truncate(frame.base);
        self.ip = frame.return_ip;
        self.current_chunk = frame.return_chunk;
    }

    fn const_str(&self, idx: usize) -> Result<&str, VmError> {
        match self.chunks[self.current_chunk].get_const(idx) {
            ConstValue::String(s) | ConstValue::FieldName(s) | ConstValue::HostFnName(s) => {
                Ok(s.as_str())
            }
            _ => Err(VmError::TypeError {
                expected: "string constant",
                actual: "non-string".to_string(),
            }),
        }
    }

    // ===== Typed arithmetic helpers =====
    // Each pops two values, applies the closure, pushes result.

    fn bin_arith_i32(&mut self, f: impl FnOnce(i32, i32) -> i32) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push((f(decode_i32(a), decode_i32(b)) as i64) as u64);
        Ok(())
    }
    fn bin_arith_i64(&mut self, f: impl FnOnce(i64, i64) -> i64) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_i64(a), decode_i64(b)) as u64);
        Ok(())
    }
    fn bin_arith_u8(&mut self, f: impl FnOnce(u8, u8) -> u8) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(a as u8, b as u8) as u64);
        Ok(())
    }
    fn bin_arith_u16(&mut self, f: impl FnOnce(u16, u16) -> u16) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(a as u16, b as u16) as u64);
        Ok(())
    }
    fn bin_arith_u32(&mut self, f: impl FnOnce(u32, u32) -> u32) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_u32(a), decode_u32(b)) as u64);
        Ok(())
    }
    fn bin_arith_u64(&mut self, f: impl FnOnce(u64, u64) -> u64) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_u64(a), decode_u64(b)));
        Ok(())
    }
    fn bin_arith_f32(&mut self, f: impl FnOnce(f32, f32) -> f32) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(f(decode_f32(a), decode_f32(b)).to_bits() as u64);
        Ok(())
    }
    fn bin_arith_f64(&mut self, f: impl FnOnce(f64, f64) -> f64) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_f64(a), decode_f64(b)).to_bits());
        Ok(())
    }

    fn un_arith_i32(&mut self, f: impl FnOnce(i32) -> i32) -> Result<(), VmError> {
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push((f(decode_i32(a)) as i64) as u64);
        Ok(())
    }
    fn un_arith_i64(&mut self, f: impl FnOnce(i64) -> i64) -> Result<(), VmError> {
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_i64(a)) as u64);
        Ok(())
    }
    fn un_arith_f32(&mut self, f: impl FnOnce(f32) -> f32) -> Result<(), VmError> {
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_f32(a)).to_bits() as u64);
        Ok(())
    }
    fn un_arith_f64(&mut self, f: impl FnOnce(f64) -> f64) -> Result<(), VmError> {
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(f(decode_f64(a)).to_bits());
        Ok(())
    }

    // ===== Typed comparison helpers =====

    fn bin_cmp_i32(&mut self, f: impl FnOnce(i32, i32) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_i32(a), decode_i32(b))));
        Ok(())
    }
    fn bin_cmp_i64(&mut self, f: impl FnOnce(i64, i64) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_i64(a), decode_i64(b))));
        Ok(())
    }
    fn bin_cmp_u8(&mut self, f: impl FnOnce(u8, u8) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(encode_bool(f(a as u8, b as u8)));
        Ok(())
    }
    fn bin_cmp_u16(&mut self, f: impl FnOnce(u16, u16) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack.push(encode_bool(f(a as u16, b as u16)));
        Ok(())
    }
    fn bin_cmp_u32(&mut self, f: impl FnOnce(u32, u32) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_u32(a), decode_u32(b))));
        Ok(())
    }
    fn bin_cmp_u64(&mut self, f: impl FnOnce(u64, u64) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_u64(a), decode_u64(b))));
        Ok(())
    }
    fn bin_cmp_f32(&mut self, f: impl FnOnce(f32, f32) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_f32(a), decode_f32(b))));
        Ok(())
    }
    fn bin_cmp_f64(&mut self, f: impl FnOnce(f64, f64) -> bool) -> Result<(), VmError> {
        let b = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        let a = self.stack.pop().ok_or(VmError::StackUnderflow)?;
        self.stack
            .push(encode_bool(f(decode_f64(a), decode_f64(b))));
        Ok(())
    }
}

/// Convert a constant to a raw `u64` value.
fn const_to_raw(c: &ConstValue) -> u64 {
    match c {
        ConstValue::F32(v) => v.to_bits() as u64,
        ConstValue::F64(v) => v.to_bits(),
        ConstValue::I32(v) => *v as i64 as u64,
        ConstValue::I64(v) => *v as u64,
        ConstValue::U32(v) => *v as u64,
        ConstValue::U64(v) => *v,
        ConstValue::Bool(v) => *v as u64,
        ConstValue::String(_) | ConstValue::FieldName(_) | ConstValue::HostFnName(_) => 0,
        ConstValue::StructLayout { .. } => 0,
    }
}
