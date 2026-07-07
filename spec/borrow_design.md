# 引用语义设计

> 本文描述 BevyScript 的引用语义模型，包括 `&T` / `&mut T` 借用、
> `*T` 解引用，以及 `~T` Handle 类型。
> 这是对 §0.3 "借用安全由结构保证"的具体化设计。

## 1. 动机

### 1.1 当前问题

现有模型中，Host 引用是**隐式**的——`Transform` 类型的值天然是
`Host { idx, type_id }` 引用，而脚本值 `value Point { ... }` 天然是
`Value::Tuple` owned 值。用户无法从语法上区分：

```
let a = combatant    // 引用——改 a.hp 影响原对象
let b = point        // 值——改 b.x 不影响原对象
```

此外，脚本值的字段写入依赖编译器自动生成的 store-back（`SetFieldIndex`
+ `StoreLocal`），链式写入（`obj.a.b = v`）需要逐层 Dup + 逆向
SetFieldIndex，复杂且不完整。

### 1.2 设计目标

- **显式引用**：`&` / `&mut` 标注让"这是引用"在语法层面可见
- **统一引用模型**：不区分 Host 指针和脚本借用——`&T` / `&mut T` 统一
  用于脚本值和 Host 类型，编译器根据 `DefKind` 决定运行时表示
- **支持解引用**：`*expr` 读取、`*expr = v` 写入
- **编译期 borrow check**：类似 Rust，在编译期检查借用规则，运行时零开销
- **单线程 + 短生命周期**：所有借用生命周期不超出单次系统执行，简化
  Rust borrow checker 中跨线程/跨函数的复杂场景
- **VM 彻底重写**：这次从前端到后端一步步来，争取每一步都做对

## 2. 类型语法

### 2.1 引用类型

| 语法 | 语义 | 运行时表示（由编译器根据 DefKind 决定） |
|---|---|---|
| `&T` | 共享借用（只读） | 脚本值 → `TupleRef`；Host 类型 → `Host { mutable: false }` |
| `&mut T` | 可变借用（独占写） | 脚本值 → `TupleRef { mutable: true }`；Host 类型 → `Host { mutable: true }` |

**关键设计**：用户只写 `&T` / `&mut T`，不需要知道运行时是 Host 指针
还是 TupleRef。编译器根据类型的 `DefKind`（`Component` / `Resource` /
`Value`）决定运行时表示：

- `&mut Health`（`Health` 是 `component`）→ 运行时 `Host { idx, mutable: true }`
- `&mut Point`（`Point` 是 `value`）→ 运行时 `TupleRef { local_slot, mutable: true }`

两者行为一致——改字段穿透到原数据，`*t = v` 替换整个值。

### 2.2 Handle 类型

`~T` 表示 Handle（资产句柄）：

```
icon: ~Image          // Handle<Image>
mesh: ~Mesh           // Handle<Mesh>
font: ~Font           // Handle<Font>
```

### 2.3 Option 类型

`?T` 是 `Option<T>` 的语法糖，**不是**类型系统的独立前缀——它就是
`Option<T>` 的简写。在类型检查和代码生成阶段，`?T` 被直接展开为
`Option<T>`：

```
?Health              ≡ Option<Health>
?&Health             ≡ Option<&Health>
?&mut Transform      ≡ Option<&mut Transform>
?~Image              ≡ Option<~Image>
```

`Option` 是一个普通 enum（builtin），`Some` / `None` 是它的 variant。
`?` 纯粹是书写糖，不引入新的类型前缀。

### 2.4 解引用

`*expr` 有两种用法：

**读取**（`*expr` 作为表达式）——copy 出引用指向的值：

| 源类型 | `*expr` 行为 | 结果 |
|---|---|---|
| `&T` | copy 出 T 的值 | `T`（需 `T: Clone` 或 `T: Copy`） |
| `&mut T` | copy 出 T 的值 | `T`（需 `T: Clone` 或 `T: Copy`） |

