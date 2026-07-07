//! 借用检查器 — 声明式 Polonius 模型。
//!
//! 核心公式：`errors(loan, point) = invalidated(loan, point) ∧ live(loan, point)`
//!
//! 全部用纯数据 + 纯函数实现，无 mutable scope 状态。
//!
//! # Pass 流程
//!
//! 1. **收集 facts** — 遍历 MIR，提取 borrow 创建点、kill 点、访问点
//! 2. **计算 loan_live_at** — loan 在哪些 point 活跃（NLL 活跃性 + kill + subset）
//! 3. **计算 errors** — 对每个 access，检查是否与活跃 loan 冲突

use std::collections::{HashMap, HashSet};

use super::super::body::Body;
use super::super::local::Local;
use super::super::place::{Place, ProjectionElem};
use super::super::rvalue::{BorrowKind, Operand, Rvalue};
use super::super::statement::StatementKind;
use super::super::terminator::{BasicBlock, TerminatorKind};
use super::borrow_table::{Borrow, BorrowId, BorrowTable, Origin};
use super::error::{BorrowError, BorrowResult};
use super::liveness::LivenessMap;

/// 程序点 — (block, statement_index)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Point {
    pub block: BasicBlock,
    pub stmt: usize,
}

/// 访问类型 — 决定冲突矩阵。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccessKind {
    /// 创建 `&` 借用 — 共享访问
    SharedBorrow,
    /// 创建 `&mut` 借用 — 独占访问
    MutBorrow,
    /// 读取 place（Copy/Use）
    Read,
    /// 写入 place（Assign target）
    Write,
    /// 移动 place（Operand::Move）
    Move,
}

impl AccessKind {
    fn is_exclusive(&self) -> bool {
        matches!(
            self,
            AccessKind::MutBorrow | AccessKind::Write | AccessKind::Move
        )
    }
}

/// 一个访问 — 对某 place 的读/写/借/移。
struct Access {
    place: Place,
    kind: AccessKind,
    point: Point,
    /// 创建的 borrow ID（如果是借用创建）。
    new_loan: Option<BorrowId>,
    /// 如果是通过 `*r` 进行的访问，记录 r 的 Local。
    /// 用于跳过 r 自身 loan 的冲突（通过 *r 写是 &mut 授权的操作）。
    via_ref: Option<Local>,
}

/// Facts — 从 MIR 提取的输入关系。
struct Facts {
    /// 所有访问（包括借用创建、读、写、移动）。
    accesses: Vec<Access>,
    /// borrow 创建点 — (BorrowId, Point)
    loan_issued_at: Vec<(BorrowId, Point)>,
    /// borrow 被 kill 的点 — (BorrowId, Point)
    /// kill = 被借路径被完全覆写（Assign 到 prefix）
    loan_killed_at: Vec<(BorrowId, Point)>,
    /// subset 关系 — origin ⊆ origin'
    subset: HashMap<Origin, HashSet<Origin>>,
    /// ref_map — Local → 被引用的 Place
    /// 用于 *r 解析回 x
    ref_map: HashMap<Local, Place>,
}

/// 借用检查器入口。
pub fn check(body: &Body) -> BorrowResult {
    let liveness = LivenessMap::analyze(body);
    let borrows = BorrowTable::default();

    let mut collector = FactCollector {
        body,
        borrows,
        facts: Facts {
            accesses: Vec::new(),
            loan_issued_at: Vec::new(),
            loan_killed_at: Vec::new(),
            subset: HashMap::new(),
            ref_map: HashMap::new(),
        },
        next_temp: 0,
    };
    collector.collect();
    let checker = LoanChecker {
        body,
        borrows: &collector.borrows,
        facts: &collector.facts,
        liveness: &liveness,
    };
    let mut errors = checker.compute_errors();
    errors.extend(checker.check_escaped_references());
    errors
}

// ===== Phase 1: Facts 收集 =====

struct FactCollector<'a> {
    body: &'a Body,
    borrows: BorrowTable,
    facts: Facts,
    next_temp: u32,
}

