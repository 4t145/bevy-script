//! 后向 NLL 活跃性分析。
//!
//! 计算：对每个程序点，哪些 `Local` 在该点之后还会被使用。
//!
//! 这是 Polonius `loan_live_at` 的基础 — 一个 loan 活跃当且仅当
//! 它的 origin（变量）活跃。
//!
//! # 算法
//!
//! 后向数据流分析：
//! 1. 函数出口：没有变量活跃
//! 2. 逆序遍历每个 block 的语句
//! 3. `Assign(target, _)` → target 不再活跃（被覆写）
//! 4. `Operand::Copy/Move(place)` → place.local 现在活跃
//! 5. `StorageDead(local)` → local 不再活跃
//! 6. 在 block 边界传播活跃集合给前驱

use std::collections::HashSet;

use super::super::body::Body;
use super::super::index_vec::IndexVec;
use super::super::local::Local;
use super::super::rvalue::{Operand, Rvalue};
use super::super::statement::StatementKind;
use super::super::terminator::{BasicBlock, TerminatorKind};

/// 活跃变量集合。
pub type LiveSet = HashSet<Local>;

/// NLL 活跃性分析结果。
///
/// 对每个 basic block，记录入口和出口的活跃变量集合。
#[derive(Debug, Clone)]
pub struct LivenessMap {
    /// 进入 block 时的活跃变量集合。
    pub block_entry: IndexVec<BasicBlock, LiveSet>,
    /// 离开 block 时的活跃变量集合。
    pub block_exit: IndexVec<BasicBlock, LiveSet>,
}

impl LivenessMap {
    /// 运行 NLL 活跃性分析。
    pub fn analyze(body: &Body) -> Self {
        let n_blocks = body.blocks.len();
        let mut entry: IndexVec<BasicBlock, LiveSet> = IndexVec::new();
        let mut exit: IndexVec<BasicBlock, LiveSet> = IndexVec::new();
        for _ in 0..n_blocks {
            entry.push(HashSet::new());
            exit.push(HashSet::new());
        }

        // 后向 fixpoint
        let mut changed = true;
        while changed {
            changed = false;
            for (block_idx, block_data) in body.blocks.iter().enumerate() {
                let block_id = BasicBlock(block_idx as u32);

                // block_exit = union of successors' block_entry
                //   + terminator-used locals (they're live at terminator point)
                let mut new_exit: LiveSet = HashSet::new();
                for succ in successor_blocks(&block_data.terminator.kind) {
                    new_exit.extend(entry[succ].iter().copied());
                }
                // Terminator itself uses locals — they're live at block exit
                // (between the last statement and the terminator).
                for local in terminator_used_locals(&block_data.terminator.kind) {
                    new_exit.insert(local);
                }

                // 逆序遍历语句，计算 block_entry
                let mut live = new_exit.clone();
                for stmt in block_data.statements.iter().rev() {
                    match &stmt.kind {
                        StatementKind::Assign(pair) => {
                            let (target, rvalue) = &**pair;
                            // target 被覆写 — 不再活跃
                            if target.projection.is_empty() {
                                live.remove(&target.local);
                            }
                            // rvalue 中使用的变量现在活跃
                            for local in rvalue_used_locals(rvalue) {
                                live.insert(local);
                            }
                        }
                        StatementKind::StorageDead(local) => {
                            live.remove(local);
                        }
                        StatementKind::StorageLive(_) | StatementKind::Nop => {}
                    }
                }

                // terminator 中的使用
                for local in terminator_used_locals(&block_data.terminator.kind) {
                    live.insert(local);
                }

                if live != entry[block_id] || new_exit != exit[block_id] {
                    entry[block_id] = live;
                    exit[block_id] = new_exit;
                    changed = true;
                }
            }
        }

        LivenessMap {
            block_entry: entry,
            block_exit: exit,
        }
    }

    /// 判断 local 在指定 block 入口是否活跃。
    pub fn is_live_at_entry(&self, block: BasicBlock, local: Local) -> bool {
        self.block_entry[block].contains(&local)
    }

    /// 判断 local 在指定 block 出口是否活跃。
    pub fn is_live_at_exit(&self, block: BasicBlock, local: Local) -> bool {
        self.block_exit[block].contains(&local)
    }

