# Borrow Checker 设计

> 基于 **Polonius**（rustc 下一代借用检查器）的 alias-based 模型，
> 适配 BevyScript 的约束：单线程、无生命周期参数、借用不跨系统执行、无 `Drop` trait。
>
> 参考：
> - [Polonius 文档](https://rust-lang.github.io/polonius/)
> - [An alias-based formulation of the borrow checker](http://smallcultfollowing.com/babysteps/blog/2018/04/27/an-alias-based-formulation-of-the-borrow-checker/)
> - rustc 测试用例：`tests/ui/borrowck/`、`tests/ui/nll/`、`tests/ui/moves/`

## 核心模型

借用检查的核心公式只有一条（Polonius Rule 8）：

```text
errors(Loan, Point) :-
    loan_invalidated_at(Loan, Point),
    loan_live_at(Loan, Point).
```

即：**当一个仍然活跃的 loan 被无效化时，产生错误。**

`loan_live_at` 要求两个条件同时满足：
1. **loan 在作用域内**（已创建、未被 kill）— 前向分析
2. **origin 活跃**（变量将来会被使用）— 后向 NLL 分析

关键：**liveness-filtered propagation** — loan 不会传播到其 origin 已死的后继点。
这是 NLL 的核心，使得重赋值场景能正确处理。

## 1. 设计约束

| 约束 | 简化效果 |
|---|---|
| 单线程 | 无 `Send`/`Sync` 检查 |
| 无生命周期参数 | 不需要 region inference，借用生命周期 = block scope |
| 借用不跨系统执行 | 不需要跨函数 borrow tracking |
| 无 `Drop` trait | 不需要 drop check（T6 跳过） |
| 无闭包 | 不需要 upvar capture tracking |

## 2. 核心概念

### 2.1 Place

借用追踪的基本单位是 **place**——一个指向内存位置的路径。

```
Place ::= Local
        | Place . field
        | Place . index    // 元组索引 .0 .1
        | * Place           // 解引用
```

示例：
- `x` — local `x`
- `x.field` — `x` 的 `field` 字段
- `x.0` — `x` 的第 0 个元组元素
- `*r` — `r` 解引用后指向的 place

### 2.2 Place 重叠

两个 place **重叠** 当且仅当其中一个是另一个的前缀（或两者相同）。

```
x.f 和 x.f     → 重叠（相同）
x.f 和 x.g     → 不重叠（不同字段）
x.f 和 x       → 重叠（x.f 是 x 的子 place）
x.f.g 和 x.f   → 重叠（x.f.g 是 x.f 的子 place）
x.f.g 和 x.g   → 不重叠
*r 和 *r       → 重叠
```

实现：place 表示为路径段列表 `[Local, Field("f"), Index(0)]`，两个 place 重叠当且仅当一个的路径段是另一个的前缀。

### 2.3 BorrowState

每个 local 在每个程序点有一个状态：

```rust
enum BorrowState {
    /// 未借用，可自由使用
    Owned,
    /// 有 N 个共享借用 (&T) 活跃
    Shared(Vec<BorrowId>),
    /// 有 1 个可变借用 (&mut T) 活跃
    MutBorrowed(BorrowId),
    /// 整体被 move 消耗
    Moved,
    /// 部分字段被 move — 不可整体使用
    PartiallyMoved(HashSet<Field>),
    /// 未初始化
    Uninitialized,
}
```

注意：`Shared` 和 `MutBorrowed` 是针对 local 的顶层状态。对于字段级借用，需要追踪到 place 粒度。

### 2.4 Borrow 记录

```rust
struct Borrow {
    id: BorrowId,
    /// 被借用的 place
    place: Place,
    /// 共享 (&) 还是可变 (&mut)
    kind: BorrowKind,
    /// 创建点（语句索引）
    created_at: StmtId,
    /// 最后一次使用点（NLL 分析结果）
    last_use: StmtId,
}
```

## 3. 控制流图（CFG）

### 3.1 CFG 结构

borrow checker 需要控制流信息来做 NLL 和初始化分析。

```rust
struct BasicBlock {
    id: BlockId,
    /// 语句列表（AST 节点引用）
    stmts: Vec<StmtId>,
    /// 后继块
    successors: Vec<BlockId>,
    /// 前驱块
    predecessors: Vec<BlockId>,
}

struct CFG {
    blocks: Vec<BasicBlock>,
    /// 入口块
    entry: BlockId,
}
```

### 3.2 CFG 构建

从 AST block 构造 CFG，参考 rustc 的 `ThirBuilder`：

- 顺序语句 → 串联块
- `if`/`else` → 条件块 → 两个分支块 → 汇合块
- `while` → 条件块 → 循环体块 → 回边到条件块
- `for` → 初始化 → 条件块 → 循环体块（含 `next()` 调用）→ 回边
- `loop` → 循环体块 → 回边到自身
- `break n` → 跳转到循环出口块
- `continue` → 跳转到循环头块
- `return` → 跳转到函数出口块
- `match` → scrutinee 块 → 每个 arm 一个分支块 → 汇合块

CFG 构造是独立的 pass，输出给后续数据流分析使用。

### 3.3 数据流分析框架

参考 rustc 的 `dataflow` 框架，实现前向和后向数据流：

```rust
/// 数据流分析 trait
trait Analysis {
    type Domain: Clone;
    /// 初始状态（entry 块的初始值）
    fn initial(&self) -> Self::Domain;
    /// 语句转移函数
    fn apply_stmt(&self, state: &mut Self::Domain, stmt: &StmtId);
    /// meet 操作（合并多个前驱的状态）
    fn meet(&self, a: &mut Self::Domain, b: &Self::Domain);
}
```

前向分析（初始化/move 状态）：
- 从 entry 块开始，按后继传播
- meet 操作 = 取所有前驱的交集（`Initialized & Uninitialized = MaybeInitialized`）
- fixpoint 迭代直到状态不再变化

后向分析（NLL last-use）：
- 从所有出口块开始，按前驱传播
- meet 操作 = 取所有后继的并集（活跃变量的并集）
- fixpoint 迭代直到状态不再变化

## 4. 数据流分析

### 4.1 前向分析：初始化 + Move 状态

扫描函数体，对每个 local 维护状态：

```
状态转移：
  let x = expr;           → x: Owned (initialized)
  let x: T;               → x: Uninitialized
  x = expr;               → x: Owned (re-initialized)
  let y = x;              → x: Moved (如果非 Copy) / x: Owned (如果 Copy)
  let y = x.f;            → x: PartiallyMoved({f}) (如果非 Copy)
  *r = expr;              → 需要 r: &mut T，写入 r 指向的 place
  x.f = expr;             → 需要 x 可写（mut 或 &mut），更新 x.f
```

### 4.2 NLL：借用过期

**核心思路**：借用从创建点到**最后一次使用**活跃。之后自动过期。

参考 rustc 的 NLL 实现——用后向数据流分析计算每个借用的活跃区间：

```
let mut x = 5;
let y = &x;           // 借用创建：x: Shared
// x 在此处被借用，但 y 未被使用
x = 10;               // OK：借用已过期（y 的最后使用在上面的语句）
```

vs.

```
let mut x = 5;
let y = &x;           // 借用创建：x: Shared
x = 10;               // ERROR：y 仍被使用
print(y);             // y 的最后使用在这里 → 借用仍活跃
```

**实现方式**（基于 CFG 后向数据流）：
1. 构造 CFG
2. 后向数据流分析：计算每个程序点的 "活跃借用集合"（live borrow analysis）
3. 借用活跃区间 = 从创建点到最后一次使用的所有 CFG 路径
4. 在每个借用创建/修改/move 点，检查活跃借用冲突

### 4.3 Place 追踪

对于字段级借用（`&mut x.f`），需要追踪 place 而非 local：

```rust
/// 借用追踪表：place → 活跃借用列表
struct BorrowTable {
    /// 所有已创建的借用
    borrows: Vec<Borrow>,
    /// 当前活跃的借用 ID 集合（按 place 索引）
    active: HashMap<Place, Vec<BorrowId>>,
}
```

## 5. 检查规则

### R1: 唯一 `&mut`

创建 `&mut place` 时，检查 `place` 上是否已有任何活跃借用（`&` 或 `&mut`）。

```rust
fn check_mut_borrow(&self, place: &Place) -> Result<()> {
    for (p, borrows) in &self.active {
        if p.overlaps(place) {
            for borrow_id in borrows {
                let borrow = &self.borrows[*borrow_id];
                return Err(BorrowError::MultipleMutBorrows {
                    place: place.clone(),
                    existing: borrow.clone(),
                });
            }
        }
    }
    Ok(())
}
```

### R2: `&mut` 排斥 `&`

创建 `&place` 时，检查 `place` 上是否已有 `&mut` 借用。
创建 `&mut place` 时，检查是否有任何借用（R1 覆盖）。

### R3: 字段不相交借用

`&mut x.f` 和 `&mut x.g` 不重叠——通过 `Place::overlaps` 判断。

### R4: 使用 moved 值

访问 `place` 时，检查 `place`（或其任一前缀）是否被 moved。

```rust
fn check_use(&self, place: &Place) -> Result<()> {
    // 检查 place 本身和所有前缀是否被 moved
    let mut current = place.clone();
    loop {
        if self.is_moved(&current) {
            return Err(BorrowError::UseOfMovedValue { ... });
        }
        if !current.pop() { break; }
    }
    Ok(())
}
```

### R5: 借用期间不可 move

move `place` 时，检查 `place`（或其任一前缀/子 place）是否有活跃借用。

### R6: 初始化检查

访问 `place` 时，检查其是否已初始化。前向数据流分析。

### R7: `mut` 绑定检查

赋值 `x = expr` 时，检查 `x` 是否声明为 `mut`（除非是首次初始化 `let x = expr` 或 `let mut x = expr`）。

### R8: 不可通过 `&` 写入

`*r = expr` 或 `r.field = expr` 时，检查 `r` 的类型是 `&mut T` 还是 `&T`。

### R9: `mut` 根可改子字段

`x.f = expr` 时，检查 `x` 是 `mut` 绑定或 `&mut T` 引用。

### R10: NLL 借用过期

借用活跃区间 = `[created_at, last_use]`。在此区间外，不冲突。

### R11: 循环回边

循环体内的借用如果在回边时仍活跃，则在整个循环期间活跃。

**实现**：CFG 的后向数据流自然处理回边——后继块包含循环头块时，活跃借用会传播回循环头。fixpoint 迭代保证正确性。

### R12: 借用不可超过来源作用域

借用变量的最后使用必须在被借用的 local 的作用域内。

### R13: 控制流初始化

`if`/`while`/`for` 的分支可能不执行。初始化状态需要考虑控制流：

```rust
// 如果 if 和 else 都初始化了 x，则在 if 之后 x 已初始化
if cond { x = 1; } else { x = 2; }
// x 已初始化
```

**实现**：前向数据流分析，meet 操作取前驱状态的交集。CFG 的分支/汇合自然处理这种情况。

### R14: 参数求值顺序

调用 `f(arg1, arg2)` 时，按从左到右求值。`arg1` 的借用持续到调用结束。

### R15: match 保护

match 的 scrutinee 在 arm 选择期间被借用。arm body 中的修改 scrutinee 会冲突。

**简化**：match 的 scrutinee 在整个 match 表达式期间被共享借用。

## 6. 实现计划

### Phase 1: CFG 构造

- `BasicBlock` / `CFG` 数据结构
- 从 AST block 构造 CFG（if/while/for/loop/break/continue/return/match）
- CFG 可视化（调试用）

### Phase 2: 前向数据流 — 初始化 + Move 状态

- `Analysis` trait + fixpoint 迭代器
- 初始化分析（R6、R13）
- Move 追踪（R4、R5）

### Phase 3: 后向数据流 — NLL

- 活跃借用分析（live borrow analysis）
- 借用创建/过期检查（R10、R11、R12）

### Phase 4: 借用规则检查

- R1: 唯一 `&mut`
- R2: `&mut` 排斥 `&`
- R3: 字段不相交借用
- R8: 不可通过 `&` 写入

### Phase 5: 可写性检查

- R7: `mut` 绑定
- R9: `mut` 根子字段
- R14: 参数求值顺序
- R15: match 保护

## 7. 错误报告

每个 borrow 错误应报告：
- 错误位置（span）
- 冲突的借用位置（span）
- 错误描述
- 修复建议

```rust
enum BorrowError {
    /// E0499: 不能同时有两个 &mut
    MultipleMutBorrows { place: Place, existing: Borrow },
    /// E0502: &mut 和 & 冲突
    MutImmutConflict { place: Place, existing: Borrow },
    /// E0382: 使用了 moved 值
    UseOfMovedValue { place: Place, moved_at: Span },
    /// E0505: 借用期间 move
    MoveWhileBorrowed { place: Place, borrow: Borrow },
    /// E0384: 不可变绑定赋值
    AssignToImmutable { binding: String },
    /// E0594: 通过 & 写入
    WriteThroughSharedRef { place: Place },
    /// E0381: 使用未初始化值
    UseOfUninitialized { binding: String },
}
```

## 8. 与类型检查器的关系

borrow checker 在类型检查器之后运行：

```
源码 → AST → 名称解析 → 类型检查 → borrow check → 字节码
```

borrow checker 使用类型检查器的输出：
- `TypeMap` 中的 `Ty` 信息（判断 `&T` vs `&mut T`、Copy vs Clone）
- `struct_fields`（判断字段是否为 Copy 类型）

borrow checker 不修改类型信息，只检查并报告错误。
