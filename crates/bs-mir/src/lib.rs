//! bs-mir — MIR (Mid-level IR) for BevyScript.
//!
//! Contains:
//! - MIR data structures (`Body`, `BasicBlock`, `Statement`, `Terminator`, etc.)
//! - MIR lowering (`MirBuilder` — AST → MIR)
//! - Borrow checker (`mir::borrow::check` — Polonius-based)

pub mod host_method;
pub mod intrinsic;
pub mod mir;

pub use intrinsic::{IntrinsicExpansion, lookup as lookup_intrinsic};
pub use mir::borrow::{Borrow, BorrowError, BorrowId, BorrowResult, BorrowTable, Origin, check};
pub use mir::mir_to_vm::compile_body;
pub use mir::printer::pretty_print;
pub use mir::{
    BasicBlock, BasicBlockData, Body, BorrowKind, IndexVec, Local, LocalDecl, MirBuilder, Operand,
    Place, ProjectionElem, RETURN_PLACE, Rvalue, SourceInfo, Statement, StatementKind, Terminator,
    TerminatorKind,
};