impl<'a> FactCollector<'a> {
    fn collect(&mut self) {
        for (block_idx, block_data) in self.body.blocks.iter().enumerate() {
            let block_id = BasicBlock(block_idx as u32);
            for (stmt_idx, stmt) in block_data.statements.iter().enumerate() {
                let point = Point {
                    block: block_id,
                    stmt: stmt_idx,
                };
                if let StatementKind::Assign(pair) = &stmt.kind {
                    let (target, rvalue) = &**pair;
                    self.collect_assign(target, rvalue, point);
                }
            }
            // terminator
            let point = Point {
                block: block_id,
                stmt: block_data.statements.len(),
            };
            self.collect_terminator(&block_data.terminator.kind, point);
        }
    }

    fn collect_assign(&mut self, target: &Place, rvalue: &Rvalue, point: Point) {
        match rvalue {
            Rvalue::Ref(kind, borrowed_place) => {
                // 借用创建
                let origin = self.determine_origin(target);
                let borrow = Borrow {
                    id: BorrowId(0),
                    place: borrowed_place.clone(),
                    kind: *kind,
                    origin,
                    span: bs_ast::span::Span::zero(),
                };
                let loan_id = self.borrows.register(borrow);
                self.facts.loan_issued_at.push((loan_id, point));

                // ref_map: target → borrowed_place
                if target.projection.is_empty() {
                    self.facts
                        .ref_map
                        .insert(target.local, borrowed_place.clone());
                }

                // subset: &r1 → r1 ⊆ r2
                if borrowed_place.projection.is_empty() {
                    let src_origin = Origin::Var(borrowed_place.local);
                    if src_origin != origin {
                        self.facts
                            .subset
                            .entry(src_origin)
                            .or_default()
                            .insert(origin);
                    }
                }

                // 借用本身也是对 borrowed_place 的访问
                let access_kind = if *kind == BorrowKind::Mutable {
                    AccessKind::MutBorrow
                } else {
                    AccessKind::SharedBorrow
                };
                self.facts.accesses.push(Access {
                    place: borrowed_place.clone(),
                    kind: access_kind,
                    point,
                    new_loan: Some(loan_id),
                    via_ref: None,
                });
            }
            Rvalue::Use(operand) | Rvalue::Cast(operand, _) | Rvalue::UnaryOp(_, operand) => {
                self.collect_operand(operand, point);
                // target 是写
                self.add_write(target, point);
                // 如果是 copy/move，传播 ref_map 和 subset
                if let Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) = rvalue
                    && src.projection.is_empty()
                    && target.projection.is_empty()
                {
                    let src_origin = Origin::Var(src.local);
                    let dest_origin = Origin::Var(target.local);
                    if src_origin != dest_origin {
                        self.facts
                            .subset
                            .entry(src_origin)
                            .or_default()
                            .insert(dest_origin);
                    }
                    if let Some(place) = self.facts.ref_map.get(&src.local).cloned() {
                        self.facts.ref_map.insert(target.local, place);
                    }
                }
            }
            Rvalue::BinaryOp(_, operands) => {
                self.collect_operand(&operands.0, point);
                self.collect_operand(&operands.1, point);
                self.add_write(target, point);
            }
            Rvalue::Aggregate(_, operands) => {
                for op in operands {
                    self.collect_operand(op, point);
                }
                self.add_write(target, point);
            }
            Rvalue::StructLit(_, fields) => {
                for (_, op) in fields {
                    self.collect_operand(op, point);
                }
                self.add_write(target, point);
            }
            Rvalue::StringConcat(operands) => {
                for op in operands {
                    self.collect_operand(op, point);
                }
                self.add_write(target, point);
            }
            Rvalue::QueryNext(cursor) | Rvalue::QueryRowField { cursor, .. } => {
                self.collect_operand(cursor, point);
                self.add_write(target, point);
            }
            Rvalue::QueryGet { entity, .. } => {
                self.collect_operand(entity, point);
                self.add_write(target, point);
            }
            Rvalue::CmdSpawn { component, .. } => {
                self.collect_operand(component, point);
                self.add_write(target, point);
            }
            Rvalue::MsgWrite { value, .. } => {
                self.collect_operand(value, point);
                self.add_write(target, point);
            }
            Rvalue::CmdEntity { entity } => {
                self.collect_operand(entity, point);
                self.add_write(target, point);
            }
            Rvalue::CmdInsert {
                handle, component, ..
            } => {
                self.collect_operand(handle, point);
                self.collect_operand(component, point);
                self.add_write(target, point);
            }
            Rvalue::CmdDespawn { handle } => {
                self.collect_operand(handle, point);
                self.add_write(target, point);
            }
            Rvalue::QueryIter { .. } => {
                self.add_write(target, point);
            }
        }
    }

    fn collect_terminator(&mut self, kind: &TerminatorKind, point: Point) {
        if let TerminatorKind::Call {
            args, destination, ..
        } = kind
        {
            for arg in args {
                self.collect_operand(arg, point);
            }
            // destination 是写
            self.add_write(destination, point);
            // Call 的 subset 和 ref_map 传播
            let dest_origin = self.determine_origin(destination);
            for arg in args {
                if let Operand::Copy(place) | Operand::Move(place) = arg
                    && place.projection.is_empty()
                {
                    let arg_origin = Origin::Var(place.local);
                    if arg_origin != dest_origin {
                        self.facts
                            .subset
                            .entry(arg_origin)
                            .or_default()
                            .insert(dest_origin);
                    }
                    if let Some(ref_place) = self.facts.ref_map.get(&place.local).cloned()
                        && destination.projection.is_empty()
                    {
                        self.facts.ref_map.insert(destination.local, ref_place);
                    }
                }
            }
        }
    }

    fn collect_operand(&mut self, operand: &Operand, point: Point) {
        match operand {
            Operand::Copy(place) => {
                self.facts.accesses.push(Access {
                    place: place.clone(),
                    kind: AccessKind::Read,
                    point,
                    new_loan: None,
                    via_ref: None,
                });
            }
            Operand::Move(place) => {
                self.facts.accesses.push(Access {
                    place: place.clone(),
                    kind: AccessKind::Move,
                    point,
                    new_loan: None,
                    via_ref: None,
                });
            }
            Operand::Constant(_) => {}
            Operand::FnPtr(_) | Operand::Method { .. } => {}
        }
    }

    fn add_write(&mut self, target: &Place, point: Point) {
        // 解析 *r → x
        let resolved = self.resolve_deref(target);
        let place = resolved.as_ref().unwrap_or(target);
        let via_ref = resolved.as_ref().map(|_| target.local);
        self.facts.accesses.push(Access {
            place: place.clone(),
            kind: AccessKind::Write,
            point,
            new_loan: None,
            via_ref,
        });
        // 收集 kill 事实
        for borrow in self.borrows.iter() {
            // Kill 1: 被写 place 是 borrow place 的 prefix
            //   （x = 10 kills &x.field 因为 x 被完全覆写）
            if place.is_prefix_of(&borrow.place) {
                self.facts.loan_killed_at.push((borrow.id, point));
            }
            // Kill 2: 写 target.local 时，kill 该 origin 的所有 loan
            //   （r = &y kills r = &x 的 loan，因为 r 不再持有旧引用）
            //   但只对直接写入（非 *r 写入），因为 *r 写的是被借路径不是 origin
            if via_ref.is_none()
                && target.projection.is_empty()
                && borrow.origin == Origin::Var(target.local)
            {
                self.facts.loan_killed_at.push((borrow.id, point));
            }
        }
    }

    fn determine_origin(&self, target: &Place) -> Origin {
        if target.projection.is_empty() {
            Origin::Var(target.local)
        } else {
            Origin::Temporary(self.next_temp)
        }
    }

    fn resolve_deref(&self, place: &Place) -> Option<Place> {
        if place.projection.is_empty() {
            return None;
        }
        if !matches!(place.projection[0], ProjectionElem::Deref) {
            return None;
        }
        let referenced = self.facts.ref_map.get(&place.local)?;
        let mut resolved = referenced.clone();
        resolved
            .projection
            .extend(place.projection[1..].iter().cloned());
        Some(resolved)
    }
}

