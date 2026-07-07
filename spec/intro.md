# BevyScript 语言设计规格

> BevyScript 是一门面向 Bevy ECS 的脚本语言。它的目标是将 Bevy 的核心能力
> —— Component / Resource / System / Message / Query / Commands ——
> 映射为脚本原语，让游戏逻辑在保持与 Bevy 语义 1:1 对齐的前提下，
> 获得脚本级别的迭代速度和热重载能力。
>
> BevyScript 编译为字节码，运行在 Rust 侧的运行时 VM 中。
> VM 持有 Bevy World 的引用，通过 FFI 边界调用 ECS 操作。

---

## 0. 设计原则

1. **语义不漂移**：每个脚本原语都对应一个明确的 Bevy SystemParam 或 ECS 概念。脚本端不做 Bevy 不支持的事。
2. **可读性优先**：system 参数列表即"系统的访问签名"——读参数列表就能知道这个系统读写什么、可能产生什么副作用。
3. **借用安全由结构保证**：`ParamSet`、`mut` 标注等借用规则在语法层面可见，编译为字节码后由 VM 运行时映射到 Bevy 的借用检查机制。
4. **不发明平行宇宙**：脚本端不引入 Bevy 没有的新概念。如果一个能力 Bevy 是通过组合实现的，脚本端也通过组合表达。

---

## 0.5 模块系统

BevyScript 直接搬运 Rust 的模块机制。

### 文件规则

- 一个 `.bs` 文件就是一个模块（文件名即模块名）。
- **不支持** `mod foo;` 声明式模块文件（即不支持 `foo.bs` 内部用 `mod` 关键字引入子文件）。
- 子模块通过目录结构引入：

```
// 文件结构
combat/
    mod.bs              // 模块 combat 的根文件
    health.bs           // 子模块 combat::health
    damage.bs           // 子模块 combat::damage

// combat/mod.bs
pub mod health;
pub mod damage;
```

- `mod.bs` 是模块的入口文件，等价于 Rust 的 `mod.rs`（但使用固定文件名 `mod.bs`）。
- `mod foo;` 声明在当前文件同目录下寻找 `foo.bs` 或 `foo/mod.bs`。
- `pub mod` 表示该子模块对父模块的外部可见。

### 可见性

```
// combat/health.bs
pub component Health { ... }       // 对外可见
value BuffState { ... }            // 模块私有（默认）
pub fn calculate_hp() -> f32 { ... } // 对外可见
```

- `pub`：对外可见。
- 无修饰：模块内可见（默认）。
- 不支持 `pub(crate)` / `pub(super)` 等细粒度可见性。可见性只有两级：公开和私有。

### 导入

```
use combat::health::Health;
use combat::damage::{DamageEvent, apply_damage};

// 通配导入
use combat::health::*;
```

- `use` 路径以 crate 根为起点（即项目根目录的 `mod.bs`）。
- 支持花括号分组和通配符 `*`。

### Crate 根

- 项目根目录的 `mod.bs` 是 crate 根模块。
- 编译时以 crate 根为入口，递归解析 `mod` 声明，构建模块树。
- 字节码模块树与源码模块树一一对应——VM 按模块路径索引函数和类型。

### Crate 与 App

一个项目（crate）由根目录的 `BevyScript.toml` 描述：

```toml
[package]
name = "combat_game"

[[app]]
name = "server"
path = "app/server.bs"

[[app]]
name = "client"
path = "app/client.bs"
```

- 每个项目可以有多个 `[[app]]` 入口——编译为多个 `.bsc` 产物，共享 mod 树。
- `app` 块在入口文件里声明，装配一组 plugin + 资源初始化（见 §5.3）。
- 没有 `[[app]]` 的项目编译为单一库产物（纯 plugin 集合，供其它项目 `use plugin`）。

---

## 1. 类型系统

### 1.1 基本类型

| BevyScript | Rust 映射 | 说明 |
|---|---|---|
| `f32` / `f64` | `f32` / `f64` | 浮点 |
| `i8` / `i16` / `i32` / `i64` | 对应整型 | 有符号整数 |
| `u8` / `u16` / `u32` / `u64` / `usize` | 对应整型 | 无符号整数 |
| `bool` | `bool` | 布尔 |
| `char`   | `char` | unicode char |
| `String` | `String` | 堆字符串 |
| `Vec[T]` |  `Vec<T>` | 变长数组 |
| `Map[K,V]` |  `BTreeMap<K,V>` | Map |
| `(T; N)` | `[T; N]` | 定长数组 |
| `(T, U, …)` | `(T, U, …)` | tuple |
| `()` | `()` | unit |
| `Entity` | `bevy_ecs::entity::Entity` | 实体引用 |
| `Duration` | `std::time::Duration` | 时间跨度 |
| `v2` / `v3` / `v4` | `glam::Vec2/3/4` | 向量 |
| `m2` / `m3` / `m4` | `glam::Mat2/3/4` | 矩阵 |
| `quat` | `glam::Quat` | 四元数 |

### 1.2 泛型与复合类型

方括号 `[]` 是泛型的统一语法。所有需要类型参数的地方都用 `[]`，不用尖括号 `<>`：

```
Vec[f32]            // Vec<f32>
Map[String, i32]    // BTreeMap<String, i32>
Vec[Entity]         // Vec<Entity>
```

定长数组复用 tuple 的圆括号 `()`，用 `; N` 标注长度：

```
(f32; 16)           // [f32; 16]
(u8; 4)             // [u8; 4]
```

普通 tuple 不带 `;`：

```
(f32, f32)          // (f32, f32)
(f32, f32, f32)     // (f32, f32, f32)
```

### 1.3 句柄类型 `@T`

`@T` 表示对资产 `T` 的句柄，映射到 `Handle<T>`：

```
icon: @Image          // Handle<Image>
mesh: @Mesh           // Handle<Mesh>
font: @Font           // Handle<Font>
```

### 1.4 Option 类型 `?T`

`?T` 表示可选，映射到 `Option<T>`：

```
state: ?CombatStatistics     // Option<CombatStatistics>
hp: ?Health                  // Option<&Health> (在 query 中)
```

### 1.5 value — 纯值类型

```
value BuffState {
    remain: Duration,
    icon: @Image,
}

// Default 实现通过独立的 impl 块提供（与 Rust 一致）
impl Default for BuffState {
    fn default() -> BuffState {
        BuffState {
            remain: Duration::ZERO,
            icon: Handle::default(),
        }
    }
}
```

- 映射到 Rust 的普通 `struct`，不实现 `Component`。
- 用于 message payload、resource 内部数据、local 缓存等场景。
- 字段可以是基本类型、句柄、其他 value。
- **默认值通过 `impl Default for T` 块提供**——无 inline `init { }` 语法，保持 grammar 简单且与 Rust 的 `Default` trait 故事一致。

### 1.6 component — 组件类型

```
component Health {
    max: f32,
    value: f32,
}

// 标记组件（无字段）
component Dead;

// 元组组件（1 个或多个字段）
component Position(f32, f32);
component Wrapper(f32);          // newtype，单字段元组
```

- 映射到 `#[derive(Component)] struct`。
- 字段类型必须是 `value`、基本类型、句柄或它们的集合。
- 元组形式的组件必须以 `;` 结尾（对齐 Rust 的 `struct Foo(...);`）。

### 1.7 enum — 枚举类型

