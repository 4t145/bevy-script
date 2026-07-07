# MIR Borrow Checker 设计（基于 Polonius 简化版）

> 基于 Polonius 的规则定义，用手写数据流分析实现（而非 Datalog）。
> 去掉了生命周期传播（因为有 GC/arena）。

## 1. 架构概览

```
MIR Body (typed)
  │
  │  Pass 1: Facts 收集
  │  遍历每个 BasicBlock 的 Statement + Terminator
  │  提取：loan_issued_at, accesses, loan_killed_at, var_used_at
  │
  ▼
Facts
  │
  │  Pass 2: 后向 NLL 活跃性分析
  │  从 CFG exit 反向传播
  │  计算：每个 Local 在每个 point 之后是否还会被使用
  │
  ▼
LivenessMap (block_id, stmt_index → LiveSet)
  │
  │  Pass 3: 前向 loan scope + 冲突检查
  │  遍历每个 BasicBlock 的 Statement + Terminator
  │  维护：当前活跃的 loan 集合
  │  对每个访问检查：是否与活跃 loan 冲突
  │  NLL 过滤：loan 的 origin 死了则移出 scope
  │
  ▼
BorrowResult (Vec<BorrowError>)
```

## 2. 核心概念映射

### 2.1 Polonius 概念 → MIR 实现

| Polonius | MIR 来源 | 说明 |
|---|---|---|
| `loan_issued_at` | `StatementKind::Assign(_, Rvalue::Ref(kind, place))` | 借用创建点 |
| `loan_invalidated_at` | Write: `Assign(target, _)` where target overlaps borrowed place | 写被借路径 |
| `loan_invalidated_at` | Move: `Operand::Move(place)` where place overlaps borrowed place | 移动被借路径 |
| `loan_invalidated_at` | Ref: `Rvalue::Ref(kind, place)` where place conflicts with existing loan | 新借用与已有 loan 冲突 |
| `loan_killed_at` | `Assign(target, _)` where target is prefix of borrowed place | 被借路径被完全覆写 |
| `loan_live_at` | `LivenessMap`: origin (Local) is live after this point | NLL 活跃性 |
| `errors` | `invalidated ∧ live` | 核心公式 |

### 2.2 Origin

```rust
/// 借用的归属 — loan 附加到哪个变量上。
enum Origin {
    /// `let r = &x;` — r 是 origin
    /// origin 活跃性 = r 的 NLL 活跃性
    Var(Local),
    /// `foo(&x)` — 临时借用，不存储到变量
    /// 活跃性 = 仅在当前表达式内
    Temporary(u32),
}
```

- `Origin::Var(r)` 活跃 ⟺ `r` 在 point 之后被使用（NLL）
- `Origin::Temporary(_)` 不跨语句传播 — 临时借用在语句结束后就死了

### 2.3 冲突矩阵

| 新访问 ↓ \ 已有 loan → | `&` (Shared) | `&mut` (Mutable) |
|---|---|---|
| `&` (SharedBorrow) | OK | **冲突** |
| `&mut` (MutBorrow) | **冲突** | **冲突** |
| Read (Copy/Move of unrelated) | OK | **冲突** |
| Write (Assign to place) | **冲突** | **冲突** |
| Move (Operand::Move) | **冲突** | **冲突** |

判断逻辑：
- 共享访问（`&`, Read）只与 `&mut` loan 冲突
- 独占访问（`&mut`, Write, Move）与任何 loan 冲突

### 2.4 Place 重叠判断

```rust
/// 两个 place 是否重叠 — 一个是另一个的前缀（或相等）
impl Place {
    fn overlaps(&self, other: &Place) -> bool {
        // local 不同 → 不重叠
        // projection 前缀相同 → 重叠
        // x.f 和 x.f.g 重叠（x.f 是 x.f.g 的前缀）
        // x.f 和 x.g 不重叠（不同字段）
    }
}
```

**Disjoint field borrows**：`&mut x.a` 和 `&mut x.b` 不冲突，因为
`x.a` 和 `x.b` 的 projection 在 Field 处分叉。

## 3. 数据结构

### 3.1 Borrow / BorrowTable

```rust
/// 一个借用记录。
struct Borrow {
    id: BorrowId,
    /// 被借的 place
    place: Place,
    /// 共享/可变
    kind: BorrowKind,
    /// 归属的 origin
    origin: Origin,
    /// 创建点
    created_at: Point,
    /// 源 span — 诊断用
    span: Span,
}

/// 所有借用的表。
struct BorrowTable {
    borrows: Vec<Borrow>,
}
```

