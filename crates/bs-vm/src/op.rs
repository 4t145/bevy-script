//! Bytecode instructions — WASM-style typed opcodes + linear memory.
//!
//! ## Stack model
//!
//! The VM stack is `Vec<u64>` — all values are 64-bit raw words.
//! Primitive values (i32, f32, etc.) are stored directly as bits.
//! Struct/array/enum/string values are stored as a `u32` address into
//! [`LinearMemory`](crate::memory::LinearMemory).
//!
//! ## Type encoding
//!
//! Numeric opcodes encode the type directly in the opcode (e.g. `I32Add`,
//! `F32Mul`). The VM does zero runtime type dispatch — the opcode IS
//! the type.
//!
//! Struct field access uses `MemLoad*Off(offset)` / `MemStore*Off(offset)`
//! where `offset` is computed at compile time from `TypeLayout`.
//!
//! Interface dispatch uses `CallIndirect(vtable_idx, method_idx)` which
//! looks up a function index in a vtable stored in linear memory.

/// A single bytecode instruction.
///
/// Opcodes are designed to be encodable as a single `u8` in the future.
/// For now they're an enum for ergonomics.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    // ===== Stack & constants =====
    /// Push a constant from the chunk's constant pool.
    Const(usize),
    /// Push `()` — represented as `0u64`.
    Unit,
    /// Pop and discard.
    Drop,
    /// Duplicate the top of stack.
    Dup,

    // ===== Locals =====
    /// Push `locals[fp + offset]` onto the stack.
    LocalGet(u16),
    /// Pop the top of stack into `locals[fp + offset]`.
    LocalSet(u16),

    // ===== Typed integer arithmetic =====
    // Each opcode pops two values of the exact type, computes, pushes result.
    // No runtime type dispatch.
    I32Add,
    I32Sub,
    I32Mul,
    I32DivS,
    I32RemS,
    I32Neg,
    I64Add,
    I64Sub,
    I64Mul,
    I64DivS,
    I64RemS,
    I64Neg,
    U8Add,
    U8Sub,
    U8Mul,
    U8DivU,
    U8RemU,
    U16Add,
    U16Sub,
    U16Mul,
    U16DivU,
    U16RemU,
    U32Add,
    U32Sub,
    U32Mul,
    U32DivU,
    U32RemU,
    U64Add,
    U64Sub,
    U64Mul,
    U64DivU,
    U64RemU,

    // ===== Typed float arithmetic =====
    F32Add,
    F32Sub,
    F32Mul,
    F32Div,
    F32Neg,
    F64Add,
    F64Sub,
    F64Mul,
    F64Div,
    F64Neg,

    // ===== Typed integer comparison (push bool as u64: 0 or 1) =====
    I32Eq,
    I32Ne,
    I32LtS,
    I32LeS,
    I32GtS,
    I32GeS,
    I64Eq,
    I64Ne,
    I64LtS,
    I64LeS,
    I64GtS,
    I64GeS,
    U8Eq,
    U8Ne,
    U8LtU,
    U8LeU,
    U8GtU,
    U8GeU,
    U16Eq,
    U16Ne,
    U16LtU,
    U16LeU,
    U16GtU,
    U16GeU,
    U32Eq,
    U32Ne,
    U32LtU,
    U32LeU,
    U32GtU,
    U32GeU,
    U64Eq,
    U64Ne,
    U64LtU,
    U64LeU,
    U64GtU,
    U64GeU,

    // ===== Typed float comparison =====
    F32Eq,
    F32Ne,
    F32Lt,
    F32Le,
    F32Gt,
    F32Ge,
    F64Eq,
    F64Ne,
    F64Lt,
    F64Le,
    F64Gt,
    F64Ge,

    // ===== Boolean =====
    /// Pop bool, push !bool.
    Not,

    // ===== Control flow =====
    /// Unconditional jump.
    Jump(usize),
    /// Pop bool, jump if true.
    JumpIf(usize),
    /// Pop bool, jump if false.
    JumpIfNot(usize),
    /// Peek bool (don't pop), jump if true. Used for short-circuit.
    BranchIf(usize),
    /// Peek bool (don't pop), jump if false.
    BranchIfNot(usize),

    // ===== Functions =====
    /// Call a script function by chunk index.
    /// Args are on the stack; `argc` includes all args.
    Call {
        fn_idx: u32,
        argc: u8,
    },
    /// Return the top of stack to the caller.
    Return,
    /// Return `()` (push 0, return).
    ReturnUnit,

    // ===== Memory: struct operations =====
    /// Allocate `size` bytes in linear memory, push base address.
    /// Used for struct construction.
    StructNew {
        layout_idx: usize,
    },
    /// Pop struct address, load a `u8` at `addr + offset`, push value.
    MemLoadU8Off(u16),
    /// Pop struct address, load a `u16` at `addr + offset`, push value.
    MemLoadU16Off(u16),
    /// Pop struct address, load a `u32` at `addr + offset`, push value.
    MemLoadU32Off(u16),
    /// Pop struct address, load a `u64` at `addr + offset`, push value.
    MemLoadU64Off(u16),
    /// Pop struct address, load an `f32` at `addr + offset`, push value.
    MemLoadF32Off(u16),
    /// Pop struct address, load an `f64` at `addr + offset`, push value.
    MemLoadF64Off(u16),
    /// Pop struct address, load a nested struct/array address at `addr + offset`.
    /// Same as MemLoadU32Off but documents intent.
    MemLoadHandleOff(u16),

    /// Pop value, pop struct address, store value at `addr + offset`.
    MemStoreU8Off(u16),
    MemStoreU16Off(u16),
    MemStoreU32Off(u16),
    MemStoreU64Off(u16),
    MemStoreF32Off(u16),
    MemStoreF64Off(u16),
    MemStoreHandleOff(u16),

    // ===== Memory: array operations =====
    /// Allocate array: `elem_size` bytes per element, `len` elements.
    /// `len` is a compile-time constant. Elements are already on the stack
    /// (pushed left-to-right). Pops `len` values, stores them, pushes base address.
    /// Layout: [u32 len][elem0][elem1]...[elemN-1]
    ArrayNew {
        elem_size: u8,
        len: u16,
    },
    /// Pop index, pop array address, load element at `addr + 4 + index * elem_size`.
    ArrayGet {
        elem_size: u8,
    },
    /// Pop value, pop index, pop array address, store element.
    ArraySet {
        elem_size: u8,
    },
    /// Pop array address, push length.
    ArrayLen,

    // ===== Memory: tuple operations =====
    /// Allocate `size` bytes for a tuple, push base address.
    TupleNew {
        size: u16,
    },
    /// Same as MemLoad — tuples use the same offset-based access.
    /// Provided as a separate opcode for clarity.

    // ===== Enum operations =====
    /// Allocate an enum value: `[u32 variant][payload of `payload_size` bytes]`.
    /// Writes `variant` into the tag slot at offset 0 and pushes the base
    /// address. Payload fields are written afterward via `MemStore*Off(4 + ..)`.
    EnumNew {
        variant: u32,
        payload_size: u16,
    },
    /// Pop enum address, push variant index (stored at offset 0).
    EnumGetVariant,
    /// Pop enum address. If variant matches, push payload address (offset 4).
    /// If not, jump to `target`.
    EnumMatch {
        variant: u32,
        target: usize,
    },

    // ===== String operations =====
    /// Create a String handle from a string constant in the pool.
    /// String data is stored in linear memory.
    StringNew {
        const_idx: usize,
    },
    /// Pop `count` values, convert each to string, concatenate, push String address.
    StringConcat {
        count: u8,
    },
    /// Pop String address, push length as u64.
    StringLen,

    // ===== Interface dispatch (vtable) =====
    /// Construct a fat pointer from a data address on the stack.
    /// Pop data_addr (u64), push fat_ptr = (data_addr | (vtable_idx << 32)).
    /// `vtable_idx` is a compile-time constant from the vtable_map.
    MakeFatPtr {
        vtable_idx: u16,
    },

    /// Call a method through a vtable via a fat pointer on the stack.
    ///
    /// Stack before: [..., fat_ptr, arg0, arg1, ..., argN]
    /// - fat_ptr is a u64 encoding (data_addr: u32 | vtable_idx: u16 << 32)
    /// - method_idx is the slot in the vtable (compile-time constant)
    /// - argc = number of args (NOT including fat_ptr)
    ///
    /// The VM pops args, pops fat_ptr, looks up vtable[vtable_idx][method_idx]
    /// to get fn_idx, then calls fn_idx with (data_addr + args) as arguments.
    CallIndirect {
        method_idx: u8,
        argc: u8,
    },

    // ===== Host (Bevy Reflect) =====
    /// Pop Host handle, read reflect field by name (const pool index), push value.
    ///
    /// Typeless fallback path: used only when the compiler can't resolve the
    /// field to a typed leaf access. The typed hot path is [`Op::HostReadLeaf`].
    HostGetField {
        name_idx: usize,
    },
    /// Pop value, pop Host handle, write reflect field.
    ///
    /// Typeless fallback path; the typed hot path is [`Op::HostWriteLeaf`].
    HostSetField {
        name_idx: usize,
    },
    /// Pop a `HostRef` handle, project it by field index, push the child `HostRef` handle.
    ///
    /// `field` is the compile-time-resolved field index (from the host type's
    /// reflect layout). Projection registers a new ref-table entry; the path is
    /// walked lazily on the next leaf read/write.
    HostFieldIdx {
        field: u16,
    },
    /// Pop a `HostRef` handle, read the leaf it points at as the given [`LeafType`], push raw value.
    ///
    /// Typed hot path: the leaf type is resolved at compile time, so the VM
    /// does a single downcast rather than probing candidate types.
    HostReadLeaf {
        ty: LeafType,
    },
    /// Pop raw value, pop Host handle, write the value into the leaf as the given [`LeafType`].
    ///
    /// Typed hot path counterpart of [`Op::HostReadLeaf`].
    HostWriteLeaf {
        ty: LeafType,
    },
    /// Pop a linear-memory address, then a `HostRef` handle to a struct value,
    /// and overwrite it by reading the struct from linear memory per `layout`.
    ///
    /// Used to assign a whole script struct (built in linear memory) into a
    /// reflect-backed struct field. The host reads the linear memory — the only
    /// opcode that hands it `&LinearMemory`. Stack order mirrors
    /// [`Op::HostWriteLeaf`] — the ref handle is pushed first, the address second.
    HostWriteStruct {
        layout: MemLayout,
    },
    /// Pop a `HostRef` handle to a struct value, serialize it from reflect into
    /// freshly-allocated linear memory per `layout`, and push the base address.
    ///
    /// The reverse of [`Op::HostWriteStruct`]: reads a whole reflect struct out
    /// into linear memory so the script can hold it as a value. The host both
    /// reads the reflect value and writes `&mut LinearMemory` (allocating).
    HostReadStruct {
        layout: MemLayout,
    },
    /// Pop a `HostRef` handle to an *opaque* field (e.g. an asset `Handle[A]`),
    /// clone the reflect value there into a fresh arena slot, and push that
    /// slot handle. The script holds the slot as an opaque value it can pass
    /// around and store back via [`Op::HostWriteOpaque`] — it cannot inspect
    /// the contents (there's no leaf/struct layout).
    HostReadOpaque,
    /// Pop a source opaque slot handle, then a `HostRef` handle to a destination
    /// opaque field; clone the source reflect value into the destination.
    ///
    /// The reverse of [`Op::HostReadOpaque`] — like [`Op::HostWriteLeaf`], the
    /// destination ref handle is pushed first, the value (slot) second.
    HostWriteOpaque,
    /// Pop a `HostRef` handle to an enum, push its current variant index (u32).
    ///
    /// The host-reflect counterpart of [`Op::EnumGetVariant`]; used to read the
    /// discriminant of a `#[host]` enum before switching on it.
    HostVariant,
    /// Pop a `HostRef` handle to an enum, overwrite it with the given unit variant.
    ///
    /// Only unit variants are supported this round (payload-carrying variant
    /// rewrites are deferred).
    HostSetVariant {
        variant: u32,
    },
    /// Pop a runtime variant index (u32), then a `HostRef` handle to an enum,
    /// and overwrite it with that unit variant.
    ///
    /// The runtime-value counterpart of [`Op::HostSetVariant`]: used when the
    /// variant isn't a compile-time constant (e.g. a script enum stored through
    /// a local variable into a host-backed field). Stack order mirrors
    /// [`Op::HostWriteLeaf`] — the ref handle is pushed first, the value second.
    HostSetVariantDyn,
    /// Pop `payload` values (one raw `u64` per slot, pushed in field order),
    /// then a `HostRef` handle to an enum, and overwrite it with `variant`
    /// carrying that tuple payload.
    ///
    /// The payload-carrying counterpart of [`Op::HostSetVariant`]: used for
    /// tuple/struct variants (`Damage::Flat(25.0)`, `Event::Hit(Vec2 {..})`).
    /// Each slot is either a leaf (the word is its value) or a nested struct
    /// (the word is its linear-memory address; the host reads it per layout).
    HostSetVariantPayload {
        variant: u32,
        payload: Vec<PayloadSlot>,
    },

    // ===== Query iteration =====
    /// Initialize iteration over query `query_idx`, push the cursor handle.
    ///
    /// The host builds a cursor over the query's matching rows (a mock data
    /// source now; World archetype iteration under the World bridge).
    QueryIter {
        query_idx: u16,
    },
    /// Pop a cursor handle, advance it to the next row, push `bool` (row exists).
    ///
    /// Also drops the previous row's `HostRef`s (borrow scope = one iteration).
    QueryNext,
    /// Pop a cursor handle, push a `HostRef` to field `field` of the current row.
    ///
    /// `field` is the query's declared field index (declaration order); the
    /// pushed `HostRef` roots at that component instance, ready for
    /// `HostFieldIdx` / `HostReadLeaf`.
    QueryRowField {
        field: u16,
    },
    /// Pop an entity, random-access query `query_idx` by it (Bevy's
    /// `Query::get`), and push the linear-memory address of an `Option` value:
    /// `Some(cursor)` (tag 0) with a single-row cursor handle, or `None` (tag 1)
    /// if the entity doesn't match. The host allocates the `Option` in linear
    /// memory, so it's handed `&mut LinearMemory`.
    QueryGet {
        query_idx: u16,
    },
    /// A deferred, structured host effect (`Commands` / `MessageWriter`): pop
    /// [`EffectKind::arity`] stack words, invoke the host with `kind` + `key`
    /// (the script type id) + `layout` (for reading a built value from linear
    /// memory), and push the `u64` result (a handle, or `0` for unit effects).
    ///
    /// One opcode for the whole family — new commands add an [`EffectKind`]
    /// variant, not a new opcode. The host holds structured state (command
    /// queues, message buffers), so — unlike [`Op::CallImport`] — this can't be
    /// a plain import fn.
    HostEffect {
        kind: EffectKind,
        key: u32,
        layout: MemLayout,
    },
    /// A synchronous, value-returning host method call that needs World/host
    /// state (unlike [`Op::CallImport`], which is a pure fn over linear memory).
    /// Pop [`HostMethodKind::arity`] stack words, invoke the host with `kind` +
    /// `key` (a script type id the host maps to what it needs, e.g. the asset
    /// type for a load), and push the `u64` result (typically an arena slot
    /// handle for an opaque return value like an asset `Handle`).
    ///
    /// One opcode for the family — new value-returning host methods add a
    /// [`HostMethodKind`] variant + a host match arm, not a new opcode.
    HostMethod {
        kind: HostMethodKind,
        key: u32,
        /// Memory layout of the method's struct argument, when it takes one
        /// (e.g. `Assets::add` reads a freshly built asset value from linear
        /// memory). Empty for methods whose args are all scalar stack words
        /// (e.g. `AssetServer::load`, whose only arg is a string address).
        layout: MemLayout,
    },
    /// Call an intrinsic method via import table.
    /// `import_idx` indexes into the VM's import function table.
    /// `argc` includes receiver + args.
    /// Like WASM's `call import` — the import index uniquely identifies
    /// the (type, method) pair, so no name lookup or type guessing.
    CallImport {
        import_idx: u16,
        argc: u8,
    },
    /// Call a global host function by name.
    HostCall {
        name_idx: usize,
        argc: u8,
    },
}