```
enum Faction {
    Player,
    Enemy,
    Neutral,
}

enum Shape {
    Circle(f32),                  // 单字段 tuple variant
    Rect(f32, f32),               // 多字段 tuple variant
    Line(Point, Point),           // 值类型 variant
    Empty,                        // unit variant
}
```

- 映射到 Rust `enum`。
- 枚举可作为组件使用：`component_status: StatusKind`。
- variant 可以是 unit、tuple（1+ 字段）或 named-field 三种形态。

### 1.8 resource — 资源类型

```
resource CombatConfig {
    damage_falloff: f32,
    max_targets_per_aoe: u32,
    friendly_fire: bool,
}

resource CombatStatistics {
    total_damage_dealt: f32,
    total_kills: u32,
}
```

- 映射到 `#[derive(Resource)] struct`。
- Resource 的默认值通过 `impl Default for T` 块提供（见 §1.5.1），与 `value` 一致；无 inline `init { }` 语法。
- 没有实现 `Default` 的 resource 必须由宿主程序在启动时 `app.insert_resource(T { ... })` 插入。

### 1.9 message — 消息类型

```
message DamageEvent {
    target: Entity,
    amount: f32,
    source: Entity,
    is_critical: bool,
}
```

- 映射到 `#[derive(Message)] struct`（Bevy 0.18: `Event` → `Message`）。
- 消息通过 `writer` 写入、`reader` 读取。
- 0.19 注意：`Message` → `Event`，`MessageWriter` → `EventWriter`，`MessageReader` → `EventReader`。VM 运行时按目标版本映射。

### 1.10 trait — 对象安全 trait

```
trait Damageable {
    fn current_hp(self) -> f32;
    fn take_damage(mut self, amount: f32);
    fn consume(move self);                    // 按值接收，消耗 self
    fn is_alive(self) -> bool { current_hp() > 0.0 }   // 默认实现
}
```

- 映射到 Rust `trait`，且**限制为 object safe**：所有方法必须满足：
  - `self` / `mut self` / `move self` 之一作为接收者（trait 方法；**固有 `impl` 块中的静态方法不需要接收者**）。
  - 无泛型方法。
  - 返回类型不是 `Self`。
  - `move self` 方法会使 trait 失去 object safety（因为 `self` 按值接收），脚本端允许定义但使用时只能静态分发。
- 支持默认实现。
- 脚本端不使用 `dyn` 关键字——当 `trait` 作为类型出现时，自动映射到 `Box<dyn Trait>`。
- object safety 等约束由类型检查器强制，不在语法层面校验。

### 1.11 impl — 方法绑定

```
impl Damageable for Health {
    fn current_hp(self) -> f32 {
        self.value
    }

    fn take_damage(mut self, amount: f32) {
        self.value -= amount;
    }

    // is_alive 使用 trait 默认实现，此处不覆写
}
```

- 映射到 Rust `impl Trait for Type`（**注意：使用 `for`，不是 `as`**）。
- `impl` 块只能绑定到 `value` / `component` / `resource` 定义的类型。
- `self` → `&self`，`mut self` → `&mut self`，`move self` → `self`（按值接收）。
- 可在一个类型上 `impl` 多个 trait，也可对同一类型写多个 `impl` 块。

也可以在同一文件内定义不带 trait 的固有方法：

```
impl Health {
    fn is_full(self) -> bool {
        self.value >= self.max
    }

    // 静态方法（无 self 接收者）——映射到 associated function
    fn new(max: f32) -> Health {
        Health { max: max, value: max }
    }

    fn into_shield(move self) -> Shield {
        Shield { value: self.value }
    }
}
```

- 固有 `impl` 块中的方法可以省略 `self` 接收者，作为静态方法（associated function）调用：`Health::new(100.0)`。
- trait 声明中的方法仍必须带接收者（由类型检查器强制）。

---

## 2. System 参数声明

System 的参数列表是 bevyscript 的核心——它同时是类型声明和借用签名。
每个参数是一个三元组：`(param_kind, binding, type_spec)`。

### 2.1 语法总览

```
system name (
    param_kind   binding:   type_spec,
    param_kind   binding:   type_spec,
    ...
) {
    body
}
```

- `param_kind`：参数种类，决定映射到哪个 `SystemParam`。
- `binding`：绑定名，在 system body 中通过此名访问参数。
- `type_spec`：类型规格，因 param_kind 而异。

### 2.2 query — 查询

```
query alive {
    mut hp: Health,            // &mut Health
    pos: Position,             // &Position
    faction: Faction,          // &Faction
    statuses: ?StatusEffects,  // Option<&StatusEffects>
    entity: Entity,            // Entity
} where !Dead & !Invulnerable
```

- 映射到 `Query<'w, 's, (...), (...)>`。
- `mut` 前缀：可变引用 `&mut T`。
- `?T`：`Option<&T>` / `Option<&mut T>`。
- `where` 子句：查询过滤器。

### 2.2.1 Query Filter 语义

| 脚本语法 | Bevy 映射 | 含义 |
|---|---|---|
| `Dead` | `With<Dead>` | 有此组件 |
| `!Dead` | `Without<Dead>` | 无此组件 |
| `A & B` | `(With<A>, With<B>)` | 同时满足（AND） |
| `A \| B` | `Or<(With<A>, With<B>)>` | 满足其一（OR） |
| `+T` | `Added<T>` | 本帧刚添加 |
| `~T` | `Changed<T>` | 本帧刚变更 |

优先级：`!` > `&` > `|`。

`&` 的优先级高于 `|`，所以：
```
(!Dead & !Invulnerable) | (Health & Faction)
  → Or<(
      (Without<Dead>, Without<Invulnerable>),  // 第一分支：AND tuple
      (With<Health>, With<Faction>),            // 第二分支：AND tuple
  )>
```

编译时把每个 `|` 分支内的 `&` 条件打包成 tuple filter，编码为 VM 查询描述符。

### 2.3 writer / reader — 消息读写

```
writer  damage_events:      DamageEvent,
writer  death_events:       DeathEvent,

reader  incoming_damage:    DamageEvent,
```

- `writer T` → `MessageWriter<'_, T>`。
- `reader T` → `MessageReader<'_, '_, T>`。

### 2.4 resource / mut resource — 资源访问

```
resource     config:    CombatConfig,         // Res<CombatConfig>
mut resource state:     CombatStatistics,     // ResMut<CombatStatistics>
resource     difficulty: ?DifficultyModifier, // Option<Res<DifficultyModifier>>
mut resource state:     ?CombatStatistics,    // Option<ResMut<CombatStatistics>>
```

- `resource T` → `Res<'_, T>`
- `mut resource T` → `ResMut<'_, T>`
- `resource ?T` → `Option<Res<'_, T>>`
- `mut resource ?T` → `Option<ResMut<'_, T>>`

### 2.5 commands — 命令缓冲

```
commands
// 或带绑定名
commands cmds
```

- → `Commands<'_, '_>`。
- 用于延迟插入/删除组件、spawn/despawn 实体等。

### 2.6 local — 帧间本地状态

```
local spatial_cache: SpatialCache,
```

- → `Local<'_, SpatialCache>`。
- 类型必须是 `value`，需通过 `impl Default for T` 实现 `Default`。
- 每个系统实例独有，帧间保留。

### 2.7 param set — 参数集（互斥访问）

当多个 query 可能访问同一实体的同一组件时，用 `param set` 包裹：