### 3.2 Point

```rust
/// MIR 中的一个程序点 — (block, statement_index)
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Point {
    block: BasicBlock,
    /// 语句索引。等于 statements.len() 时指向 terminator
    stmt: usize,
}
```

### 3.3 Facts

```rust
/// Pass 1 收集的输入关系。
struct Facts {
    /// 借用创建点
    loan_issued_at: Vec<(Origin, BorrowId, Point)>,
    /// 访问（读/写/移动）— 用于计算 invalidated
    accesses: Vec<Access>,
    /// 变量使用点 — 用于 NLL 活跃性
    var_used_at: Vec<(Local, Point)>,
}

struct Access {
    place: Place,
    kind: AccessKind,
    point: Point,
    span: Span,
}

enum AccessKind {
    Read,   // Copy/Use — 共享访问
    Write,  // Assign target — 独占访问，且 kills loans
    Move,   // Operand::Move — 独占访问
}
```

### 3.4 LivenessMap

```rust
/// 后向 NLL 分析结果。
/// 对每个 point，记录在该 point 之后哪些 Local 还会被使用。
struct LivenessMap {
    /// block_entry[i] = 进入 block i 时的活跃 Local 集合
    block_entry: Vec<HashSet<Local>>,
    /// block_exit[i] = 离开 block i 时的活跃 Local 集合
    block_exit: Vec<HashSet<Local>>,
}
```

### 3.5 BorrowError

```rust
enum BorrowError {
    /// 两个 &mut 同一 place
    MultipleMutBorrows { place: Place, span: Span, existing: Borrow },
    /// &mut 和 & 冲突
    MutImmutConflict { place: Place, span: Span, existing: Borrow },
    /// 写/移动被借用的 place
    MoveWhileBorrowed { place: Place, span: Span, borrow: Borrow },
    /// 使用已移动的值（非 Copy 类型）
    UseOfMovedValue { place: Place, span: Span },
    /// 赋值给不可变 binding
    AssignToImmutable { local: Local, span: Span },
    /// 通过 &T 写入
    WriteThroughSharedRef { place: Place, span: Span },
}
```

## 4. Pass 1: Facts 收集

遍历 MIR Body 的每个 block 的 statements + terminator：

```text
for each block B:
    for each statement S at index I in B:
        point = (B, I)
        match S.kind:
            Assign(target, Rvalue::Ref(kind, place)):
                // 借用创建
                origin = determine_origin(target)  // target 的 local
                loan = borrow_table.register(place, kind, origin, point)
                facts.loan_issued_at.push(origin, loan, point)
                // 借用本身也是对 place 的访问
                facts.accesses.push(place, kind_to_access(kind), point)

            Assign(target, Rvalue::Use(operand)):
                // target 是写
                facts.accesses.push(target, Write, point)
                // operand 是读
                for place in operand_places(operand):
                    facts.accesses.push(place, Read, point)
                    facts.var_used_at.push(place.local, point)

            Assign(target, Rvalue::BinaryOp(_, (a, b))):
                facts.accesses.push(target, Write, point)
                for place in operand_places(a) ++ operand_places(b):
                    facts.accesses.push(place, Read, point)
                    facts.var_used_at.push(place.local, point)

            // ... 其他 Rvalue 类似

            StorageLive(_) | StorageDead(_) | Nop:
                // 无借用相关操作

    // terminator at index = statements.len()
    point = (B, statements.len())
    match terminator.kind:
        Call { func, args, destination, .. }:
            // destination 是写，func/args 是读
            ...
        SwitchInt { discr, .. }:
            // discr 是读
            ...
        Return | Break | Continue | Abort | Unreachable:
            // 无访问
```

### Origin 确定

```rust
fn determine_origin(target: Place) -> Origin {
    // `let r = &x;` → target = Place { local: r, projection: [] }
    // → Origin::Var(r)
    //
    // `foo(&x)` → target 是临时变量
    // → Origin::Temporary(n)
    if target.projection.is_empty() {
        Origin::Var(target.local)
    } else {
        // 写到字段上的借用结果 — 临时
        Origin::Temporary(next_temp())
    }
}
```

## 5. Pass 2: 后向 NLL 活跃性

