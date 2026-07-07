pub mod host_access;
pub mod intrinsic;
pub mod memory;
pub mod op;
pub mod value;
pub mod vm;

pub use host_access::HostAccess;
pub use intrinsic::IntrinsicRegistry;
pub use memory::{LinearMemory, TypeLayout};
pub use op::{
    Chunk, ConstValue, EffectKind, EnumFieldLayout, HostMethodKind, LeafType, MemField,
    MemFieldKind, MemLayout, Op, PayloadSlot, StructKind, ValType,
};
pub use vm::{Vm, VmError};