```
param set (
    query projectiles {
        mut ap: AoeProjectile,
        pos: Position,
    } where !Resolved,
    query targets {
        mut hp: Health,
        pos: Position,
    } where !Dead,
)
```

- → `ParamSet<(Q1, Q2, ...)>`。
- 在 body 中通过绑定名直接访问，但运行时互斥——不能同时持有两个子参数的可变借用。
- VM 通过 `param set` 描述符确保子参数按序获取和释放。

### 2.8 removed — 组件移除监听

```
removed removed_invuln: Invulnerable,
```

- → `RemovedComponents<'_, '_, Invulnerable>`。
- 在 body 中通过 `for entity in removed_invuln { ... }` 遍历。

### 2.9 system name — 系统名

```
system_name
// 或带绑定名
system_name name
```

- → `SystemName`。
- 用于日志、调试。

### 2.10 change tick — 变更时钟

```
tick
// 或带绑定名
tick tick
```

- → `SystemChangeTick`。
- 绑定名可选；省略时无法在 body 中访问（仅用于触发 tick 副作用，少见）。

### 2.11 non_send / mut non_send — 非线程安全资源

```
non_send     window:    Window,
mut non_send window:    Window,
```

- → `NonSend<'_, T>` / `NonSendMut<'_, T>`。

### 2.12 Entity — 在 query 字段中获取

`Entity` 不是一个独立的 system 参数——实体句柄通过 query 字段获取：

```
query combatants {
    mut hp: Health,
    pos: Position,
    entity: Entity,          // ← 当前实体的 Entity
} where !Dead
```

- `entity: Entity` 在 query 中映射到 `Entity` 的 `QueryData` 字段。
- 早期版本曾考虑 `entity e` 作为独立 system 参数，但与 query 字段语义重复，已移除——`Entity` 的唯一正确获取方式是在 query 中声明。

---

## 3. System Body 语法

### 3.1 变量与赋值

```
let x: f32 = 10.0;
let mut y: v3 = v3::ZERO;

// 解构：tuple、struct、enum variant、wildcard
let (a, b) = (1.0, 2.0);
let Point { x, y } = p;
let (mut hp, pos) = query_result;     // for/let 都支持 pattern
let _ = unused_but_evaluated;
```

- `let` 后跟 pattern，与 `for` 的迭代变量一致。
- `mut` 可在 pattern 内部按 binding 标注：`let (mut a, b) = ...`。

### 3.2 控制流

标准 `if`/`else`/`while`/`for`/`break`/`continue`/`return`。

```
for (hp, pos) in alive {
    if hp.current <= 0.0 {
        continue;
    }
    // ...
}
```

### 3.3 Query 迭代

query / reader / removed 都可以直接用 `for ... in <binding>` 迭代，无需显式调用 `.iter()` / `.iter_mut()` / `.read()`：

```
// query 迭代返回结构化对象——字段名来自 query 声明
// 不再使用 tuple 解构（避免记位置、字段数变化时全要改）
for p in combatants {
    p.hp.value -= 10.0;     // mut 字段可直接修改
    let x = p.pos.0;
    cmds.entity(p.entity).insert(Dead);
}

// reader / removed 迭代返回单个值（事件 / Entity）
for event in incoming_damage { ... }
for entity in removed_invuln { ... }
```

**结构化迭代设计**：

query 声明有命名字段：
```
query combatants {
    mut hp: Health,
    pos: Position,
    entity: Entity,
} where !Dead
```

迭代时，每次产出一个**结构化对象**，字段名就是 query 声明里的名字。编译器生成一个匿名 struct，字段类型和可变性从 query 声明推导：

| query 字段声明 | 迭代对象字段 | Rust 等价 |
|---|---|---|
| `mut hp: Health` | `hp: &mut Health` | `&mut Health` |
| `pos: Position` | `pos: &Position` | `&Position` |
| `entity: Entity` | `entity: Entity` | `Entity`（按值拷贝）|
| `statuses: ?StatusEffects` | `statuses: Option<&StatusEffects>` | `Option<&T>` |

**迭代语义统一规则**：

| 参数类型 | `for x in p` 等价于 | item 类型 |
|---|---|---|
| `query` | `p.iter_mut()` 或 `p.iter()` | 结构化对象（字段名访问） |
| `reader T` | `p.read()` | `T`（按值） |
| `removed T` | `p.read()` | `Entity` |

- query 的可变性由字段声明决定——有 `mut` 字段则编译为 `.iter_mut()`，否则 `.iter()`。
- `param set` 的子 query 通过绑定名直接迭代，VM 在运行时互斥借用。
- reader / removed 迭代返回单个值（不是结构化对象），因为它们只有一个数据流。

### 3.4 消息读写

```
// 写入消息
damage_events.write(DamageEvent {
    target: entity,
    amount: 50.0,
    source: proj_entity,
    is_critical: false,
});

// 读取消息
for event in incoming_damage.read() {
    let target = event.target;
    let amount = event.amount;
}
```

### 3.5 Commands 操作

```
// 插入组件
cmds.entity(entity).insert(Dead);

// 移除组件（turbofish 用 `::[T]` 而非 Rust 的 `::<T>`）
cmds.entity(entity).remove::[Invulnerable]();

// spawn
let new_entity = cmds.spawn((
    Position(0.0, 0.0),
    Health { max: 100.0, value: 100.0 },
));

// despawn
cmds.entity(entity).despawn();
```

- 所有需要类型参数的 API 都用 `::[T]`（方括号是 BevyScript 的统一泛型语法，包括 turbofish）。
- `::[T]` 可出现在方法名与 `()` 之间（`foo::[T](args)`）或 path 之后（`Vec::[f32]::new()`）。

### 3.6 Entity 操作

```
let e: Entity = ...;
cmds.entity(e).insert(Knockback { dx: 1.0, dy: 0.0, force: 5.0 });
```

---

## 4. 完整示例

将 complex_system_example.rs 翻译为 bevyscript：