// ===== Phase 2: 计算 loan_live_at =====

struct LoanChecker<'a> {
    body: &'a Body,
    borrows: &'a BorrowTable,
    facts: &'a Facts,
    liveness: &'a LivenessMap,
}

impl<'a> LoanChecker<'a> {
    /// 计算 `loan_live_at(loan, point)` — loan 在 point 是否活跃。
    ///
    /// loan 活跃 = issued 且 reachable 且 not killed_before 且 origin_live_after
    fn is_loan_live_at(&self, loan: BorrowId, point: Point) -> bool {
        let borrow = self.borrows.get(loan);

        let Some(&(_, issue_point)) = self.facts.loan_issued_at.iter().find(|(l, _)| *l == loan)
        else {
            return false;
        };
        if (issue_point.block, issue_point.stmt) > (point.block, point.stmt) {
            return false;
        }

        if !self.is_reachable(issue_point.block, point.block) {
            return false;
        }

        let killed = self
            .facts
            .loan_killed_at
            .iter()
            .any(|(l, p)| *l == loan && (p.block, p.stmt) < (point.block, point.stmt));
        if killed {
            return false;
        }

        self.is_origin_live_after(borrow.origin, point)
    }

    /// origin 在 point 之后是否活跃（考虑 subset）。
    fn is_origin_live_after(&self, origin: Origin, point: Point) -> bool {
        if let Origin::Var(local) = origin
            && self.is_local_live_after(local, point)
        {
            return true;
        }
        if let Some(supersets) = self.facts.subset.get(&origin) {
            for &sup in supersets {
                if self.is_origin_live_after(sup, point) {
                    return true;
                }
            }
        }
        false
    }

