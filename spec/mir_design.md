# BevyScript MIR 设计

> 基于 rustc MIR 的简化版本，适配 BevyScript 约束：
> 无泛型、无生命周期参数、无 Drop、无 unsafe、无 panic/unwind。

## 1. 为什么需要 MIR

当前借用检查器运行在 "伪 MIR" 上 — 一个从 AST 构建的 CFG，其基本块包含的是
指向 AST 节点的引用（`&Stmt` / `&Expr`），而非真正的 MIR 语句。

这导致：
- **Place 提取是手写的** — `expr_to_place` / `collect_reads` 在重新实现
  MIR lowering 应该直接产出的东西，容易遗漏边界情况
- **临时值追踪不精确** — `foo(bar(&x))` 中嵌套的临时借用，AST 层面是一个
  表达式树，没有显式的临时变量来挂 origin
- **Point 粒度不对** — Polonius 的 Point 是 MIR statement 级别，我们的是
  AST statement 级别，同一个表达式内的多个借用挤在同一个 point

## 2. 设计约束与 rustc 的差异

| rustc | BevyScript | 简化效果 |
|---|---|---|
| `'tcx` 生命周期贯穿所有结构 | 无生命周期参数 | MIR 结构不持有引用，使用 `DefId` 索引 |
| `Region` / `BorrowKind` 复杂 | `&T` / `&mut T` 两种 | `BorrowKind` 只有 `Shared` / `Mutable` |
| `Drop` / unwind / cleanup | 无 Drop / 无 panic | 无 `Drop` terminator、无 `is_cleanup` |
| 泛型 / monomorphization | 无泛型 | 无 `Substs` / 无泛型参数 |
| `unsafe` / raw pointer | 无 unsafe | 无 `RawPtr` rvalue |
| Trait 方法调用 = 函数调用 | 鸭子类型方法调用 | 方法调用直接 lowering 为 `Call` |
| `StorageLive` / `StorageDead` | 有（用于初始化分析） | 保留 |
| `FakeRead` / `PlaceMention` | 无模式匹配中的 move 绑定复杂场景 | 暂不保留，按需添加 |

## 3. MIR 数据结构

### 3.1 `Body` — 函数体

```rust
/// 一个函数的 MIR 表示。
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
```

### 3.2 `BasicBlockData` — 基本块

```rust
pub struct BasicBlockData {
    /// 语句列表，顺序执行，每个语句有一个后继。
    pub statements: Vec<Statement>,
    /// 终止器 — 块末尾的控制流指令。
    pub terminator: Terminator,
}
```

### 3.3 `Local` / `LocalDecl` — 局部变量

```rust
/// 局部变量 ID。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Local(pub u32);

/// 返回值的 Local。
pub const RETURN_PLACE: Local = Local(0);

#[derive(Debug, Clone)]
pub struct LocalDecl {
    /// 变量名（临时变量为 `_0`, `_1` 等）。
    pub name: String,
    /// 变量类型 — lowering 时为 `Unknown`，类型检查后填充。
    pub ty: Ty,
    /// 是否为 `let mut` 绑定的变量。
    pub mutable: bool,
    /// 是否为函数参数。
    pub is_param: bool,
    /// 源 span — 用于诊断。
    pub span: Span,
}
```

### 3.4 `Statement` — 语句

```rust
pub struct Statement {
    pub source_info: SourceInfo,
    pub kind: StatementKind,
}

pub enum StatementKind {
    /// `place = rvalue` — 赋值。
    Assign(Box<(Place, Rvalue)>),
    /// 标记局部变量开始存活（栈分配）。
    StorageLive(Local),
    /// 标记局部变量结束存活（栈释放）。
    StorageDead(Local),
    /// Nop — 用于 pass 期间删除语句而不影响索引。
    Nop,
}
```

**与 rustc 的差异**：去掉了 `FakeRead`、`SetDiscriminant`、`AscribeUserType`、
`Coverage`、`Intrinsic`、`ConstEvalCounter`、`PlaceMention` — 这些要么与
BevyScript 无关（coverage/intrinsic），要么暂时不需要（fake read 用于
pattern binding 的精确借用，后续按需添加）。

