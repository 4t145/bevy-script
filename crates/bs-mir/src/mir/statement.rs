//! Statement — 基本块内的语句。
//!
//! 每个语句有一个后继（即同块的下一个语句），不影响控制流。
//! 控制流由块的 `Terminator` 决定。

use bs_ast::span::Span;

use super::place::Place;
use super::rvalue::Rvalue;

/// 源信息 — 附加到每个语句/终止器上。
#[derive(Debug, Clone, Copy)]
pub struct SourceInfo {
    pub span: Span,
}

impl SourceInfo {
    pub fn new(span: Span) -> Self {
        Self { span }
    }
}

/// 一个 MIR 语句。
#[derive(Debug, Clone)]
pub struct Statement {
    pub source_info: SourceInfo,
    pub kind: StatementKind,
}

/// 语句种类。
#[derive(Debug, Clone)]
pub enum StatementKind {
    /// `place = rvalue` — 赋值。
    Assign(Box<(Place, Rvalue)>),
    /// 标记局部变量开始存活（栈分配）。
    StorageLive(super::local::Local),
    /// 标记局部变量结束存活（栈释放）。
    StorageDead(super::local::Local),
    /// 空操作 — 用于 pass 期间删除语句而不影响索引。
    Nop,
}