```bevyscript
// ============================================================
// 类型定义
// ============================================================

value SpatialCache {
    nearby: Vec[Entity],
    impact_count: u32,
}

impl Default for SpatialCache {
    fn default() -> SpatialCache {
        SpatialCache {
            nearby: vec!(),
            impact_count: 0,
        }
    }
}

component Health {
    max: f32,
    value: f32,
}

component Position(f32, f32);

component AoeProjectile {
    source: Entity,
    radius: f32,
    base_damage: f32,
    faction: Faction,
    exploded: bool,
}

component Dead;
component Invulnerable;
component Resolved;

component StatusEffects {
    kinds: Vec[StatusKind],
}

component Knockback {
    dx: f32,
    dy: f32,
    force: f32,
}

enum Faction {
    Player,
    Enemy,
    Neutral,
}

enum StatusKind {
    Burning,
    Frozen,
    Stunned,
}

resource CombatConfig {
    damage_falloff: f32,
    max_targets_per_aoe: u32,
    friendly_fire: bool,
}

resource CombatStatistics {
    total_damage_dealt: f32,
    total_kills: u32,
}

impl Default for CombatStatistics {
    fn default() -> CombatStatistics {
        CombatStatistics {
            total_damage_dealt: 0.0,
            total_kills: 0,
        }
    }
}

resource DifficultyModifier {
    damage_multiplier: f32,
}

message DamageEvent {
    target: Entity,
    amount: f32,
    source: Entity,
    is_critical: bool,
}

message DeathEvent {
    entity: Entity,
    killer: Entity,
}

message AoeImpactEvent {
    center: (f32, f32),
    radius: f32,
    hit_count: u32,
}

// ============================================================
// 系统
// ============================================================

system resolve_aoe_explosions (
    param set (
        query projectiles {
            mut ap: AoeProjectile,
            pos: Position,
            entity: Entity,
        } where !Dead & !Resolved,
        query targets {
            mut hp: Health,
            pos: Position,
            faction: Faction,
            statuses: ?StatusEffects,
            entity: Entity,
        } where !Dead & !Invulnerable & (Health | Faction),
    ),
    writer  damage_events:      DamageEvent,
    writer  death_events:       DeathEvent,
    writer  aoe_impact_events:  AoeImpactEvent,
    resource        config:             CombatConfig,
    mut resource    stats:              CombatStatistics,
    resource        difficulty:         ?DifficultyModifier,
    local           spatial_cache:      SpatialCache,
    commands        cmds,
    removed         removed_invuln: Invulnerable,
    system_name,
) {
    let damage_mult = match difficulty {
        Some(d) => d.damage_multiplier,
        None => 1.0,
    };

    // 先收集待处理爆炸，避免 param set 交叉借用
    let mut pending: Vec[(Entity, (f32, f32), f32, f32, Faction)] = vec!();

    // query 迭代返回结构化对象，字段名来自 query 声明
    for p in projectiles {
        if !p.ap.exploded { continue; }
        pending.push((p.entity, (p.pos.0, p.pos.1), p.ap.radius, p.ap.base_damage, p.ap.faction));
        cmds.entity(p.entity).insert(Resolved);
    }

    for (proj_entity, (cx, cy), radius, base_damage, faction) in pending {
        spatial_cache.nearby.clear();
        spatial_cache.impact_count = 0;
        let radius_sq = radius * radius;

        for t in targets {
            let dx = t.pos.0 - cx;
            let dy = t.pos.1 - cy;
            let dist_sq = dx * dx + dy * dy;

            if dist_sq > radius_sq { continue; }
            if !config.friendly_fire && *t.faction == faction { continue; }

            let dist = dist_sq.sqrt();
            let falloff = (1.0 - dist / radius).max(0.1);
            let raw_damage = base_damage * falloff;
            let is_critical = match t.statuses {
                Some(s) => s.kinds.contains(StatusKind::Burning),
                None => false,
            };
            let final_damage = raw_damage * damage_mult * if is_critical { 1.5 } else { 1.0 };

            t.hp.value -= final_damage;
            stats.total_damage_dealt += final_damage;

            let knockback_dir = if dist > 0.0 {
                (dx / dist, dy / dist)
            } else {
                (1.0, 0.0)
            };
            cmds.entity(t.entity).insert(Knockback {
                dx: knockback_dir.0,
                dy: knockback_dir.1,
                force: 5.0,
            });

            damage_events.write(DamageEvent {
                target: t.entity,
                amount: final_damage,
                source: proj_entity,
                is_critical: is_critical,
            });

            spatial_cache.nearby.push(t.entity);
            spatial_cache.impact_count += 1;

            if t.hp.value <= 0.0 {
                cmds.entity(t.entity).insert(Dead);
                death_events.write(DeathEvent {
                    entity: t.entity,
                    killer: proj_entity,
                });
                stats.total_kills += 1;
            }

            if spatial_cache.impact_count >= config.max_targets_per_aoe {
                break;
            }
        }

        aoe_impact_events.write(AoeImpactEvent {
            center: (cx, cy),
            radius: radius,
            hit_count: spatial_cache.impact_count,
        });
    }

    for entity in removed_invuln {
        log::debug(format!("{}: invulnerability removed from {}", system_name, entity));
    }
}

// ============================================================
// Plugin & App
// ============================================================

plugin CombatPlugin {
    register component Health;
    register component Position;
    register component AoeProjectile;
    register component Dead;
    register component Invulnerable;
    register component Resolved;
    register component StatusEffects;
    register component Knockback;

    register resource CombatConfig;
    register resource CombatStatistics;
    register resource DifficultyModifier;

    register message DamageEvent;
    register message DeathEvent;
    register message AoeImpactEvent;

    init resource CombatStatistics;

    schedule Update {
        system resolve_aoe_explosions;
    }
}

app GameApp {
    use plugin CombatPlugin;
    init resource CombatConfig;
}
```

---

## 5. 调度、Plugin 与 App

BevyScript 的装配模型三层对齐 Bevy：

| BevyScript | Bevy Rust | 作用 |
|---|---|---|
| `schedule label X;` | `#[derive(ScheduleLabel)] struct X;` | 自定义调度标签 |
| `system set X;` | `#[derive(SystemSet)] struct X;` | 自定义系统集 |
| `plugin X { ... }` | `impl Plugin for X { fn build(&self, app) { ... } }` | 装配单元 |
| `app X { ... }` | `App::new().add_plugins(...).run()` | 入口 / variant |

- **plugin** 是可复用的装配单元——内部声明类型注册、资源初始化、调度装配、依赖其它 plugin。
- **app** 是入口点——宿主 `app.add_plugins(MyApp)` 后即可 `.run()`。
- 一个项目（crate）可以有多个 app，编译为多个 `.bsc` 产物，类似 Cargo 的 `[[bin]]`。

### 5.1 schedule_label / system_set — 自定义调度标签与系统集

```
schedule label CombatTick;
schedule label AiTick;

system set CombatSet;
system set AiSet;
```

- `schedule label X` 映射到 `#[derive(ScheduleLabel)]`——在宿主侧注册一个全局唯一的 ScheduleLabel。
- `system set X` 映射到 `#[derive(SystemSet)]`——同理，用于 `in_set` 分组与 `configure_sets`。
- 两者都是零字段声明，仅作为类型标签存在。

### 5.2 plugin — 装配单元

```
plugin CombatPlugin {
    // ── 类型注册：把脚本定义的类型注册到宿主的 type registry ──
    register component Health;
    register component Position;
    register component Dead;
    register resource CombatConfig;
    register message DamageEvent;

    // ── 资源初始化：用 impl Default for T 构造初始值 ──
    // 映射到 app.init_resource::<T>()
    init resource CombatConfig;
    init resource CombatStatistics;

    // ── 调度装配：把 system 挂到某个 ScheduleLabel 下 ──
    schedule Update {
        system resolve_aoe_explosions;

        // before/after 链式依赖
        system apply_knockback
            after resolve_aoe_explosions
            run_if(resource_exists::[CombatConfig]);

        // in_set 分组到 SystemSet
        system cleanup_dead
            in_set CombatSet
            before resolve_aoe_explosions;
    }

    // 自定义 label 同样可用
    schedule CombatTick {
        system resolve_aoe_explosions;
    }

    // ── 依赖其它 plugin：在当前 plugin 之前加载 ──
    // 映射到 app.add_plugins(OtherPlugin)
    use plugin MathPlugin;
}
```

#### plugin 内部子句

| 子句 | 语法 | Bevy 映射 | 说明 |
|---|---|---|---|
| 类型注册 | `register component/resource/message T;` | `app.register_type::<T>()` | 注册到 type registry；`message` 额外调用 `app.add_event::<T>()` |
| 资源初始化 | `init resource T;` | `app.init_resource::<T>()` | 调用 `impl Default for T` 构造 |
| 调度装配 | `schedule <Label> { ... }` | `app.add_systems(Label, ...)` | 内部用 `system` 子句挂系统 |
| plugin 依赖 | `use plugin X;` | `app.add_plugins(X)` | X 会在当前 plugin 之前加载 |