对于 Host 类型，copy 通过 Reflect clone 实现；对于脚本值，通过 clone
`Value::Tuple` 实现。用户不需要区分。

**写入**（`*expr = v` 作为赋值目标）——替换引用指向的整个值：

| 源类型 | `*expr = v` 行为 | 要求 |
|---|---|---|
| `&mut T` | 原地替换 T 的值 | `v` 类型为 `T` |
| `&T` | **编译错误** | 共享借用不可写 |

```
let mut p = Point { x: 1.0, y: 2.0 }
let m: &mut Point = &mut p
*m = Point { x: 99.0, y: 99.0 }    // 整体替换 p

let t: &mut Transform = query.get_mut(e)
*t = Transform::IDENTITY              // 整体替换 ECS 组件数据
```

`*expr = v` 是替换整个被指向的值，跟 `.field = v`（改字段）不同。
两者都要求 `&mut T`。

`*t = v` 在 Host 类型上会通知 HostArena 标记 change tick（对齐 Bevy
的 `Mut<T>` wrapper 行为）。在脚本值上直接写 TupleRef 指向的数据。

### 2.5 语法前缀总结

```
&T          共享借用
&mut T      可变借用
~T          Handle<T>
?T          Option<T>（语法糖，展开为 Option<T>）
```

前缀可自由组合（从外到内）：

```
?&mut Transform    → Option<&mut Transform>
?&Health           → Option<&Health>
?~Image            → Option<~Image>
&mut Vec3          → &mut Vec3
```

`?` 是语法糖，在类型检查前展开。其余前缀（`&` / `~`）是真正的
类型构造器。

## 3. 语义规则

### 3.1 值类型 vs 引用类型

| 类型来源 | 默认持有方式 | `let x = y` 行为 |
|---|---|---|
| 脚本值（`value` 声明） | owned（`Value::Tuple`） | clone |
| 原始类型（`f32`, `i32`, `String`...） | owned（`Value::F32`...） | copy |
| Host 类型（`component` / `resource`） | 必须通过 `&T` / `&mut T` 持有 | 复制 idx |

**关键变更**：Host 类型不再隐式为引用。`fn foo(t: Transform)` 是非法的——
必须写 `fn foo(t: &Transform)` 或 `fn foo(t: &mut Transform)`。

### 3.2 字段访问

| 操作数类型 | 操作 | 结果类型 |
|---|---|---|
| `&T`（共享借用） | `.field` | `&FieldType` |
| `&mut T`（可变借用） | `.field` | `&mut FieldType`（或 `&FieldType`） |
| `T`（owned 值） | `.field` | `FieldType`（copy/move 出来） |

### 3.3 字段写入

| 操作数类型 | `.field = v` | 行为 |
|---|---|---|
| `&T` | **编译错误** | 共享借用不可写 |
| `&mut T` | 允许 | 原地修改（通过引用） |
| `T`（owned） | 允许 | store-back（现有机制保留） |

### 3.4 借用表达式

`&expr` 和 `&mut expr` 创建借用：

```
let p = Point { x: 1.0, y: 2.0 }
let r: &Point = &p
let m: &mut Point = &mut p
m.x = 99.0       // 通过 &mut 修改 p
```

从 Host 引用借出子字段引用：

```
let t: &mut Transform = query.get_mut(e)
let tr: &mut Vec3 = &mut t.translation    // &mut → &mut
let tr2: &Vec3 = &t.translation            // &mut → &（降级）
```

从 owned 值借出引用后，原值在借用期间不可移动：

```
let p = Point { x: 1.0, y: 2.0 }
let r: &Point = &p
// p.x = 99.0    // 编译错误：p 被借用，不可修改
// let q = p      // 编译错误：p 被借用，不可移动
```

### 3.5 解引用表达式

`*expr` 从引用中读出 owned 值（copy）：

```
let t: &Transform = query.get(e)
let copy: Transform = *t              // copy Host 数据出来

let p = Point { x: 1.0, y: 2.0 }
let r: &Point = &p
let copy: Point = *r                   // clone 脚本值出来
```