/// The numeric type of a value — used by the compiler to select the
/// correct typed opcode. Mirrors the numeric primitive types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
}

impl ValType {
    /// Size in bytes in linear memory.
    pub fn size(&self) -> u32 {
        match self {
            ValType::I8 | ValType::U8 | ValType::Bool => 1,
            ValType::I16 | ValType::U16 => 2,
            ValType::I32 | ValType::U32 | ValType::F32 => 4,
            ValType::I64 | ValType::U64 | ValType::F64 => 8,
        }
    }

    /// Convert a type name string to a ValType.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "i8" => Some(ValType::I8),
            "i16" => Some(ValType::I16),
            "i32" => Some(ValType::I32),
            "i64" => Some(ValType::I64),
            "u8" => Some(ValType::U8),
            "u16" => Some(ValType::U16),
            "u32" => Some(ValType::U32),
            "u64" => Some(ValType::U64),
            // Pointer-width integers use 64-bit VM arithmetic (the reflect
            // boundary keeps the true `usize`/`isize` for downcast).
            "usize" => Some(ValType::U64),
            "isize" => Some(ValType::I64),
            "f32" => Some(ValType::F32),
            "f64" => Some(ValType::F64),
            "bool" => Some(ValType::Bool),
            _ => None,
        }
    }
}