#### schedule 块内部的 system 子句

每条 `system` 子句引用一个已声明的 `system fn`，可选附加：

| 修饰 | 语法 | Bevy 映射 |
|---|---|---|
| 系统集 | `in_set <Set>` | `.in_set(Set)` |
| 排序 | `before <X>` / `after <X>` | `.before(X)` / `.after(X)`，可出现多次 |
| 条件 | `run_if(<expr>)` | `.run_if(condition)` |

- `system` 名是 `path`，可跨模块引用：`system combat::resolve_aoe`。
- `in_set` 可选，最多一次；`before/after` 可选，可多次；`run_if` 可选，最多一次。

### 5.3 app — 入口 / variant

`app` 块是项目的入口点，对应 Bevy 的 `App::new().add_plugins(...).run()`：

```
app ServerApp {
    use plugin combat::CombatPlugin;
    use plugin network::NetworkPlugin;
    init resource ServerConfig;
}

app ClientApp {
    use plugin combat::CombatPlugin;
    init resource ClientConfig;
}

app HeadlessApp {
    use plugin ServerPlugin;
    // 无客户端依赖——headless 服务器 variant
}
```

- `app` 内部只能 `use plugin X` 和 `init resource T`——不能再嵌套 `schedule` 块（调度必须通过 plugin 装配）。
- 每个 `app` 编译为一个独立的 `.bsc` 产物。
- 宿主 `app.add_plugins(ServerApp)` 后即可运行——等价于 Rust 端的 `App::new().add_plugins(ServerApp).run()`。

### 5.4 项目结构 — 多 app variant

一个项目可以有多个 app 入口，类似 Cargo 的 `[[bin]]`。在项目根的 `BevyScript.toml` 里声明：

```toml
[package]
name = "combat_game"

[[app]]
name = "server"
path = "app/server.bs"

[[app]]
name = "client"
path = "app/client.bs"

[[app]]
name = "headless"
path = "app/headless.bs"
```

每个 app 入口文件装配一组 plugin，共享同一个 mod 树：

```
// app/server.bs
mod combat;
mod network;

app ServerApp {
    use plugin combat::CombatPlugin;
    use plugin network::NetworkPlugin;
    init resource ServerConfig;
}
```

编译产物：

- `server.bsc` / `client.bsc` / `headless.bsc`——各自包含完整 mod 树，入口不同。
- 宿主按 variant 名加载对应的 `.bsc`。

### 5.5 自动注册边界

哪些声明需要显式 register / init，哪些自动：

| 声明 | 是否自动注册 | 说明 |
|---|---|---|
| `component T` | 自动（类型 reflect） | `app.register_type::<T>()` 在 plugin 加载时自动做 |
| `resource T` | 自动（类型 reflect） | 同上；`init resource` 是显式动作，仅用于需要插入默认值时 |
| `message T` | **显式 `register message T`** | 因为 `app.add_event::<T>()` 是一个动作，不是类型注册 |
| `value T` / `enum T` | 自动（类型 reflect） | 用于做 message payload / 字段类型时需要类型可见 |
| `system fn X` | 不注册——通过 `schedule` 块挂到 label | system 本身不是类型，是可调用单元 |

- **简单 plugin 仍然需要写 plugin 块**——但最少只需 `schedule { system X; }`。
- **message 必须显式 register**——因为事件队列需要 `app.add_event::<T>()` 显式初始化。
- **resource 默认值需要显式 `init resource`**——因为 VM 不知道你想要 `Default` 还是 `FromWorld`，也不替你决定何时插入。

---

## 6. 表达式语法速查

### 6.1 字面量

```
42                          // i32（默认）
3.14f                       // f32
true / false                // bool
"hello"                     // String
'a'                         // char
0xFF                        // hex u32
0b1010_1010                 // binary
0o755                       // octal
1_000_000                   // 下划线分隔
255u8                       // 带类型后缀
42usize                     // usize 后缀
v3(1.0, 2.0, 3.0)           // v3
v4(1.0, 0.0, 0.0, 1.0)      // v4
```

- 整数字面量支持十进制 / hex (`0x`) / binary (`0b`) / octal (`0o`) 四种前缀。
- 数字位之间允许下划线 `_` 分隔，便于读大数。
- 类型后缀：`u8` / `u16` / `u32` / `u64` / `usize` / `i8` / `i16` / `i32` / `i64`。

### 6.2 集合与字符串

```
vec!(1, 2, 3)              // Vec[i32]
map!(("a", 1), ("b", 2))   // Map[String, i32]
vec!()                     // 空 Vec
map!()                     // 空 Map
format!("{} + {} = {}", a, b, a + b)   // 插值字符串 → String
```

- `format!()` 是 BevyScript 的字符串插值原语——`{}` 位置参数 / `{:?}` debug 参数，对齐 Rust 的 `format!` 语义。
- `format!()` 的结果是一个 `String`，可直接传给 `log::info` 等接收 `String` 的 host 函数。

### 6.3 结构体与元组构造

```
Health { max: 100.0, value: 100.0 }   // 命名字段 struct
Position(1.0, 2.0)                     // tuple struct / variant
Dead                                   // unit component / variant
(1.0, 2.0)                             // tuple 表达式
()                                     // unit 值
```

### 6.4 方法调用与 postfix

```
hp.value.clamp(0.0, hp.max)            // 字段访问 + 方法调用
pos.0.distance_to(other.0)             // tuple 索引 + 方法
hp.is_full()                           // impl 块定义的方法
hp.take_damage(10.0)                   // mut self 方法
cmds.entity(e).remove::[Invulnerable]() // turbofish：`::[T]` 而非 `::<T>`
xs[0]                                   // 集合索引（Vec / Map / 固定数组）
xs["key"]                               // Map 索引
```

### 6.4.1 类型转换 `as`

`as` 用于数值类型之间的显式转换，对齐 Rust 的 `as` 表达式：

```
let x: i32 = 42;
let y: f32 = x as f32;          // i32 → f32
let z: u8 = 255u8;
let w: i64 = z as i64;          // u8 → i64（零扩展）
let truncated: i32 = 3.14f as i32;  // f32 → i32（截断）
```

- 优先级：比 `*` / `/` 更紧（一元之后），比 `+` / `-` 更松——所以 `a as f32 * b` 解析为 `(a as f32) * b`。
- 只允许基本数值类型之间转换（`i*` / `u*` / `f32` / `f64` / `usize` / `char`）；不支持 `as` 转换为复合类型或 trait 对象。
- VM 在字节码层面生成显式 cast 指令，按 Rust `as` 语义处理截断 / 符号扩展 / 浮点舍入。

### 6.5 trait 对象

当 `trait` 作为类型出现时，映射到 `Box<dyn Trait>`：

```
let d: Damageable = hp;                   // Box<dyn Damageable>
d.take_damage(5.0)
d.is_alive()
```

### 6.6 范围与迭代

```
for i in 0..10 { ... }                    // 半开区间 Range<usize>
for i in 0..=10 { ... }                   // 闭区间 RangeInclusive<usize>
let r = 0..n;                             // 范围也是表达式
```

### 6.7 match 表达式