### 3.5 `Rvalue` — 赋值右侧

```rust
pub enum Rvalue {
    /// `place` — 直接使用一个 place 的值（Copy 或 Move）。
    Use(Operand),
    /// `&place` 或 `&mut place` — 创建引用。
    Ref(BorrowKind, Place),
    /// `a + b`、`a && b` 等。
    BinaryOp(BinOp, Box<(Operand, Operand)>),
    /// `!x`、`-x`。
    UnaryOp(UnOp, Operand),
    /// `expr as Ty` — 类型转换。
    Cast(Operand, Ty),
    /// `(a, b, c)` — 元组构造。
    Aggregate(AggregateKind, Vec<Operand>),
    /// `Type { field: val, ... }` — 结构体构造。
    StructLit(DefId, Vec<(Ident, Operand)>),
}

pub enum AggregateKind {
    Tuple,
    Vec,
    Map,
}
```

**与 rustc 的差异**：
- 去掉了 `Repeat`（`[x; N]`）— BevyScript 用 `vec!(x; N)` 宏
- 去掉了 `ThreadLocalRef`、`RawPtr`、`Discriminant`、`CopyForDeref`
- `Ref` 去掉了 `Region` 参数 — 无生命周期
- `Aggregate` 合并了 `Vec`/`Map` collection literal
- 新增 `StructLit` — rustc 把结构体字面量也 lowering 为 `Aggregate`，但
  BevyScript 的结构体字段是命名的，显式 `StructLit` 更清晰

### 3.6 `Operand` — 操作数

```rust
pub enum Operand {
    /// 从 place 拷贝（Copy 类型）。
    Copy(Place),
    /// 从 place 移动（非 Copy 类型）。
    Move(Place),
    /// 常量字面量。
    Constant(Literal),
}
```

**与 rustc 的差异**：去掉了 `RuntimeChecks`。`Constant` 直接用 AST 的
`Literal` 类型，不引入 `ConstOperand` 的复杂结构。

### 3.7 `Place` — 内存位置

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: Local,
    pub projection: Vec<ProjectionElem>,
}

pub enum ProjectionElem {
    /// `*r` — 解引用
    Deref,
    /// `.field` — 结构体字段
    Field(Ident),
    /// `.0` / `.1` — 元组索引
    TupleIndex(u32),
    /// `[local]` — 运行时索引（local 存储索引值）
    Index(Local),
}
```

**与 rustc 的差异**：
- 去掉了 `ConstantIndex`、`Subslice`（编译时已知的索引 — BevyScript 的
  pattern matching 暂不需要这些）
- 去掉了 `Downcast`（enum variant downcast — BevyScript 的 match 暂
  不需要 MIR 层面的 downcast）
- 去掉了 `OpaqueCast`、`UnwrapUnsafeBinder`
- `projection` 用 `Vec` 而非 `&'tcx List` — 无 arena，简化内存管理
- `Field` 用 `Ident`（字段名）而非 `FieldIdx`（数字索引）— BevyScript
  的结构体字段少，用名字更直观；后续可改为索引

### 3.8 `Terminator` — 终止器

```rust
pub struct Terminator {
    pub source_info: SourceInfo,
    pub kind: TerminatorKind,
}

pub enum TerminatorKind {
    /// 无条件跳转。
    Goto { target: BasicBlock },
    /// `if cond` / `match` — 按值分支。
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
    /// `target: None` 表示函数不会返回（如 `std::process::exit`）。
    Call {
        func: Operand,
        args: Vec<Operand>,
        destination: Place,
        target: Option<BasicBlock>,
    },
    /// 脚本异常终止 — 数组越界、unwrap 失败、显式 panic 等。
    /// 不做 unwind，不做 cleanup，直接中止脚本执行。
    Abort,
    /// `unreachable` — 不可达（目前不用，预留）。
    Unreachable,
}
```