/// The concrete scalar type of a leaf value crossing the host (reflect) boundary.
///
/// A superset of [`ValType`]: it adds the reflect-only leaf types that aren't
/// VM numeric primitives but do appear as Bevy component fields — `Entity`,
/// `char`, and the pointer-width integers `usize` / `isize`.
///
/// Carried by the host leaf-access opcodes ([`Op::HostReadLeaf`] /
/// [`Op::HostWriteLeaf`]) so the VM can do a single typed downcast instead of
/// probing every candidate type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeafType {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    Bool,
    Char,
    Entity,
}

/// A linear-memory layout descriptor for a script struct, used to serialize a
/// struct value from the VM's linear memory into a host reflect value.
///
/// Carried by [`Op::HostWriteStruct`]: given a base address, the host reads each
/// field's bytes at its offset. A field is either a leaf scalar (read directly)
/// or a nested struct (the stored word is the nested struct's address; recurse).
#[derive(Debug, Clone, PartialEq)]
pub struct MemLayout {
    /// Fields in declaration order.
    pub fields: Vec<MemField>,
    /// Total struct size in bytes (for allocation when reading a struct out).
    pub total_size: u16,
    /// Whether the struct is named-field (`Foo { x }`) or positional/tuple
    /// (`Foo(x)`). The host reconstructs the matching dynamic reflect value
    /// (`DynamicStruct` vs `DynamicTupleStruct`) so `set_represented_type` /
    /// `try_apply` accept it against the real `TypeInfo`.
    pub kind: StructKind,
}