```
let label = match faction {
    Faction::Player => "player",
    Faction::Enemy => "enemy",
    Faction::Neutral => "neutral",
    _ => "unknown",                       // 通配
};
```

### 6.8 模式

模式可用在 `let` / `for` / `match` / `if let` 的变量位置：

```
// tuple 模式
let (a, b) = (1.0, 2.0);

// struct 模式（完整字段）
let Point { x, y } = p;

// struct 模式（带字面匹配 + 其余忽略，`_` 通配）
match shape {
    Shape::Circle(r) => r,
    Shape::Rect(w, h) => w * h,
    Shape::Line(_, _) => 0.0,
    Shape::Empty => 0.0,
    _ => -1.0,
}

// enum variant 构造器模式
match opt {
    Some(x) => x,
    None => 0,
}

// mut binding 嵌在 pattern 内部
for (mut hp, pos, entity) in combatants { ... }
```

### 6.9 if let 表达式

```
let mult = if let Some(d) = difficulty {
    d.damage_multiplier
} else {
    1.0
};
```

---

## 7. 原语到 Bevy SystemParam 映射总表

| BevyScript 原语 | Bevy SystemParam | 备注 |
|---|---|---|
| `query { ... } where ...` | `Query<'w, 's, D, F>` | D=字段元组, F=过滤条件 |
| `param set ( ... )` | `ParamSet<(P1, P2, ...)>` | 互斥访问 |
| `writer T` | `MessageWriter<'_, T>` | 0.19: `EventWriter` |
| `reader T` | `MessageReader<'_, '_, T>` | 0.19: `EventReader` |
| `resource T` | `Res<'_, T>` | |
| `mut resource T` | `ResMut<'_, T>` | 0.19 需 `Mutable` |
| `resource ?T` | `Option<Res<'_, T>>` | |
| `mut resource ?T` | `Option<ResMut<'_, T>>` | |
| `commands` | `Commands<'_, '_>` | |
| `local T` | `Local<'_, T>` | 需 `Default` |
| `removed T` | `RemovedComponents<'_, '_, T>` | |
| `system_name` | `SystemName` | |
| `change_tick` | `SystemChangeTick` | |
| `non_send T` | `NonSend<'_, T>` | |
| `mut non_send T` | `NonSendMut<'_, T>` | |

### 装配层映射

| BevyScript | Bevy | 备注 |
|---|---|---|
| `schedule label X;` | `#[derive(ScheduleLabel)] struct X;` | 自定义调度标签 |
| `system set X;` | `#[derive(SystemSet)] struct X;` | 自定义系统集 |
| `plugin X { ... }` | `impl Plugin for X { fn build(&self, app) }` | 装配单元 |
| `app X { ... }` | `App::new().add_plugins(X).run()` | 入口 / variant |
| `register component/resource T;` | `app.register_type::<T>()` | 类型注册 |
| `register message T;` | `app.add_event::<T>()` | 事件队列初始化 |
| `init resource T;` | `app.init_resource::<T>()` | 用 `impl Default` |
| `use plugin X;` | `app.add_plugins(X)` | plugin 依赖 |
| `schedule <Label> { ... }` | `app.add_systems(Label, ...)` | 调度装配 |
| `system X in_set S` | `.in_set(S)` | 系统集归属 |
| `system X before/after Y` | `.before(Y)` / `.after(Y)` | 排序 |
| `system X run_if(expr)` | `.run_if(condition)` | 条件执行 |

### Query 字段映射

| 脚本写法 | Bevy QueryData |
|---|---|
| `hp: Health` | `&'static Health` |
| `mut hp: Health` | `&'static mut Health` |
| `hp: ?Health` | `Option<&'static Health>` |
| `mut hp: ?Health` | `Option<&'static mut Health>` |
| `entity: Entity` | `Entity` |

### Query Filter 映射

| 脚本写法 | Bevy QueryFilter |
|---|---|
| `T` | `With<T>` |
| `!T` | `Without<T>` |
| `A & B` | `(With<A>, With<B>)` |
| `A \| B` | `Or<(With<A>, With<B>)>` |
| `+T` | `Added<T>` | 本帧刚添加 |
| `~T` | `Changed<T>` | 本帧刚变更 |

### Trait / Impl 映射

| 脚本语法 | Rust 映射 | 备注 |
|---|---|---|
| `trait T { fn ... }` | `trait T { fn ... }` | 限制为 object safe |
| `impl T for Type` | `impl T for Type` | |
| `impl Type { fn ... }` | `impl Type { fn ... }` | 固有方法 |
| `self` (在方法签名中) | `&self` | 只读接收者 |
| `mut self` (在方法签名中) | `&mut self` | 可变接收者 |
| `move self` (在方法签名中) | `self` | 按值接收，破坏 object safety |
| `trait T` (作为类型使用) | `Box<dyn T>` | 动态分发 |

---

## 8. 0.19 前瞻

以下变更影响 VM 运行时策略，脚本语法本身不需要变动：

| 变更 | 影响 |
|---|---|
| `get_param` → `Result` | VM 参数获取需处理失败分支 |
| `validate_param` 移除 | 不再需要编译期校验 pass |
| `ResMut` 需 `Resource<Mutability = Mutable>` | `mut resource` 要求类型标记为 `Mutable` |
| `PopulatedMessageReader` | 可新增 `reader populated T` 原语 |
| `SmallVec<[T; N]>` 作为 param | 可支持 `SmallVec` 字段 |

---

## 9. 设计笔记

### 9.1 为什么参数列表用声明式而非位置式

Bevy Rust 端的 system 参数是位置式函数参数，可读性取决于命名。
bevyscript 用 `param_kind binding: type_spec` 的声明式格式，让每个参数的
**访问语义**（只读 / 可变 / 可选 / 互斥）在语法层面可见。

读一行 `mut resource stats: ?CombatStatistics` 就知道：
- 这是资源访问（`resource`）
- 可变（`mut`）
- 可选（`?`）
- 类型是 `CombatStatistics`
- 在 body 里叫 `stats`

### 9.2 为什么 `?` 放在类型前缀而非 `Option<T>` 包装

`?T` 比 `Option<T>` 更简洁，且在 query 字段中语义更清晰：
`hp: ?Health` 比 `hp: Option<Health>` 少一层嵌套感。
`?` 已经在类型系统中统一表示"可选"，不存在歧义。

### 9.3 为什么 filter 用 `&` 和 `|` 而非 `&&` 和 `||`

在 Bevy 中，filter tuple 表示 AND，`Or<(...)>` 表示 OR。
这些是**类型层面**的组合，不是运行时布尔运算。
用单字符 `&` / `|` 暗示这更接近位运算 / 类型组合，
而非短路求值的布尔逻辑。

### 9.4 为什么用 `message` 而非 `event`

对齐 Bevy 0.18 的 API 命名。0.19 改回 `Event`，但脚本端用 `message`
作为抽象层——VM 运行时按目标版本映射。

### 9.5 为什么有 `param set` 而非自动推断

Bevy 的 `ParamSet` 是手动标注的——编译器不检查两个 query 是否冲突，
因为借用冲突可能是运行时的（取决于实体是否同时匹配两个 query）。
脚本端保持同样的显式标注，不试图做编译期推断。

### 9.6 为什么用字节码 VM 而非 codegen