**与 rustc 的差异**：
- 去掉了 `UnwindResume`、`UnwindTerminate`（无 unwind）
- 去掉了 `Drop`（无 Drop trait）
- 去掉了 `Assert`（overflow check — BevyScript 暂不做）
- 去掉了 `Yield`、`CoroutineDrop`、`FalseEdge`、`FalseUnwind`、
  `TailCall`、`InlineAsm`
- `Break` / `Continue` 显式带 target — rustc 用 `Option<BasicBlock>`
  表示 unwind，我们用它表示 break/continue 的跳转目标
- `SwitchInt` 去掉了 `unwind` 字段
- 新增 `Abort` — rustc 用 unwind 路径处理 panic，BevyScript 无 unwind，
  直接中止。运行时错误（越界、unwrap 失败）lowering 为 `Abort`

### 3.9 `SourceInfo` — 源信息

```rust
#[derive(Debug, Clone, Copy)]
pub struct SourceInfo {
    pub span: Span,
}
```

**与 rustc 的差异**：去掉了 `SourceScope`。BevyScript 不需要完整的词法
作用域追踪（用于 debuginfo 和 lint level），只保留 span。

### 3.10 `BorrowKind`

```rust
pub enum BorrowKind {
    Shared,
    Mutable,
}
```

### 3.11 `IndexVec`

```rust
/// 索引向量 — 用 newtype 索引而非 `usize`。
pub struct IndexVec<K, V> {
    pub raw: Vec<V>,
    _marker: PhantomData<K>,
}
```

## 4. Lowering 管道

用户选择的 **两步 lowering**：

```
AST (FnDecl)
  │
  │  名称解析（已有，bs-resolve）
  │  path → DefId
  │
  ▼
AST (resolved)
  │
  │  类型检查 + 推断（已有，bs-types::TypeChecker）
  │  - 推断每个表达式的 Ty
  │  - 方法解析：根据 receiver 类型和方法名查表
  │  - 泛型实例化：根据调用点类型参数确定具体类型
  │  - Copy/Move 判定：根据 Ty 确定
  │  - 结果存入 TypeMap
  │
  ▼
AST (typed) + TypeMap
  │
  │  MIR lowering（新）
  │  MirBuilder::build(fn_decl, type_map) → Body
  │  - 表达式拆解为临时变量 + Rvalue
  │  - if/while/for/match → SwitchInt + 基本块
  │  - break/continue → Break/Continue terminator
  │  - let binding → StorageLive + Assign
  │  - 函数调用 → Call terminator（func 已解析）
  │  - Operand::Copy/Move 已确定（根据 TypeMap）
  │  - LocalDecl::ty 已填充（根据 TypeMap）
  │
  ▼
Body (typed MIR) — 生来带类型
  │
  │  借用检查（迁移到 MIR）
  │  - Place/Operand/Rvalue 直接可用，无需 expr_to_place
  │  - Point = (BasicBlock, statement_index) 精确
  │  - 临时变量有显式 Local，origin 追踪精确
  │
  ▼
BorrowResult
```

### 为什么类型检查在 AST 上做

rustc 在 HIR 上做类型推断，MIR 生来带类型。我们也采用相同策略：

- **方法解析依赖 AST 结构** — `x.method(a, b)` 在 AST 中保留了方法名、
  turbofish、receiver，lowering 后这些信息丢失
- **泛型实例化需要源码上下文** — 类型参数绑定需要调用点的完整类型信息
- **Copy/Move 判定依赖类型** — lowering 时根据 TypeMap 直接生成正确的
  `Operand::Copy` 或 `Operand::Move`，不需要后续修正

**简化 vs rustc**：
- 无 HIR/THIR 中间层 — BevyScript 的 AST 足够简单，不需要额外 desugar
- 无 trait 求解 — 鸭子类型方法查找，直接 `(Type::def_id, method_name)` 查表

## 5. Lowering 规则

### 5.1 表达式 → Rvalue + 临时变量

每个复杂表达式 lowering 为一个临时变量赋值：

