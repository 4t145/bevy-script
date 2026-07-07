//! Terminator — 基本块末尾的控制流指令。
//!
//! Terminator 决定控制流如何离开当前块。每个块恰好有一个 terminator。

use super::place::Place;
use super::rvalue::Operand;
use super::statement::SourceInfo;

/// 基本块 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BasicBlock(pub u32);

impl super::index_vec::Idx for BasicBlock {
    fn new(idx: usize) -> Self {
        BasicBlock(idx as u32)
    }
    fn index(self) -> usize {
        self.0 as usize
    }
}

impl std::fmt::Display for BasicBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bb{}", self.0)
    }
}

/// 一个 MIR 终止器。
#[derive(Debug, Clone)]
pub struct Terminator {
    pub source_info: SourceInfo,
    pub kind: TerminatorKind,
}

/// 终止器种类。
#[derive(Debug, Clone)]
pub enum TerminatorKind {
    /// 无条件跳转。
    Goto { target: BasicBlock },
    /// `if cond` / `match` — 按整数值分支。
    ///
    /// `discr` 是判别值，`targets` 是 (value, block) 列表，
    /// `otherwise` 是默认跳转目标。
    SwitchInt {
        discr: Operand,
        targets: Vec<(u128, BasicBlock)>,
        otherwise: BasicBlock,
    },
    /// `return expr` — 返回。
    Return,
    /// `break` — 跳出循环到指定的 exit block。
    Break { target: BasicBlock },
    /// `continue` — 跳回循环 header。
    Continue { target: BasicBlock },
    /// 函数调用。结果写入 `destination`。
    /// `target: None` 表示函数不会返回。
    Call {
        func: Operand,
        args: Vec<Operand>,
        destination: Place,
        target: Option<BasicBlock>,
    },
    /// 脚本异常终止 — 数组越界、unwrap 失败、显式 panic 等。
    /// 不做 unwind，不做 cleanup，直接中止脚本执行。
    Abort,
    /// 不可达 — 预留，目前不生成。
    Unreachable,
}