- **热重载零编译**：脚本变更只需重新编译为字节码（毫秒级），无需 Rust 编译器参与。
- **确定性执行**：VM 执行模型统一，便于调试、断点、单步、状态检查。
- **FFI 边界清晰**：VM 通过明确的 host API 调用 Bevy ECS，脚本端不直接接触 Rust 类型系统，安全性由 VM 保证。
- **跨平台部署**：字节码是平台无关的，同一份 `.bsc` 可在任何实现了 VM 的宿主上运行。

### 9.7 为什么关键字保留只限于控制流

类型声明 / system 参数 / 调度上下文用的关键字（`value` / `component` / `query` / `resource` /
`commands` / `local` / `register` / `after` / …）**不保留为标识符禁用词**——它们只在自己的语法
位置（`item` / `param_decl` / `schedule_item`）通过 `kw_*` 规则被识别，其它位置允许做字段名、
变量名、方法名。

这样 `entity: Entity`、`value: f32`、`local: SpatialCache` 这些常见字段名都不会与关键字冲突。
对比 Rust 的 `type`、`impl` 等硬保留字——BevyScript 选择了**上下文敏感**而非全局保留，
因为类型/参数关键字在语义上是名词，做字段名时含义不会真正混淆。

### 9.8 为什么 turbofish 用 `::[T]` 而非 `::<T>`

`<>` 在 BevyScript 中不作为泛型分隔符——所有泛型统一用 `[]`（见 1.2）。这带来三个好处：
1. **统一性**：类型位置和方法位置都用 `[]`，不混用 `<>` / `[]`。
2. **无歧义**：`<>` 在表达式里会和 `<` / `>` 比较运算符冲突，`[]` 不会。
3. **可读性**：`xs.first::[f32]()` 比 `xs.first::<f32>()` 更显眼。

### 9.9 为什么 `format!()` 而非字符串插值前缀（`$"..."` / `f"..."`）

BevyScript 已有 `vec!()` / `map!()` 作为集合构造宏。`format!()` 对齐这套约定：
- 同一个 `!` 宏调用范式；
- 直接复用 Rust `format!` 的 `{}` / `{:?}` 规范，零学习成本；
- 调用点显式，读代码能立刻看出这里有字符串构造，而非字面量。

### 9.10 为什么 `impl Trait for Type` 而非 `impl Trait as Type`

对齐 Rust——脚本端原则 4「不发明平行宇宙」要求语法形态与 Rust 一致。
`for` 在语义上是"为某类型实现 trait"，比 `as`（更多表示类型转换）更准确。

### 9.11 为什么 pattern 中 `mut` 是 per-binding 而非整模式

`for (mut hp, pos) in ...` 中，只有 `hp` 是可变引用，`pos` 仍是只读。
这是 Rust 的既有约定，BevyScript 保持一致：`mut` 在 pattern 内部按 binding 标注，
而非整体 `mut (hp, pos)`（后者会让两个 binding 都可变，与 Bevy 的 `QueryData` 字段粒度不匹配）。

### 9.12 为什么默认值用 `impl Default` 而非 inline `init { }` 块

之前版本考虑过在 `value` / `resource` 声明后追加 `init { field: val, ... }` 提供默认值，
但放弃：

1. **grammar 复杂度**：`init` 既是关键字又是块标识，在 `value X { ... } init { ... }` 中两个 `{ }`
   相邻容易让 parser / 人类读者混淆；尤其 resource 声明后紧跟 `init` 块时，与后续 item 的边界不清晰。
2. **与 Rust 故事一致**：Rust 的 `Default` 是独立 trait，通过 `impl Default for T` 提供——
   BevyScript 直接搬这套，不需要发明平行语法。
3. **可组合性**：`impl Default` 可以调用其它构造函数、做复杂逻辑，而 `init { }` 只能写字面赋值——
   后者是前者的子集，引入它只会多一套语义。
4. **`local` 参数的 `Default` 要求**自然由 `impl Default for T` 满足，不需要额外机制。

### 9.13 为什么不做 `while let`

Rust 有 `while let Pattern = expr { ... }`，但 BevyScript 不引入：

1. **语义对齐 Bevy，而非 Rust**：Bevy ECS 的迭代场景绝大多数是 `for x in query` / `for e in reader.read()`——
   用 `while let` 遍历 Bevy 迭代器并不比 `for` 更简洁。
2. **减少语法面积**：`while let` 与 `if let` + `loop` 的组合完全等价，但增加一条语法规则、
   一个关键字位置歧义（`while let Pattern = ...` 中 `=` 与赋值 `=` 的优先级需要特殊处理）。
3. **`if let` 已经覆盖条件解构**：`if let` 用于一次性分支解构；持续解构用 `loop { if let ... { } else { break } }`——
   虽然啰嗦但罕见，不为罕见场景加语法。

### 9.14 为什么 plugin / app / crate 三层而非扁平

BevyScript 把装配拆成三层：

- **crate**（项目）——对应 Rust crate，包含共享 mod 树，由 `BevyScript.toml` 声明。
- **plugin**——对应 `impl Plugin`，是可复用的装配单元。
- **app**——对应 `App::new().add_plugins(...).run()`，是入口 / variant。

为什么不把 plugin 和 app 合并（一个 plugin 直接跑）？

1. **对齐 Bevy 心智模型**：Bevy 用户已经习惯 plugin 是可复用单元，app 是启动入口。合并会让脚本端与 Rust 端的 plugin 不可互换。
2. **多 variant 自然支持**：一个项目可以声明多个 app，共享 mod 树但装配不同 plugin 集合——server / client / headless 是常见场景。如果只有 plugin 层，要么写多个项目（重复 mod），要么 plugin 间互相 `use`（失去入口概念）。
3. **plugin 可被 Rust 端复用**：脚本 plugin 编译为 `.bsc` 后，Rust 端可以 `app.add_plugins(ScriptPlugin)` 嵌入——这种情况下 app 层由 Rust 端管，脚本只负责 plugin。

### 9.15 为什么 message 必须显式 `register`，而 component / resource 自动

类型 reflect 注册是**类型存在性**的声明——只要 component / resource 类型在脚本里定义了，它的 `Reflect` 信息就需要在宿主 type registry 里可见，这是全局状态，不属于某个 plugin 的职责。所以 `register component T` 在 plugin 里**等价于 `app.register_type::<T>()`**，但 VM 在加载任何包含该类型的 plugin 时都会自动做这件事。

message 不同——`app.add_event::<T>()` 是一个**动作**：它在 `Events<T>` 资源里初始化事件队列。如果 VM 自动做，就无法区分"这个事件只在某些 plugin 启用时才需要队列"和"所有插件都需要队列"。所以 message 的 register 必须显式，让调用方决定。

同理 `init resource T` 是显式动作——`app.init_resource::<T>()` 会插入一个 `Default` 实例，是否插入由调用方决定（有些 resource 可能由宿主 Rust 端 `insert_resource` 提供初始值，不需要脚本的 `Default`）。

### 9.16 为什么 schedule 块不再有名字

之前版本 `schedule combat { ... }` 把 schedule 做成命名块，plugin 里用 `schedule combat;` 引用。但这混淆了两个概念：

1. **ScheduleLabel**（类型）——决定 system 挂到哪个调度通道（`Update` / `FixedUpdate` / 自定义）。
2. **system 集合**——一批要一起挂到某个 label 下的 system。

Bevy 只需要前者——`app.add_systems(Label, systems)`。命名 schedule 块相当于在脚本里发明了"命名 system 集合"概念，而 Bevy 没有这个——SystemSet 是不同概念（用于排序和条件分组）。