/// Whether a [`MemLayout`] describes a named-field struct or a tuple struct.
/// Determines which dynamic reflect value the host builds when reading the
/// struct back out of linear memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructKind {
    /// `Foo { x, y }` — fields addressed by name.
    Named,
    /// `Foo(x, y)` — fields addressed by position (`"0"`, `"1"`, …).
    Tuple,
}

impl MemLayout {
    /// An empty named layout (no fields) — for methods whose struct argument is
    /// absent or scalar-only (e.g. `AssetServer::load` takes only a string).
    pub fn empty() -> Self {
        Self {
            fields: Vec::new(),
            total_size: 0,
            kind: StructKind::Named,
        }
    }
}

/// One field of a [`MemLayout`]: its name, byte offset, and kind.
#[derive(Debug, Clone, PartialEq)]
pub struct MemField {
    pub name: String,
    pub offset: u16,
    pub kind: MemFieldKind,
}

/// Whether a [`MemField`] is a leaf scalar, a nested struct (by address), an
/// enum (a `[u32 tag][payload]` value by address), or an opaque value (its
/// stored word is a host arena slot, e.g. an asset `Handle`).
#[derive(Debug, Clone, PartialEq)]
pub enum MemFieldKind {
    Leaf(LeafType),
    Struct(MemLayout),
    Enum(EnumFieldLayout),
    /// An opaque value the script only holds by handle (e.g. an asset
    /// `Handle[A]`): its linear-memory word is a host arena slot, which the host
    /// resolves to the actual reflect value. Not readable from linear memory
    /// alone — needs the arena.
    Opaque,
}

