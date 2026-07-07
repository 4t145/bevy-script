//! 借用检查器 — 基于 Polonius 简化版。
//!
//! 核心公式：`errors(loan, point) = invalidated ∧ live`
//!
//! # Pass 流程
//!
//! 1. **Facts 收集** — 遍历 MIR，提取借用创建点、访问点
//! 2. **后向 NLL 活跃性** — 计算每个程序点的活跃变量集合
//! 3. **前向 loan scope + 冲突检查** — 维护活跃 loan 集合，检查冲突

pub mod borrow_table;
pub mod checker;
pub mod error;
pub mod liveness;
#[cfg(test)]
mod tests;

pub use borrow_table::{Borrow, BorrowId, BorrowTable, Origin};
pub use checker::check;
pub use error::{BorrowError, BorrowResult};
pub use liveness::{LiveSet, LivenessMap};