现在 `schedule <Label> { ... }` 直接把 system 挂到某个 label 下，不再有中间命名层。如果需要复用一组 system 装配，用 plugin——plugin 就是 Bevy 的复用单元。

### 9.17 为什么 query 迭代用结构化字段而非 tuple 解构

Rust 端 query 迭代返回 tuple：`for (hp, pos, entity) in query.iter() { ... }`。BevyScript 改为结构化对象：`for p in query { p.hp.value -= 10.0; }`。

理由：

1. **字段名即文档**：`p.hp` 比 tuple 的 `.0` 更自描述——读者不需要回看 query 声明来理解 `.0` 是什么。
2. **字段数变化时不破坏调用点**：query 加一个字段，tuple 解构的所有 `for (a, b, c)` 都要改；结构化访问只影响用到新字段的地方。
3. **编译器层面零成本**：query 迭代对象在 Rust 端就是 tuple，编译器把 `p.hp` 映射到 tuple 的对应位置——运行时零开销。
4. **与 query 声明对称**：query 用命名字段声明（`mut hp: Health, pos: Position`），迭代也用命名字段访问——形态一致。

### 9.18 为什么普通 SystemParam 不加前缀 keyword

`Commands`、`SystemName`、`SystemChangeTick` 等 SystemParam 没有专门 keyword，直接写 `name: Type`：

```
system foo (
    cmds: Commands,          // 无前缀 → 普通 param
    query items { ... },      // query keyword → 特殊
    resource config: Config,  // resource keyword → 特殊
)
```

理由：

1. **专门 keyword 留给有特殊语法的 param**：`query` 有 `{ fields } where filter` 子语法，`writer`/`reader`/`removed`/`local`/`resource`/`non_send` 需要声明获取 World 数据的方式。普通 param 没有这些，只是一个 `name: Type` 绑定。
2. **parser 友好**：ordered choice 把所有 keyword 开头的规则放前面，`identifier ~ t_colon ~ type_spec` 放最后兜底——无歧义。
3. **扩展性好**：未来新的 SystemParam 或用户自定义 SystemParam 直接用 `name: Type`，不需要加新 keyword。
4. **VM 查表决定获取方式**：`cmds: Commands` 的类型 `Commands` 在 VM 的 SystemParam registry 里注册了对应的获取方式（`Deferred<CommandQueue>` + `&Entities`），编译器/VM 用类型查表即可。

### 9.19 未来扩展空间

以下能力当前未纳入但留有扩展余地：

- **自定义 SystemParam**：类似 `#[derive(SystemParam)]`，可扩展
  `param group` 语法组合多个参数。
- **`Single` / `Populated`**：单实体查询和存在性检查。
  ```
  query single player { mut hp: Health } as Single,
  query populated enemies { pos: Position } as Populated,
  ```
- **`if` 条件参数**：对齐 `If<T>` SystemParam。
- **Asset 订阅**：`asset reader T` → `AssetEventReader<T>`。
- **观察者 (Observer)**：Bevy 0.16+ 的触发式系统。
  ```
  observer on Insert<Health> (entity: Entity) { ... }
  ```
- **SystemSet 分组**：
  ```
  system_set combat {
      system resolve_aoe_explosions;
      system apply_knockback;
  } in Update;
  ```
- **跨系统共享查询**：类似自定义 SystemParam，用 `param group` 封装常用查询组合。
  ```
  param group AliveCombatants {
      query alive {
          mut hp: Health,
          pos: Position,
          faction: Faction,
      } where !Dead & !Invulnerable
  }

  system heal_system (alive: AliveCombatants) { ... }
  ```

---

## 10. VM 架构

### 10.1 编译管线

```
源码 (.bs)
  → 语法树 (AST)
  → 语义分析 + 类型检查
  → 字节码 (.bsc)
  → VM 执行
```

- 前端（解析→AST→类型检查）在脚本侧完成，产出平台无关的字节码。
- 字节码是自描述的：包含类型注册表、system 签名、调度元数据、函数体指令序列。
- VM 启动时加载字节码模块，完成类型注册和 system 绑定。

### 10.2 VM 执行模型

VM 是基于栈的字节码解释器：

- **操作数栈**：表达式求值的临时存储。
- **局部变量表**：每个 system 调用帧的局部变量，按索引访问。
- **寄存器映射**：`param_kind binding` 声明的参数在帧初始化时绑定到局部变量槽位。

```
// 脚本
let total = hp.value + config.damage_falloff;

// 字节码（示意）
LOAD_PARAM    hp          // 将 query 参数 hp 压栈
GET_FIELD     value       // 读取字段
LOAD_PARAM    config      // 将 resource 参数 config 压栈
GET_FIELD     damage_falloff
FADD                     // 浮点加法
STORE_LOCAL   total       // 存入局部变量
```

### 10.3 Host API — ECS 操作边界

VM 不直接操作 World，而是通过 host API 发起请求。host API 是一组由 Rust 侧实现的函数表：

| 指令类别 | 示例 | 说明 |
|---|---|---|
| 查询迭代 | `query_iter`, `query_next` | 遍历 query 结果 |
| 组件读写 | `get_component`, `set_component` | 按实体 + 组件 ID 访问 |
| 资源读写 | `get_resource`, `set_resource` | 按资源 ID 访问 |
| 命令 | `cmd_insert`, `cmd_remove`, `cmd_spawn` | 延迟写入 Commands |
| 消息 | `message_write`, `message_read_next` | 事件读写 |
| 实体操作 | `entity_get`, `entity_despawn` | 实体生命周期 |
| 类型注册 | `register_component`, `register_resource` | plugin 初始化时调用 |

- 每次 system 执行时，VM 从 Bevy 获取 `SystemParam` 集合，将其映射为帧的参数槽位。
- 组件 / 资源的访问通过 ComponentId / ResourceId 间接寻址，不直接持有 Rust 引用。
- 可变借用通过"借出—归还"协议在指令级别管理：`GET_FIELD` 获取的引用在下次 `STORE` 或循环迭代时自动归还。

### 10.4 热重载

```
源码变更 → 重新编译字节码 → VM 热替换模块 → 下一帧生效
```

- VM 以模块为粒度管理字节码。热重载时卸载旧模块、加载新模块。
- 已注册的类型 (component / resource / message) 不受热重载影响——它们的 ComponentId 在 World 中持久存在。
- system 的调度注册在热重载时更新：旧 system 函数体被替换为新的字节码入口，调度位置不变。
- `local` 参数的状态在热重载时重置（因为 `Local` 的 `Default` 语义）。

### 10.5 字节码格式概览

```
Module {
    header: { version, bevy_target }
    type_table: [TypeDecl]          // component / resource / message / value / enum 声明
    trait_table: [TraitDecl]        // trait 定义
    impl_table: [ImplDecl]          // impl 绑定
    system_table: [SystemDecl]      // system 签名 + 调度元数据
    schedule_table: [ScheduleDecl]  // schedule 定义
    plugin_table: [PluginDecl]      // plugin 注册声明
    functions: [Function {           // 函数体
        name: str
        params: [ParamSlot]
        locals: u16
        code: [Instruction]
    }]
}
```

- 字节码文件后缀：`.bsc`（BevyScript Compiled）。
- `version` 字段用于字节码兼容性检查。
- `bevy_target` 标注目标 Bevy 版本（如 `0.18` / `0.19`），VM 据此选择 host API 映射策略。