    /// 判断 local 在 point 之后是否被使用。
    /// 使用 liveness 分析的结果。
    fn is_local_live_after(&self, local: Local, point: Point) -> bool {
        let live_after = self
            .liveness
            .live_after_stmt(self.body, point.block, point.stmt);
        if live_after.contains(&local) {
            return true;
        }
        self.is_live_in_successors(local, point.block)
    }

    /// 判断 local 是否在 block 的任何后继中活跃。
    /// 只检查真正的后继 block（不包含当前 block 自身），
    /// 因为当前 block 内的活跃性由 `live_after_stmt` 处理。
    fn is_live_in_successors(&self, local: Local, block: BasicBlock) -> bool {
        // 获取 block 的直接后继。
        let block_data = self.body.block(block);
        let direct_succs = successor_blocks(&block_data.terminator.kind);

        // 对每个后继，检查 local 是否在 entry 活跃。
        // 同时递归检查后继的后继。
        let mut visited = HashSet::new();
        let mut queue = direct_succs;
        while let Some(b) = queue.pop() {
            if !visited.insert(b) {
                continue;
            }
            if self.liveness.is_live_at_entry(b, local) {
                return true;
            }
            let succ_data = self.body.block(b);
            for succ in successor_blocks(&succ_data.terminator.kind) {
                queue.push(succ);
            }
        }
        false
    }

    /// 简单的可达性检查 — BFS。
    fn is_reachable(&self, from: BasicBlock, to: BasicBlock) -> bool {
        if from == to {
            return true;
        }
        let mut visited = HashSet::new();
        let mut queue = vec![from];
        while let Some(b) = queue.pop() {
            if b == to {
                return true;
            }
            if !visited.insert(b) {
                continue;
            }
            let block_data = self.body.block(b);
            for succ in successor_blocks(&block_data.terminator.kind) {
                queue.push(succ);
            }
        }
        false
    }

    // ===== Phase 3: 计算 errors =====