`*expr = v` 替换引用指向的整个值：

```
let mut p = Point { x: 1.0, y: 2.0 }
let m: &mut Point = &mut p
*m = Point { x: 99.0, y: 99.0 }       // 整体替换 p

let t: &mut Transform = query.get_mut(e)
*t = Transform::IDENTITY               // 整体替换 ECS 组件数据
```

- `*` 是一元前缀操作符，优先级与 `!` / `-` 相同
- `*expr` 读取要求源类型实现 `Clone`（或 `Copy`）
- `*expr = v` 写入要求 `&mut T`，`v` 类型为 `T`

### 3.6 方法调用的 receiver

对齐 Rust 的 receiver 语法——`self` 的绑定形式直接表达借用语义：

| 声明 | 语义 | 要求 |
|---|---|---|
| `&self` | 共享借用 receiver | 调用者需有 `&T` 或 `T`（自动借） |
| `&mut self` | 可变借用 receiver | 调用者需有 `&mut T` 或 `T`（自动借） |
| `self` | 按值消耗 | 调用者需有 owned `T` |

移除 `move self` —— move 是默认的按值语义，不需要关键字。`self` 就是 move。

### 3.7 Trait 与方法分发

采用 **duck typing**——不做 Rust 的 trait resolution。

- **trait 声明和 impl 块保留**——作为方法分组的文档和编译期检查
  （检查 impl 块是否实现了 trait 的所有方法）
- **方法调用不经过 trait resolution**——直接查 `(Type::def_id, method_name)`
  的方法签名表，O(1) 查找
- **不支持泛型函数和 trait bound**——没有 obligation 求解
- **`dyn Trait` 后续再说**——当前不支持动态分发

`for` 循环的迭代类型从 `next()` 返回类型推断：

```
for e in entities { ... }              // Entities::next() -> ?Entity, x: Entity
for (hp, pos) in combatants { ... }     // Query::next() -> ?(Health, Position)
for evt in damage_events.read() { ... } // Reader::next() -> ?DamageEvent
for k in map.keys() { ... }             // MapKeys::next() -> ?String
for v in map.values() { ... }           // MapValues::next() -> ?f32
```

如果一个类型有多种迭代方式，用工厂方法创建不同的迭代器类型
（`map.keys()` → `MapKeys`，`map.values()` → `MapValues`），
每个迭代器类型有自己的 `next()` 返回类型。编译器查方法签名即可确定
迭代产出类型，不需要关联类型。

### 3.8 Partial move

支持解构 move——从 owned 值中 move 出字段，原值之后不可整体使用：

```
let t = (Point { x: 1.0, y: 2.0 }, 42)
let (p, n) = t         // t 被整体解构 move

let s = MyStruct { a: vec!(), b: 42 }
let a = s.a            // s.a 被 move 出来
// s.b                  // 编译错误：s 已被 partial move，不可整体使用
// s                    // 编译错误：同上
```

规则：
- `let (a, b) = tuple`——允许，tuple 整体被 move
- `let Pattern { field, .. } = struct`——允许，匹配到的字段被 move
- `let x = s.field`——允许，`s.field` 被 move 出来，`s` 之后不可整体使用
- `Copy` 类型的字段 move 出来后，原 struct 仍可用（因为 `Copy` 字段是 copy 不是 move）
- 没有 `Drop` check——不支持 `Drop` trait，所以 partial move 后的原值直接丢弃

不支持的场景：
- 结构体 partial move 后剩余字段继续单独使用（需要 `Drop` check，太复杂）
- `Option<T>` 的 partial move（需要更细粒度的 tracking）

## 4. Borrow Checker 规则

### 4.1 简化前提

- **单线程**：无 Send / Sync
- **生命周期不跨系统执行**：所有借用在一次系统调用内开始并结束
- **无显式 lifetime 标注**：编译器使用 block-scoped 生命周期
- **无生命周期参数**：函数签名不写 `<'a>`