/// Layout of an enum-typed struct field in linear memory, so the host can read
/// its `[u32 tag][payload]` back into a reflect `DynamicEnum`. Each variant's
/// payload is described by its [`PayloadSlot`]s (declaration order); the runtime
/// value's tag selects which.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumFieldLayout {
    /// Variant names in declaration order — index by the runtime tag.
    pub variants: Vec<String>,
    /// Each variant's payload slots (same index as `variants`).
    pub payloads: Vec<Vec<PayloadSlot>>,
}

/// One slot of an enum variant's tuple payload (see [`Op::HostSetVariantPayload`]).
///
/// A leaf slot's stack word is its raw value; a struct slot's word is the
/// nested struct's linear-memory address, read per its [`MemLayout`].
#[derive(Debug, Clone, PartialEq)]
pub enum PayloadSlot {
    Leaf(LeafType),
    Struct(MemLayout),
}

/// A structured deferred host effect (see [`Op::HostEffect`]). One variant per
/// command — the whole family shares a single opcode and host method, so adding
/// a command is a variant here plus a host match arm, not a new opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    /// `Commands::spawn(component)` — pop a component address; new entity.
    /// Returns an `EntityCommands` handle.
    Spawn,
    /// `Commands::entity(e)` — pop an entity id; existing entity. Returns a
    /// handle.
    EntityRef,
    /// `EntityCommands::insert(component)` — pop a component address, then a
    /// handle; add the component to the handle's target. Returns the handle.
    Insert,
    /// `EntityCommands::despawn()` — pop a handle; despawn its target. Unit.
    Despawn,
    /// `MessageWriter::write(msg)` — pop a message address; append to the
    /// message buffer. Unit.
    MsgWrite,
}