    /// 计算指定 block 中某语句之后的活跃集合。
    ///
    /// `stmt_index` 是语句索引，返回执行完该语句后还活跃的变量集合。
    /// 如果 `stmt_index == statements.len()`，返回 block_exit。
    pub fn live_after_stmt(&self, body: &Body, block: BasicBlock, stmt_index: usize) -> LiveSet {
        let block_data = body.block(block);
        let mut live = self.block_exit[block].clone();

        // 逆序遍历从最后一条语句到 stmt_index+1。
        // 如果 stmt_index >= statements.len()，说明是 terminator 后的点，
        // 直接返回 block_exit（所有后续语句都已执行）。
        if stmt_index + 1 > block_data.statements.len() {
            return live;
        }
        for stmt in block_data.statements[stmt_index + 1..].iter().rev() {
            match &stmt.kind {
                StatementKind::Assign(pair) => {
                    let (target, rvalue) = &**pair;
                    if target.projection.is_empty() {
                        live.remove(&target.local);
                    }
                    for local in rvalue_used_locals(rvalue) {
                        live.insert(local);
                    }
                }
                StatementKind::StorageDead(local) => {
                    live.remove(local);
                }
                StatementKind::StorageLive(_) | StatementKind::Nop => {}
            }
        }

        // terminator 中的使用也算
        for local in terminator_used_locals(&block_data.terminator.kind) {
            live.insert(local);
        }

        live
    }
}

/// 从 Rvalue 中提取使用的 Local。
fn rvalue_used_locals(rvalue: &Rvalue) -> Vec<Local> {
    let mut locals = Vec::new();
    match rvalue {
        Rvalue::Use(operand) | Rvalue::Cast(operand, _) | Rvalue::UnaryOp(_, operand) => {
            collect_operand_locals(operand, &mut locals);
        }
        Rvalue::Ref(_, place) => {
            // 借用一个 place — 该 place 的 base local 被使用
            locals.push(place.local);
        }
        Rvalue::BinaryOp(_, operands) => {
            collect_operand_locals(&operands.0, &mut locals);
            collect_operand_locals(&operands.1, &mut locals);
        }
        Rvalue::Aggregate(_, operands) => {
            for operand in operands {
                collect_operand_locals(operand, &mut locals);
            }
        }
        Rvalue::StructLit(_, fields) => {
            for (_, operand) in fields {
                collect_operand_locals(operand, &mut locals);
            }
        }
        Rvalue::StringConcat(operands) => {
            for operand in operands {
                collect_operand_locals(operand, &mut locals);
            }
        }
        Rvalue::QueryNext(cursor) | Rvalue::QueryRowField { cursor, .. } => {
            collect_operand_locals(cursor, &mut locals);
        }
        Rvalue::QueryGet { entity, .. } => {
            collect_operand_locals(entity, &mut locals);
        }
        Rvalue::CmdSpawn { component, .. } => {
            collect_operand_locals(component, &mut locals);
        }
        Rvalue::MsgWrite { value, .. } => {
            collect_operand_locals(value, &mut locals);
        }
        Rvalue::CmdEntity { entity } => {
            collect_operand_locals(entity, &mut locals);
        }
        Rvalue::CmdInsert {
            handle, component, ..
        } => {
            collect_operand_locals(handle, &mut locals);
            collect_operand_locals(component, &mut locals);
        }
        Rvalue::CmdDespawn { handle } => {
            collect_operand_locals(handle, &mut locals);
        }
        Rvalue::QueryIter { .. } => {}
    }
    locals
}

/// 从 Operand 中提取使用的 Local。
fn collect_operand_locals(operand: &Operand, locals: &mut Vec<Local>) {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => {
            locals.push(place.local);
        }
        Operand::Constant(_) | Operand::FnPtr(_) | Operand::Method { .. } => {}
    }
}

/// 从 Terminator 中提取使用的 Local。
fn terminator_used_locals(kind: &TerminatorKind) -> Vec<Local> {
    let mut locals = Vec::new();
    match kind {
        TerminatorKind::SwitchInt { discr, .. } => {
            collect_operand_locals(discr, &mut locals);
        }
        TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        } => {
            collect_operand_locals(func, &mut locals);
            for arg in args {
                collect_operand_locals(arg, &mut locals);
            }
            // destination 是写，不是使用 — 不加入
            let _ = destination;
        }
        TerminatorKind::Goto { .. }
        | TerminatorKind::Break { .. }
        | TerminatorKind::Continue { .. }
        | TerminatorKind::Abort
        | TerminatorKind::Unreachable => {}
        TerminatorKind::Return => {
            // Return uses RETURN_PLACE (Local 0) — the return value
            // escapes to the caller, so it's live at the Return point.
            locals.push(crate::mir::local::RETURN_PLACE);
        }
    }
    locals
}

/// 获取 terminator 的后继 block。
fn successor_blocks(kind: &TerminatorKind) -> Vec<BasicBlock> {
    match kind {
        TerminatorKind::Goto { target } => vec![*target],
        TerminatorKind::SwitchInt {
            targets, otherwise, ..
        } => {
            let mut succs: Vec<BasicBlock> = targets.iter().map(|(_, b)| *b).collect();
            succs.push(*otherwise);
            succs
        }
        TerminatorKind::Break { target } | TerminatorKind::Continue { target } => vec![*target],
        TerminatorKind::Call { target, .. } => target.iter().copied().collect(),
        TerminatorKind::Return | TerminatorKind::Abort | TerminatorKind::Unreachable => vec![],
    }
}