### 4.2 核心规则

1. **独占可变借用**：任意时刻，一个值要么有一个 `&mut T`，要么有
   任意多个 `&T`，不能同时存在。

2. **借用作用域**：借用从创建点开始，到**最后一次使用点**结束
   （NLL — Non-Lexical Lifetimes，对齐 Rust 2021）。

3. **移动后不可用**：owned 值被按值 `self` 消耗后不可再用。

4. **借用期间不可移动**：值被借用时不可 move。

5. **字段借用**：借用 `&mut obj.field` 时，`obj` 的其他字段仍可借用，
   但 `obj` 整体不可 `&mut`。

6. **Partial move 后原值不可用**：`let x = s.field` 后 `s` 不可整体使用，
   但未被 move 的字段仍可单独访问（如果未被借用）。

### 4.3 编译器实现

Borrow checker 作为类型检查器的附加 pass 运行：

```
源码 → AST → 名称解析 → 类型检查 → borrow check → 字节码
```

数据结构：

- `BorrowState`：每个 local 的当前借用状态
  - `Owned` — 未借用，可自由使用
  - `Shared(count)` — 有 N 个 `&T` 活跃
  - `MutBorrowed` — 有 1 个 `&mut T` 活跃
  - `Moved` — 已被整体 move 消耗
  - `PartiallyMoved(moved_fields)` — 部分字段被 move，不可整体使用
- `BorrowScope`：记录借用的创建点和最后使用点

### 4.4 禁止的模式

```
let r = &p
let m = &mut p     // 错误：p 已被共享借用

let m = &mut p
let r = &p         // 错误：p 已被可变借用

let m = &mut p
let q = p          // 错误：p 被借用，不可移动

let m = &mut p.x   // 借用 p 的字段 x
let n = &mut p.y   // OK：不同字段
let o = &mut p     // 错误：p 有字段被借用

let a = s.field    // s.field 被 move
let b = s           // 错误：s 被 partial move，不可整体使用
let c = s.field     // 错误：s.field 已被 move
let d = s.other     // OK（如果 other 未被 move 且未被借用）
```

## 5. System 参数变更

### 5.1 新语法

`mut` 前缀从 binding 移到类型标注中：

```
// 旧语法
query alive {
    mut hp: Health,
    pos: Position,
}
mut resource stats: CombatStatistics

// 新语法
query alive {
    hp: &mut Health,
    pos: &Health,
}
resource stats: &mut CombatStatistics
```

### 5.2 参数类型映射

| 脚本语法 | Bevy 映射 | 说明 |
|---|---|---|
| `hp: &Health` | `&'static Health` | 共享引用 |
| `hp: &mut Health` | `&'static mut Health`（Mut<T>） | 可变引用 |
| `hp: ?&Health` | `Option<&'static Health>` | 可选共享 |
| `hp: ?&mut Health` | `Option<&'static mut Health>` | 可选可变 |
| `entity: Entity` | `Entity` | 按值（Copy） |
| `config: &CombatConfig` | `Res<CombatConfig>` | 共享 |
| `stats: &mut CombatStatistics` | `ResMut<CombatStatistics>` | 可变 |
| `cmds: Commands` | `Commands` | 按值 |
| `cache: &mut SpatialCache` | `Local<SpatialCache>` | 脚本值借用 |

### 5.3 旧语法的 `mut` 关键字

`mut hp: Health` 中的 `mut` 被 `&mut` 取代。`mut` 关键字在系统参数
声明中不再使用。在 `let` / `for` 的 pattern 中，`mut` 仍保留用于
声明可变绑定（`let mut x = ...`），但这跟借用语义无关——只是声明
该 binding 可被重新赋值。

## 6. 函数参数语义

### 6.1 普通函数