    /// 检查引用逃逸 — 遍历所有 `Return` terminator，检查是否有
    /// loan 在 return 点活跃，且其被引用的 place 来自局部变量（非参数）。
    ///
    /// 规则：返回的引用只能来自函数参数，不能来自局部变量。
    /// 检查的是 borrow.place（被借用的地方），不是 borrow.origin
    /// （存引用的变量）— 因为 origin 可能是临时变量，但被借用的
    /// 地方才是真正的数据来源。
    fn check_escaped_references(&self) -> BorrowResult {
        let mut errors = Vec::new();

        for (block_idx, block_data) in self.body.blocks.iter().enumerate() {
            let block_id = BasicBlock(block_idx as u32);
            let point = Point {
                block: block_id,
                stmt: block_data.statements.len(),
            };

            if !matches!(block_data.terminator.kind, TerminatorKind::Return) {
                continue;
            }

            for borrow in self.borrows.iter() {
                if !self.is_loan_live_at(borrow.id, point) {
                    continue;
                }
                eprintln!(
                    "DEBUG escape: borrow {:?} place={:?} origin={:?} is_live at return, checking origin liveness",
                    borrow.id, borrow.place, borrow.origin
                );
                eprintln!(
                    "DEBUG: arg_count={}, local={} is_param={}",
                    self.body.arg_count,
                    borrow.place.local.0,
                    borrow.place.local.0 as usize <= self.body.arg_count
                );

                // 被借用的 place 的 local — 数据的真正来源。
                let local = borrow.place.local;

                if local.0 == 0 {
                    continue; // return place — 不是引用逃逸
                }

                let is_param = local.0 as usize <= self.body.arg_count;
                if is_param {
                    continue; // 参数的引用可以逃逸
                }

                errors.push(BorrowError::EscapedReference {
                    local,
                    span: bs_ast::span::Span::zero(),
                });
            }
        }

        errors
    }

    fn compute_errors(&self) -> BorrowResult {
        let mut errors = Vec::new();

        for access in &self.facts.accesses {
            // 对每个访问，检查是否与活跃 loan 冲突
            for borrow in self.borrows.iter() {
                // 通过 *r 的访问不与 r 自身的 loan 冲突
                // （*r = 10 是 &mut x 授权的写入，不是冲突）
                if let Some(ref_local) = access.via_ref
                    && borrow.origin == Origin::Var(ref_local)
                {
                    continue;
                }

                // loan 必须在 access 之前创建（不能与自己冲突）
                if let Some(&(_, issue_point)) = self
                    .facts
                    .loan_issued_at
                    .iter()
                    .find(|(l, _)| *l == borrow.id)
                    && issue_point == access.point
                    && access.new_loan == Some(borrow.id)
                {
                    continue; // 自己创建自己，跳过
                }

                // place 不重叠则无冲突
                if !borrow.place.overlaps(&access.place) {
                    continue;
                }

                // loan 必须在 access point 活跃
                if !self.is_loan_live_at(borrow.id, access.point) {
                    continue;
                }

                // 冲突矩阵判断
                let existing_exclusive = borrow.kind == BorrowKind::Mutable;
                if !access.kind.is_exclusive() && !existing_exclusive {
                    continue; // 共享 + 共享 → OK
                }

                let span = bs_ast::span::Span::zero();
                let error = match (borrow.kind, access.kind) {
                    (BorrowKind::Mutable, AccessKind::MutBorrow) => {
                        BorrowError::MultipleMutBorrows {
                            place: access.place.clone(),
                            span,
                            existing: borrow.clone(),
                        }
                    }
                    (BorrowKind::Mutable, AccessKind::SharedBorrow)
                    | (BorrowKind::Mutable, AccessKind::Read) => BorrowError::MutImmutConflict {
                        place: access.place.clone(),
                        span,
                        existing: borrow.clone(),
                    },
                    (BorrowKind::Mutable, AccessKind::Write)
                    | (BorrowKind::Mutable, AccessKind::Move) => BorrowError::MoveWhileBorrowed {
                        place: access.place.clone(),
                        span,
                        borrow: borrow.clone(),
                    },
                    (BorrowKind::Shared, AccessKind::MutBorrow)
                    | (BorrowKind::Shared, AccessKind::Write)
                    | (BorrowKind::Shared, AccessKind::Move) => BorrowError::MutImmutConflict {
                        place: access.place.clone(),
                        span,
                        existing: borrow.clone(),
                    },
                    (BorrowKind::Shared, AccessKind::SharedBorrow)
                    | (BorrowKind::Shared, AccessKind::Read) => {
                        continue; // 共享 + 共享 → OK
                    }
                };
                errors.push(error);
            }
        }

        // 去重 — 同一个 (loan, point) 对可能产生重复错误
        errors.dedup_by(|a, b| std::mem::discriminant(a) == std::mem::discriminant(b));

        errors
    }
}

// ===== 辅助函数 =====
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