```
// AST
let x = a + b;

// MIR
StorageLive(x)
x = BinaryOp(Add, Copy(a), Copy(b))
```

### 5.2 嵌套表达式 → 多个临时变量

```
// AST
let x = foo(a + b, c);

// MIR
StorageLive(tmp1)
tmp1 = BinaryOp(Add, Copy(a), Copy(b))
StorageLive(tmp2)
tmp2 = Use(Copy(c))
StorageLive(x)
// Call terminator:
Call(func=foo, args=[tmp1, tmp2], destination=x, target=next)
```

### 5.3 `&expr` → `Ref` rvalue

```
// AST
let r = &x;

// MIR
StorageLive(r)
r = Ref(Shared, x)
```

### 5.4 if → SwitchInt

```
// AST
if cond { then } else { else_ }

// MIR
// bb0:
//   tmp = <lower cond>
//   SwitchInt(discr=tmp, targets=[(1, then_bb)], otherwise=else_bb)
// then_bb:
//   <lower then body>
//   Goto(join)
// else_bb:
//   <lower else body>
//   Goto(join)
// join:
//   ...
```

### 5.5 while → 循环

```
// AST
while cond { body }

// MIR
// bb_header:
//   tmp = <lower cond>
//   SwitchInt(discr=tmp, targets=[(1, body_bb)], otherwise=exit_bb)
// body_bb:
//   <lower body>
//   Goto(bb_header)
// exit_bb:
//   ...
```

### 5.6 break / continue

```
// break 跳到 loop 的 exit block
// continue 跳到 loop 的 header block
// 在 lowering 时，维护一个 loop scope stack
```

### 5.7 match → SwitchInt

```
// AST
match scrut { 1 => arm1, 2 => arm2, _ => arm3 }

// MIR
// bb0:
//   tmp = <lower scrut>
//   SwitchInt(discr=tmp, targets=[(1, arm1_bb), (2, arm2_bb)], otherwise=arm3_bb)
// arm1_bb: ... Goto(join)
// arm2_bb: ... Goto(join)
// arm3_bb: ... Goto(join)
// join:
```

### 5.8 函数调用 → Call terminator

```
// AST
foo(a, b)

// MIR
//   tmp_args = <lower args>
//   Call(func=foo, args=[tmp_a, tmp_b], destination=tmp_result, target=next)
// next:
//   ... (use tmp_result)
```

方法调用 `x.method(a, b)` lowering 为：
```
//   tmp_recv = <lower x>
//   tmp_args = <lower args>
//   Call(func=method, args=[tmp_recv, tmp_a, tmp_b], ...)
```

## 6. 文件组织

```
crates/bs-types/src/mir/
  mod.rs          — 模块根，re-exports
  body.rs         — Body, BasicBlockData, SourceInfo
  local.rs        — Local, LocalDecl, RETURN_PLACE
  place.rs        — Place, ProjectionElem
  rvalue.rs      — Rvalue, Operand, BorrowKind, BinOp, UnOp
  statement.rs   — Statement, StatementKind
  terminator.rs   — Terminator, TerminatorKind, BasicBlock
  lower.rs        — MirBuilder (CFG + AST → MIR)
```

## 7. 迁移计划

1. ✅ **实现 MIR 数据结构**（mir/ 模块）
2. ✅ **实现 lowering**（MirBuilder）— 当前从 AST 直接 lowering，
   不带类型信息（LocalDecl::ty = Unknown，Operand 默认 Copy）
3. **修改 MirBuilder 接受 TypeMap** — lowering 时填充类型信息
4. **在 AST 上增强类型检查器** — 方法解析、泛型实例化、Copy/Move 判定
5. **在 MIR 上实现借用检查**（替换当前 CFG 借用检查器）
   - Place/Operand/Rvalue 直接可用
   - Point = (BasicBlock, statement_index) 精确
   - 临时变量有显式 Local，origin 追踪精确
6. **Phase 6 代码生成直接从 MIR 出发**（不再从 AST）