```
fn add(a: Vec3, b: Vec3) -> Vec3 { ... }      // owned 值（clone）
fn modify(p: &mut Point) { p.x = 1.0 }        // 借用（不 clone）
fn read(p: &Point) -> f32 { p.x }              // 共享借用
fn consume(p: Point) { ... }                   // owned（move 语义）
fn from_host(t: &Transform) -> f32 { t.translation.x }  // Host 引用
```

所有按值参数默认是 move 语义（对齐 Rust），不需要 `move` 关键字。
`Copy` 类型（`f32`、`i32`、`Entity`...）的按值传递是 copy 而非 move。

### 6.2 传递规则

| 参数类型 | 传参行为 |
|---|---|
| `T`（owned） | clone / move（取决于是否 Copy） |
| `&T` | 传引用，不 clone |
| `&mut T` | 传可变引用，不 clone |

### 6.3 自动借用

调用 `fn read(p: &Point)` 时，如果实参是 owned `Point`，编译器
自动插入借用：`read(point)` 等价于 `read(&point)`。对齐 Rust 的
auto-ref 行为。

## 7. 运行时表示

### 7.1 VM 重写说明

VM 部分将彻底重写。当前 VM 的值模型（`Value::Host` 隐式引用 +
`Value::Tuple` owned + store-back）与新设计的显式引用语义不兼容。
重写将从前端到后端逐步推进，确保每一步正确。

新 VM 的核心变更：

- `Value::Host` 加 `mutable: bool` 标记
- 新增 `Value::TupleRef`：脚本值引用，指向 local 槽位
- `GetFieldIndex` / `SetFieldIndex` 通过 `TupleRef` 直接读写 local
- 新增 `Borrow` / `BorrowMut` / `Deref` / `DerefAssign` 指令
- 移除 store-back 相关逻辑

### 7.2 Value 变更

```rust
pub enum Value {
    // ... 原始类型不变 ...

    /// Host 引用 — 指向 HostArena 中的数据。
    /// 用于 &T / &mut T 引用 Host 类型（component / resource）。
    Host {
        idx: u32,
        type_id: TypeId,
        mutable: bool,      // &mut vs &
    },

    /// 脚本值引用 — 指向栈上或 local 中的 Value::Tuple。
    /// 用于 &T / &mut T 借用脚本值（value 声明）。
    TupleRef {
        local_slot: u16,   // 被借用的 local 槽位
        mutable: bool,
    },
}
```

`TupleRef` 是脚本值借用的运行时表示。它指向 local 槽位而非持有
owned `Vec<Value>`，`GetFieldIndex` / `SetFieldIndex` 通过它直接
读写 local 中的 Tuple，无需 store-back。

`Host` 和 `TupleRef` 的选择由编译器在编译期根据 `DefKind` 决定，
用户不需要知道运行时用哪种表示——`&T` / `&mut T` 在两种类型上
行为一致。

### 7.3 指令变更

| 指令 | 变更 |
|---|---|
| `GetField` | 接受 `&T` / `&mut T`（Host），返回 `&Field` / `&mut Field` |
| `SetField` | 接受 `&mut T`（Host），原地写入 |
| `GetFieldIndex` | 接受 `&T` / `&mut T`（TupleRef），返回 `&Field` / `&mut Field` |
| `SetFieldIndex` | 接受 `&mut T`（TupleRef），原地写入 |
| `Borrow` | 新指令：从 owned 值创建 `&T`（push TupleRef 或 Host） |
| `BorrowMut` | 新指令：从 owned 值创建 `&mut T`（push TupleRef 或 Host） |
| `Deref` | 新指令：从引用中 copy 出 owned 值 |
| `DerefAssign` | 新指令：`*expr = v`，替换引用指向的整个值 |

`SetFieldIndex` 不再需要 store-back——通过 `TupleRef` 直接写 local。

## 8. 对各模块的影响

### 8.1 语法 (pest)

```pest
type_spec = { (t_question | type_prefix)* ~ type_base }
type_prefix = {
    t_amp ~ kw_mut?     // &T / &mut T
  | t_tilde             // ~T（Handle）
}
```