impl EffectKind {
    /// How many stack words this effect pops (before pushing its result).
    pub fn arity(&self) -> usize {
        match self {
            // A component/message/entity address, or a handle.
            EffectKind::Spawn
            | EffectKind::EntityRef
            | EffectKind::Despawn
            | EffectKind::MsgWrite => 1,
            // Handle + component address.
            EffectKind::Insert => 2,
        }
    }
}

/// A synchronous, value-returning host method (see [`Op::HostMethod`]). One
/// variant per method; the family shares a single opcode and host method, so
/// adding one is a variant here plus a host match arm, not a new opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMethodKind {
    /// `AssetServer::load(path)` — pop a string address (linear memory); load
    /// the asset of the type named by `key` and return an arena slot holding
    /// the resulting `Handle`.
    AssetLoad,
    /// `Assets::add(value)` — pop the address of a freshly built asset value in
    /// linear memory (read via the op's layout); insert it into the asset
    /// collection named by `key` (the *source* type — the host knows what asset
    /// it converts into) and return an arena slot holding the resulting `Handle`.
    AssetAdd,
}

impl HostMethodKind {
    /// How many stack words this method pops (before pushing its result).
    pub fn arity(&self) -> usize {
        match self {
            // A string (path) address.
            HostMethodKind::AssetLoad => 1,
            // The address of the built asset value in linear memory.
            HostMethodKind::AssetAdd => 1,
        }
    }
}

