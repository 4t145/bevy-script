//! MIR (Mid-level IR) — 用于借用检查、类型检查和代码生成的中间表示。
//!
//! MIR 是一个基于 CFG 的 IR，没有嵌套表达式 — 所有表达式都被拆解为
//! 临时变量赋值。这使得借用检查器可以精确地追踪每个 place 的访问。
//!
//! # 结构
//!
//! - [`Body`] — 一个函数的 MIR，包含基本块和局部变量
//! - [`BasicBlockData`] — 基本块，包含语句列表 + 终止器
//! - [`Statement`] — 语句（赋值、StorageLive/Dead）
//! - [`Terminator`] — 终止器（Goto/SwitchInt/Call/Return/Break/Continue）
//! - [`Rvalue`] — 赋值右侧（Use/Ref/BinaryOp/UnaryOp/Cast/Aggregate）
//! - [`Operand`] — 操作数（Copy/Move/Constant）
//! - [`Place`] — 内存位置（local + projection）
//!
//! # 示例
//!
//! 源码：
//! ```text
//! fn add(x: i32, y: i32) -> i32 {
//!     x + y
//! }
//! ```
//!
//! MIR（大致）：
//! ```text
//! bb0:
//!   _return = BinaryOp(Add, Copy(x), Copy(y))
//!   Return
//! ```

pub mod body;
pub mod borrow;
pub mod index_vec;
pub mod local;
pub mod lower;
pub mod mir_to_vm;
pub mod place;
pub mod printer;
pub mod rvalue;
pub mod statement;
pub mod terminator;
#[cfg(test)]
mod tests;

pub use body::{BasicBlockData, Body};
pub use index_vec::{Idx, IndexVec};
pub use local::{Local, LocalDecl, RETURN_PLACE};
pub use lower::MirBuilder;
pub use place::{Place, ProjectionElem};
pub use printer::pretty_print;
pub use rvalue::{AggregateKind, BorrowKind, Operand, Rvalue};
pub use statement::{SourceInfo, Statement, StatementKind};
pub use terminator::{BasicBlock, Terminator, TerminatorKind};