- `t_amp` 作为引用类型前缀（filter 中的 `&` 保留，上下文不冲突）
- `t_tilde`（`~`）作为 Handle 前缀（替代原 `@` 的 Handle 语义）
- `*` 作为解引用操作符加入 `unary_op`（已存在）
- `&` / `&mut` 作为借用表达式加入 `borrow_op`

### 8.2 AST (type.rs)

```rust
pub enum TypePrefix {
    Option,      // ?T → Option<T>（语法糖，类型检查前展开）
    Ref,         // &T
    RefMut,      // &mut T
    Handle,      // ~T（Handle<T>）
}
```

`from_pair` 需要处理 `kw_mut` 后缀（`&mut`）。

### 8.3 类型系统 (ty.rs)

```rust
pub enum Ty {
    Named { def_id, args },
    Option(Box<Ty>),
    Ref { inner: Box<Ty>, mutable: bool },      // &T / &mut T（启用）
    Handle(Box<Ty>),                              // ~T（原 @T 的 Handle 语义）
    Unit,
    Tuple(Vec<Ty>),
    Error,
    Unknown,
}
```

移除原 `Ty::Handle`（`@T`），改为新的 `Ty::Handle`（`~T`）。
移除 `Ty::HostRef`——不再需要，`&T` / `&mut T` 统一用于 Host 和脚本值。

### 8.4 类型检查器 (checker.rs)

- `?T` 在类型检查前展开为 `Option<T>`
- 新增引用类型传播：`&T.field` → `&Field`
- 编译器根据 `DefKind` 决定 `&T` 的运行时表示（Host 或 TupleRef）
- 新增 borrow check pass（见 §4）

### 8.5 编译器 (bs-compiler)

- `compile_expr` Postfix::Field：根据 borrow kind 选择指令
- `compile_assign`：拒绝 `&T` 的字段写入
- `&expr` / `&mut expr`：生成 `Borrow` / `BorrowMut` 指令
- `*expr`：生成 `Deref` 指令
- `*expr = v`：生成 `DerefAssign` 指令
- 移除 `emit_store_back`（被 `TupleRef` 取代）

### 8.6 VM (vm.rs, value.rs) — 彻底重写

- `Value::Host` 加 `mutable: bool`
- 新增 `Value::TupleRef`
- `GetFieldIndex` / `SetFieldIndex` 通过 `TupleRef` 直接读写 local
- 新增 `Borrow` / `BorrowMut` / `Deref` / `DerefAssign` 指令处理
- 移除 store-back 相关逻辑

### 8.7 系统参数 (system.rs)

- `QueryField::mutable` 移除，由类型标注中的 `&mut` 表达
- `ParamKind::Resource { mutable, ... }` 移除 `mutable`，由类型标注表达
- `param_fallback` 语法中 `kw_mut?` 移除

## 9. 迁移策略

### 9.1 分阶段实施

从前端到后端一步步来，每步做对再继续：

1. **语法 (pest)**：`&` / `~` / `*` 加入语法规则
2. **AST (type.rs + expr.rs)**：`TypePrefix` 扩展，`UnaryOp::Deref` 加入
3. **类型系统 (ty.rs)**：`Ty::Ref` 启用，`Ty::Handle` 改为 `~T`
4. **类型检查器 (checker.rs)**：引用类型传播，`?T` 展开
5. **Borrow checker**：编译期借用规则检查
6. **编译器 (bs-compiler)**：引用/解引用指令生成
7. **VM 重写 (bs-vm)**：`Value` 变更 + 指令更新 + 移除 store-back
8. **系统参数 (system.rs)**：`mut hp: Health` → `hp: &mut Health`
9. **集成测试**：端到端验证 borrow 语义

### 9.2 测试策略

- 每阶段保持已有测试通过（可能需要更新测试用例适配新语法）
- 新增 borrow 语义端到端测试
- 新增 borrow checker 错误场景测试（编译期拒绝的代码）
- VM 重写阶段保持与旧 VM 的行为对比测试