impl LeafType {
    /// Convert a type name string to a `LeafType`.
    ///
    /// Recognizes every [`ValType`] name plus the reflect-only leaf types
    /// (`usize`, `isize`, `char`, `Entity`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "usize" => Some(LeafType::Usize),
            "isize" => Some(LeafType::Isize),
            "char" => Some(LeafType::Char),
            "Entity" => Some(LeafType::Entity),
            _ => ValType::from_name(name).map(LeafType::from),
        }
    }
}

impl From<ValType> for LeafType {
    fn from(vt: ValType) -> Self {
        match vt {
            ValType::I8 => LeafType::I8,
            ValType::I16 => LeafType::I16,
            ValType::I32 => LeafType::I32,
            ValType::I64 => LeafType::I64,
            ValType::U8 => LeafType::U8,
            ValType::U16 => LeafType::U16,
            ValType::U32 => LeafType::U32,
            ValType::U64 => LeafType::U64,
            ValType::F32 => LeafType::F32,
            ValType::F64 => LeafType::F64,
            ValType::Bool => LeafType::Bool,
        }
    }
}

/// A compiled function — a flat list of ops + metadata.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub ops: Vec<Op>,
    pub local_count: u16,
    pub constants: Vec<ConstValue>,
}

/// Constants stored in the constant pool.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    F32(f32),
    F64(f64),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    Bool(bool),
    String(String),
    FieldName(String),
    HostFnName(String),
    /// Struct layout: field types + offsets + total size.
    /// Used by `Op::StructNew` to allocate and initialize.
    StructLayout {
        field_types: Vec<ValType>,
        field_offsets: Vec<u16>,
        total_size: u16,
    },
}

impl Chunk {
    pub fn new() -> Self {
        Self {
            ops: Vec::new(),
            local_count: 0,
            constants: Vec::new(),
        }
    }

    pub fn push_op(&mut self, op: Op) -> usize {
        let idx = self.ops.len();
        self.ops.push(op);
        idx
    }

    pub fn add_const(&mut self, value: ConstValue) -> usize {
        let idx = self.constants.iter().position(|c| c == &value);
        idx.unwrap_or_else(|| {
            let i = self.constants.len();
            self.constants.push(value);
            i
        })
    }

    pub fn get_const(&self, idx: usize) -> &ConstValue {
        &self.constants[idx]
    }
}

impl Default for Chunk {
    fn default() -> Self {
        Self::new()
    }
}

/// An intrinsic function implementation.
/// Receiver is args[0], method args are args[1..].
/// Returns a raw u64 result.
///
/// Intrinsics operate only on the VM's linear memory (they never touch the host
/// world), so they take `&mut LinearMemory` rather than the whole `Vm` — this
/// keeps them independent of the VM's host type parameter.
pub type ImportFn = fn(&mut crate::memory::LinearMemory, &[u64]) -> Result<u64, crate::vm::VmError>;
