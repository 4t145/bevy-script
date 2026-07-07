//! Body — 一个函数的 MIR 顶层容器。

use bs_ast::span::Span;

use super::index_vec::IndexVec;
use super::local::{Local, LocalDecl};
use super::statement::Statement;
use super::terminator::{BasicBlock, Terminator, TerminatorKind};

/// 基本块数据 — 语句列表 + 终止器。
#[derive(Debug, Clone)]
pub struct BasicBlockData {
    /// 语句列表，顺序执行。
    pub statements: Vec<Statement>,
    /// 终止器 — 块末尾的控制流指令。
    pub terminator: Terminator,
}

impl BasicBlockData {
    /// 创建一个新块，终止器为 `Goto { target: 自己 }`（占位，后续修改）。
    pub fn new(id: BasicBlock) -> Self {
        Self {
            statements: Vec::new(),
            terminator: Terminator {
                source_info: super::statement::SourceInfo::new(Span::zero()),
                kind: TerminatorKind::Goto { target: id },
            },
        }
    }
}

/// 一个函数的 MIR 表示。
#[derive(Debug, Clone)]
pub struct Body {
    /// 基本块列表，按 `BasicBlock` 索引。
    pub blocks: IndexVec<BasicBlock, BasicBlockData>,
    /// 局部变量声明，按 `Local` 索引。
    /// `Local(0)` = 返回值，`Local(1..=arg_count)` = 参数，
    /// 其余为用户变量和编译器临时变量。
    pub local_decls: IndexVec<Local, LocalDecl>,
    /// 参数个数。
    pub arg_count: usize,
    /// 入口基本块。
    pub entry: BasicBlock,
    /// 函数的源 span。
    pub span: Span,
}

impl Body {
    /// 获取一个块。
    pub fn block(&self, id: BasicBlock) -> &BasicBlockData {
        &self.blocks[id]
    }

    /// 获取一个块（可变）。
    pub fn block_mut(&mut self, id: BasicBlock) -> &mut BasicBlockData {
        &mut self.blocks[id]
    }

    /// 获取一个局部变量的声明信息。
    pub fn local_decl(&self, local: Local) -> &LocalDecl {
        &self.local_decls[local]
    }

    /// 迭代所有基本块。
    pub fn iter_blocks(&self) -> impl Iterator<Item = (BasicBlock, &BasicBlockData)> {
        self.blocks.iter_enumerated()
    }
}