```text
// 后向数据流 — 从 CFG exit 反向传播

block_exit[exit_blocks] = {} (空集 — 函数出口没有变量活跃)

fixpoint:
    for each block B (逆序):
        // block_entry[B] = successor 的 block_exit 的并集
        //               - 在 B 中被 StorageDead 的变量
        block_entry[B] = union(block_exit[S] for S in successors(B))
                         - { local | StorageDead(local) in B }

        // block_exit[B] = block_entry[B] 的前驱
        //               + 在 B 中被使用的变量
        //               - 在 B 中被 StorageDead 的变量
        // 逆序遍历 B 的语句：
        live = block_entry[B].clone()
        for stmt in reverse(B.statements):
            match stmt:
                Assign(target, rvalue):
                    // target 不再活跃（被覆写）
                    live.remove(target.local)
                    // rvalue 中使用的变量现在活跃
                    for local in rvalue_used_locals(rvalue):
                        live.insert(local)
                StorageDead(local):
                    live.remove(local)
                _ => {}
        block_exit[B] = live

until no change
```

**关键**：`var_used_at` 不需要单独收集 — NLL 分析直接在 MIR 上做，
因为 MIR 的 `Operand::Copy(place)` / `Operand::Move(place)` 就显式地
告诉我们哪个 local 被使用了。

## 6. Pass 3: 前向 loan scope + 冲突检查

```text
// 前向数据流 — 从 entry block 正向传播 loan scope

block_in[entry] = {} (空集 — 入口没有活跃 loan)

fixpoint:
    for each block B:
        // block_in[B] = union(block_out[P] for P in predecessors(B))
        //               filtered by NLL liveness
        //               (loan 的 origin 在 B 入口不活跃则不传播)
        in_scope = {}
        for P in predecessors(B):
            for loan in block_out[P]:
                if is_origin_live_at(loan, B.entry_point):
                    in_scope.insert(loan)
        block_in[B] = in_scope

        // 遍历 B 的语句，检查冲突
        scope = in_scope.clone()
        for (i, stmt) in enumerate(B.statements):
            point = (B, i)
            check_conflicts(stmt, scope, point)
            // 更新 scope：加入新 loan，移除 killed loan
            update_scope(stmt, scope, point)
            // NLL 过滤：移除 origin 已死的 loan
            expire_dead_loans(scope, liveness_after(point))

        // 检查 terminator
        check_terminator(B.terminator, scope, (B, statements.len()))

        block_out[B] = scope

until no change
```

### 冲突检查

```text
fn check_conflicts(stmt, scope, point):
    for each access in stmt.accesses:
        for loan in scope:
            if access.place.overlaps(loan.place):
                if conflicts(access.kind, loan.kind):
                    error = make_error(access, loan)
                    errors.push(error)
```

### Scope 更新

```text
fn update_scope(stmt, scope, point):
    match stmt:
        Assign(target, Rvalue::Ref(kind, borrowed_place)):
            // 新借用创建 — 已在 check_conflicts 中检查
            // 加入 scope
            loan_id = pop_loan_id(point)
            scope.insert(loan_id)

        Assign(target, _):
            // target 被覆写 — kill loans whose place has target as prefix
            for loan in scope:
                if target.is_prefix_of(loan.place):
                    scope.remove(loan)
```

### NLL 过滤

```text
fn expire_dead_loans(scope, liveness_after):
    scope.retain(|loan| {
        let origin = borrow_table.get(loan).origin
        match origin:
            Origin::Var(local) => liveness_after.contains(local)
            Origin::Temporary(_) => false  // 临时借用不跨语句
    })
```

## 7. 文件组织

```
crates/bs-types/src/mir/
  borrow/
    mod.rs          — 模块根
    borrow_table.rs — Borrow, BorrowTable, BorrowId, Origin
    facts.rs        — Facts, Access, AccessKind, FactCollector
    liveness.rs     — LivenessMap, NllAnalysis (后向数据流)
    checker.rs      — BorrowChecker (前向 scope + 冲突检查)
    error.rs        — BorrowError, BorrowResult
    tests.rs        — 白箱测试
```

## 8. 与旧 cfg/ borrow checker 的差异

| 维度 | 旧 cfg/ | 新 mir/borrow/ |
|---|---|---|
| Place 来源 | `expr_to_place` 手写 | MIR 直接提供 |
| 临时值追踪 | `loan_index` hack | MIR 有显式 Local |
| Point 粒度 | AST statement | MIR statement (含 terminator) |
| 借用创建点 | `&expr` 在 AST 中 | `Rvalue::Ref` 在 MIR 中 |
| Kill 检测 | `expr_to_place` + prefix 判断 | `Place::is_prefix_of` |
| 活跃性 | `cfg/backward.rs` | `mir/borrow/liveness.rs` (逻辑相同) |
| 代码量 | ~1500 行 (6 文件) | 预计 ~800 行 (5 文件) |
