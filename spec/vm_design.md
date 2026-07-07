# BevyScript VM 设计 — 值模型与访问层

> 本文定义 VM 的**值表示**与**聚合访问层**。范围限定在:script 自有值与 host
> reflect 值的统一表示、字段/元素访问 opcode、跨界转换规则。
>
> **本轮覆盖的 reflect 形态**:struct、tuple / tuple-struct、定长 array、enum(读 +
> match + unit variant 重写)。
>
> **明确推迟到后续轮次**:
> - World 绑定、SystemParam 取参、query 迭代、借用归还协议(只留接口,不实现);
> - `Vec` / `List` / `Map` 运行时下标与键(动态投影);
> - enum 带 payload 的 variant 重写(`= Shape::Circle(5.0)`)。
>
> 目标 Bevy 版本:`bevy_reflect 0.18`。下文引用的 reflect API 均以 0.18 为准。

---

## 1. 值的三种 form

VM 栈是 `Vec<u64>`,每个槽位是一个 64-bit raw word。**运行时栈字不带 tag** ——
沿用现有"opcode 携带类型、零运行时类型分派"的纪律。一个值在编译期就确定属于
以下三种 form 之一,由类型检查器决定,opcode 据此分流:

| form | 栈上 u64 表示 | 数据存放 | 典型来源 |
|---|---|---|---|
| **Scalar** | 值本身的 bits(i32 / f32 / bool / Entity …) | 栈字内 | 字面量、算术结果、读出的叶子字段 |
| **VmRef** | VM 堆地址(u32,高位 0) | linear memory | 脚本自有 `value` / tuple / 定长数组 |
| **HostRef** | ref 表句柄(u32 index,见 §3) | World / arena 中的 reflect 对象 | query / resource 取参产生 |

编译器永远知道一个表达式是哪种 form,所以 `a.field` 编译成 `MemLoadOff`(VmRef)
还是 `HostFieldIdx`(HostRef)是**编译期决定**,运行时无需探测。这保留了现有架构
最核心的性质:opcode 即类型。

### 1.1 为什么不做运行时 tag

带 tag 的 union value 会让每个算术 / 访问 opcode 都要先 match tag 再分派,违背
"opcode 即类型"。编译期 form 分流把这个开销移到编译期,运行时零成本。代价是
编译器必须完整掌握每个表达式的 form —— 这本就是类型检查器的产出。

---

## 2. HostRef:根句柄 + 字段路径(重寻址,不存 Rust 引用)

reflect 路线的硬约束:`field_at_mut(i)` 返回 `Option<&mut dyn PartialReflect>`,
带生命周期,**不能存进 VM 栈**(过不了借用检查,也跨不了指令边界)。

因此 HostRef 不是"指向子字段的指针",而是一份**可重新寻址的描述**:

```
HostRef = { root: HostSlot, path: Vec<PathSeg> }
```

- `root`:access 层中一个 reflect 根的标识。本轮 = arena slot;World 轮 = 某
  component 实例 / resource 的标识(接口不变)。
- `path`:从 root 到目标的投影链。每段是一个下标(`field_at` 的 index)。

每次真正读写时,access 层从 `root` 取 `&mut dyn Reflect`,按 `path` 逐级 walk 到
目标,再 downcast 成叶子标量。**中间不持有引用,每次重新 walk。** 引用的存活范围
= 单条访问指令内 —— 这正是后续借用归还协议的天然形态。

### 2.1 PathSeg 只需一种:index

struct 字段、tuple-struct / tuple 元素、定长 array 元素、enum payload 字段,在
reflect 上都用 `field_at(index)` / `get(index)` 形态的**下标**访问。因此 `PathSeg`
本轮只有一种变体:`Field(u16)`。

walk 时这一级节点是 Struct 还是 Enum,由 walk 过程中 `reflect_ref()` 的实际 kind
决定 —— path 段本身不携带类型。这让 §3 的句柄模型对所有形态零成本复用。

> List / Map 的运行时下标(`xs[k]`)和 Map 键不是编译期 index,需要 `PathSeg::Index`
> / `PathSeg::Key` 变体,推迟到动态投影轮次。

---

## 3. ref 表:HostRef 的物理编码

64-bit 栈字装不下任意长 path。方案:**HostRef 栈字是 access 层"ref 表"的 u32 index。**
ref 表存放 `{ root, path }` 记录。

```
struct RefTable {
    entries: Vec<HostRef>,   // { root: HostSlot, path: Vec<PathSeg> }
}
```

- 投影(§4 的 `HostFieldIdx`)= 读出父 HostRef、追加一段 path、登记为新 entry、
  push 其 index。
- **作用域生命周期 —— watermark / truncate**:ref 表是**栈式**的,不是只在 run 末
  清空。每进入一个作用域(循环体一次迭代、一个语句块)记录当前表长作为 watermark,
  作用域结束时 `truncate` 回该 watermark。这样 `for p in query { p.hp.value -= 1 }`
  跑 N 个实体,每次迭代 push 的 entry 在迭代末被截回,ref 表长度**不随实体数增长**,
  稳定在"单次迭代最大投影深度"量级。
  - 反例(已否决):若作用域 = 整个 run,循环体内每次投影都 push 而从不回收,ref
    表会线性涨到数千条 —— 热循环内存无界。watermark 方案消除这一点。
  - 编译器为每个引入新作用域的结构(loop body / block)在入口发 `RefMark`、出口发
    `RefTruncate`(或由 VM 在 frame / 迭代边界隐式管理)。具体 opcode 形态见 §5。
- HostRef 句柄因此天然是作用域局部的,**不允许跨作用域存活** —— 这是借用归还协议
  的雏形。
- 句柄失效检测:可选地给 ref 表加 generation,跨作用域使用已 truncate 的旧句柄时
  报错而非读到错误数据。本轮可省略,World 轮再加。

> 备选方案(已否决):把 depth ≤ 3 的 path 直接打包进 u64。简单但堵死嵌套深度,
> 且无法承接 List/Map 的动态段。ref 表方案对深度无限制,且生命周期语义更清晰。

---

## 4. 访问层 trait

把 reflect 读写从 `HostArena` 的具体实现抽成 trait。本轮用 arena 实现,World 轮
用 World 实现,**opcode 不动**。

```rust
/// 聚合值访问层。HostRef 在 ref 表中登记,这里按句柄解析。
trait HostAccess {
    // ---- 投影:派生子 HostRef(登记新 path,返回新句柄)----

    /// 静态字段 / 元素投影(struct 字段、tuple 元素、定长 array 元素、
    /// 已匹配 variant 的 payload 字段)。idx = field_at 下标。
    ///
    /// 对 enum 节点,`field` 投影的是**当前 active variant** 的 payload 字段
    /// (`Enum::field_at`)—— 因此 enum payload 投影**必须在 variant 已确认后**
    /// 进行(见 §5 `HostVariantMatch`)。对错误 variant 投影会因 `field_at`
    /// 返回 `None` 而报错。
    ///
    /// # Errors
    /// root 失效、当前节点不是可下标聚合、idx 越界、或对 enum 的非 active
    /// variant 投影时返回 `VmError`。
    fn field(&mut self, r: HostRef, idx: u16) -> Result<HostRef, VmError>;

    // ---- 叶子标量读写 ----

    /// 解析 r 到叶子,按 ty downcast 读出 raw u64。
    ///
    /// # Errors
    /// 路径 walk 失败、或叶子类型与 ty 不符时返回 `VmError`。
    fn read_leaf(&self, r: HostRef, ty: ValType) -> Result<u64, VmError>;

    /// 解析 r 到叶子,按 ty 把 raw u64 写入。
    ///
    /// # Errors
    /// 同 `read_leaf`;此外目标只读时返回 `VmError`。
    fn write_leaf(&mut self, r: HostRef, ty: ValType, value: u64) -> Result<(), VmError>;

    // ---- enum ----

    /// 读当前 variant 的 index(`Enum::variant_index`)。
    /// 注:`Enum::variant_index()` 返回 `usize`,这里 `as u32` 收窄
    /// (variant 数远不会溢出 u32)。
    ///
    /// # Errors
    /// r 解析失败或目标不是 enum 时返回 `VmError`。
    fn variant(&self, r: HostRef) -> Result<u32, VmError>;

    /// 把目标整体重写为指定 unit variant。
    /// 内部从 enum 的 `TypeInfo` 取 variant_index → variant_name,
    /// 构造 `DynamicEnum::new_with_index(index, name, DynamicVariant::Unit)`,
    /// 再 `try_apply` 到目标。
    ///
    /// # Errors
    /// 目标不是 enum、variant 越界、或目标 variant 非 unit 形态时返回 `VmError`。
    fn set_unit_variant(&mut self, r: HostRef, variant: u32) -> Result<(), VmError>;
}
```

### 4.1 walk 的内部分派

`read_leaf` / `write_leaf` / `field` 内部都需要把 `{root, path}` walk 到目标节点。
walk 每一步按当前节点的 `reflect_ref()` kind 分派:

```
ReflectRef::Struct(s)      => s.field_at(idx) / field_at_mut
ReflectRef::TupleStruct(t) => t.field(idx)    / field_mut
ReflectRef::Tuple(t)       => t.field(idx)    / field_mut
ReflectRef::Array(a)       => a.get(idx)      / get_mut
ReflectRef::Enum(e)        => e.field_at(idx) / field_at_mut   // payload 字段
其它 kind                  => Err(不支持的聚合形态)
```

叶子的 downcast 复用现有 `reflect_to_raw` / `raw_to_reflect`(host.rs),只是改成
作用在 walk 末端的字段上。**但现有实现有两个落地前必修的缺口**:

- **类型覆盖不全**:现有版本只 downcast `i32 / i64 / u32 / u64 / f32 / f64 / bool /
  Entity`。Bevy 组件字段还大量用 `u8`(颜色通道)、`u16`、`i8`、`i16`、`usize` /
  `isize`、`char`。这些必须补进 downcast 表,否则对应字段访问会落到下一条的
  静默失败。`String` 等堆类型走另一条路径(跨界规则 §6),不在叶子标量内。
- **失败必须显式报错**:现有 `reflect_to_raw` 在类型不匹配时**静默返回 0**、
  `raw_to_reflect` 静默 no-op。这与 `HostAccess` trait 承诺的"类型不符返回 `VmError`"
  矛盾,会把布局/类型 bug 伪装成读到 0。落地时这两个函数必须返回 `Result`,叶子
  类型不在白名单时返回 `VmError`。

### 4.2 set_unit_variant 的 name 依赖

`DynamicEnum::new_with_index` 的签名是 `(variant_index, variant_name, variant)` ——
**即使按 index 也仍需要 variant name**。所以 access 层在重写 variant 时,必须能从
目标 enum 的 `TypeInfo`(`EnumInfo::variant_at(index)`)拿到 name。这要求目标
reflect 值能提供 `get_represented_type_info()` —— World 里的真实组件都满足。

---

## 5. Opcode

新增(host 聚合访问):

```
HostFieldIdx { field: u16 }          // pop HostRef, field(r, field), push 子 HostRef
HostReadLeaf  { ty: ValType }        // pop HostRef, read_leaf, push Scalar
HostWriteLeaf { ty: ValType }        // pop value, pop HostRef, write_leaf
HostVariant                          // pop HostRef, push variant index (u32)
HostVariantMatch { variant, target } // 见下方栈后置条件,镜像现有 EnumMatch
HostSetVariant { variant: u32 }      // pop HostRef, set_unit_variant

RefMark                              // 记录当前 ref 表长度为本作用域 watermark
RefTruncate                          // ref 表 truncate 回最近 watermark(作用域出口)
```

**`HostVariantMatch { variant, target }` 栈后置条件**(对齐现有 `EnumMatch`):

- 入口:pop 一个 HostRef。
- **匹配**(当前 variant == `variant`):**重新 push 该 HostRef**,fall through 到下一
  条指令。后续臂体用 `HostFieldIdx` 取 payload 字段并最终消费掉这个 HostRef。
- **不匹配**:**不 push 任何东西**,跳到 `target`(下一臂)。

因此两个分支的栈深一致(匹配 fall-through 后栈顶有 1 个 HostRef,臂体负责消费;
不匹配跳走后栈顶少了刚 pop 的 HostRef)。编译器须保证每条臂体最终把这个 HostRef
消费掉(读出标量或显式 Drop),使 match 表达式各臂结束时栈深一致。无默认臂且全不
匹配时,控制流落到 match 末尾,此时已 pop 的 HostRef 不再在栈上 —— 无泄漏。

保留 / 复用:

- 现有 `MemLoad*Off` / `MemStore*Off`(VmRef 路线)**完全保留,零改动**。
- 现有 `HostGetField { name_idx }` 降级为**回退路径**:仅当编译期解析不出 index
  的 host 类型(布局未知)才用,内部走 `field_mut(name)` 字符串查找。主路径全部
  走 index。
- enum payload 字段的读取**复用 `HostFieldIdx` + `HostReadLeaf`** —— `HostVariantMatch`
  匹配成功后,payload 访问退化成普通按 index 投影,不需要新 op。

### 5.1 字节码示例

`p.hp.value -= 1.0`(p.hp 是 World 里 Health 组件的 HostRef,value 是 f32 字段 0):

```
LocalGet p_hp          ; HostRef(Health 组件)
HostFieldIdx 0         ; 投影到 value 字段 → 子 HostRef
Dup                    ; 复制 HostRef(读 + 写各用一次)
HostReadLeaf F32       ; 读出 f32 标量
Const 1.0
F32Sub                 ; 栈:[HostRef, 结果]
HostWriteLeaf F32      ; 写回(消费 Dup 出的 HostRef 与结果)
```

`match shape { Shape::Circle(r) => r, Shape::Empty => 0.0, ... }`(shape 是 HostRef):

```
; unit variant 判别用 HostVariant 比较;带 payload 的 variant 用 HostVariantMatch 分流
LocalGet shape
HostVariantMatch { variant: CIRCLE, target: L_next }
  HostFieldIdx 0       ; Circle 的 payload 字段 0
  HostReadLeaf F32     ; 取 r
  Jump L_done
L_next:
  ... 其它臂 ...
L_done:
```

`t.faction = Faction::Enemy`(faction 是 World 组件里的 unit enum 字段):

```
LocalGet t_faction     ; HostRef(指向 faction 字段)
HostSetVariant { variant: ENEMY }
```

---

## 6. 跨界转换规则

消除现状"两套平面之间只能传标量"的局限,但本轮**只做安全子集**:

- **HostRef 叶子 → Scalar → VmRef 字段**:读出标量存进脚本自有 struct。已支持。
- **VmRef / Scalar → HostRef 叶子**:把脚本算出的标量写进 World 组件字段
  (`HostWriteLeaf`)。本轮支持。
- **聚合整体跨界**(把一个 component 整体拷进脚本 `value`,或反之):本轮**不做
  隐式深拷贝**,只支持逐字段读写。需要整体搬运时由 host fn 显式封装。
- 语言层因此有一条约束:脚本**不能**把一个 `&Health` 当成自有 `Health` move ——
  只能借用其字段。这正好倒逼出语言侧的引用 / 借用语义(由 borrow 设计承接)。

---

## 7. 编译期新依赖:host 类型的 reflect 布局

reflect 按 index 的代价:编译器要把 `health.value` 的 `value` 解析成 index 0,就
必须在**编译期**知道 `Health` 的字段顺序。

- **脚本自定义的** component / value / enum:字段顺序编译器自己掌握
  (现有 `TypeMap.struct_fields`,已编译成 `TypeLayout` 走 offset)。
- **host 侧(Rust 定义)的** reflect 类型:编译器需要一份**布局描述**喂入 ——
  每个类型的 `字段名 → index`、`variant 名 → index`、字段叶子 / 嵌套类型。

### 7.1 喂入形态:进程内动态导出

本轮采用**进程内动态导出**:编译器在宿主进程内运行,编译时宿主把
`&TypeRegistry` 传进来,编译器**直接遍历 reflect 的 `TypeInfo` 现场生成 layout**,
不经过任何序列化中间格式。

```rust
// 宿主侧:编译入口
let layout = HostLayout::from_registry(&type_registry);
compile(src, &layout);
```

- **优点**:零中间格式、零序列化 schema 维护;layout 永远和宿主真实类型同步
  (直接读 `StructInfo` / `EnumInfo`,不会过期)。
- **代价**:编译器这一轮**绑定宿主进程**,不符合 spec 远期"脚本侧独立编译、平台
  无关 `.bsc`"愿景。这是有意的起步取舍 —— 中间格式(静态清单文件)留到需要离线
  编译时再补,届时只需新增一个 `HostLayout` 的构造来源,编译器消费的 `HostLayout`
  数据结构不变。

### 7.2 HostLayout 数据结构

编译器消费的是一个**已脱离 reflect、纯数据**的结构(这样 §7.1 的"进程内"和未来
"静态文件"两种来源都归一到它):

```rust
/// 一个 host reflect 类型的编译期布局。按类型路径索引。
struct HostLayout {
    types: HashMap<String /* type_path */, HostTypeLayout>,
}

enum HostTypeLayout {
    /// struct / tuple-struct:有序字段。
    Struct { fields: Vec<HostField> },
    /// enum:有序 variant,每个 variant 自带 payload 字段表。
    Enum { variants: Vec<HostVariantLayout> },
}

struct HostField {
    /// struct 用字段名;tuple-struct 用 "0"/"1"… 的位置串(也可省名只留 index)。
    name: String,
    /// field_at 下标 —— 编译期解析的目标,落进 `HostFieldIdx { field }`。
    index: u16,
    /// 字段的类型形态,决定投影后是 read_leaf 还是继续 HostFieldIdx。
    ty: HostFieldTy,
}

enum HostFieldTy {
    /// 叶子标量 —— 投影到此即 `HostReadLeaf { ty }` / `HostWriteLeaf { ty }`。
    Leaf(ValType),
    /// 嵌套聚合 —— 投影后得到子 HostRef,需按其 type_path 继续解析。
    Nested(String /* type_path */),
    /// 编译期无法表示的形态(Vec/Map/Handle/String 等)——
    /// 本轮标记为 Opaque,字段访问回退到 host fn 或按名路径。
    Opaque,
}

struct HostVariantLayout {
    name: String,            // variant 名,落进 HostVariantMatch / HostSetVariant
    index: u16,              // variant 下标
    kind: HostVariantKind,   // Unit / Tuple / Struct
    fields: Vec<HostField>,  // payload 字段(unit 为空)
}
```

### 7.3 从 TypeRegistry 构造(进程内来源)

`HostLayout::from_registry` 遍历 registry 中每个注册类型的 `TypeInfo`,按 kind 填表。
依赖的 reflect 0.18 API 均已核实存在:

| HostLayout 字段 | reflect 0.18 来源 |
|---|---|
| struct 字段名 + 顺序 | `StructInfo::field_at(i) -> &NamedField`,`field_len()`,`NamedField::name()` |
| tuple-struct 字段 | `TupleStructInfo::field_at(i) -> &UnnamedField`(位置即 index) |
| 字段叶子类型 | `NamedField::ty() -> Type` / `type_info()`,映射到 `ValType` |
| enum variant 名 + 顺序 | `EnumInfo::variant_at(i) -> &VariantInfo`,`variant_len()`,`VariantInfo::name()` |
| variant 形态 | `VariantInfo::variant_type() -> VariantType`(Struct/Tuple/Unit) |

叶子类型映射:`NamedField::ty()` 的 `TypeId` 比对 `i8..u64 / f32 / f64 / bool / char /
Entity` → 对应 `ValType`(注意 §4.1 的标量白名单必须先补全)。比对不上的(`Vec<_>` /
`Handle<_>` / `String` / 自定义聚合)→ `Nested`(若是已注册 reflect 聚合)或 `Opaque`。

### 7.4 编译器如何用 HostLayout

字段访问 `a.f` 的编译分流(承接 §1 的 form 判定):

1. `a` 是 **VmRef**(脚本自有类型)→ 走现有 `TypeLayout` offset → `MemLoadOff`。
2. `a` 是 **HostRef**,且其类型在 `HostLayout` 里:
   - `f` 解析到 `HostField { index, ty }`。
   - `ty = Leaf(vt)` → `HostFieldIdx { index }` + `HostReadLeaf { vt }`(读)/
     `HostWriteLeaf { vt }`(写)。
   - `ty = Nested(_)` → `HostFieldIdx { index }`,子 HostRef 留栈续投影。
   - `ty = Opaque` → 回退:host fn 封装,或按名 `HostGetField { name_idx }`。
3. `a` 是 HostRef 但**类型不在 HostLayout**(布局未知)→ 整体回退按名
   `HostGetField { name_idx }`。

这样"按 index 主路径 + 按名回退"在编译器层面统一,运行时无探测。

---

## 8. 落地顺序

1. 文档化 `Value` 三 form 概念 + 编译器 form 分流(运行时栈字不变)。
2. **先补现有 `reflect_to_raw` / `raw_to_reflect` 的缺口**(§4.1):补全标量类型
   (u8/u16/i8/i16/usize/isize/char),并把静默返回 0 / no-op 改成返回 `Result`。
   这是后续所有访问的正确性地基,必须先做。
3. `HostAccess` trait;把现有 `HostArena` 改造成它的一个实现(arena root)。
4. ref 表(栈式 + watermark/truncate,§3)+ `HostRef` 句柄编码。
5. 新 opcode `HostFieldIdx / HostReadLeaf / HostWriteLeaf / HostVariant /
   HostVariantMatch / HostSetVariant / RefMark / RefTruncate`;旧 `HostGetField`
   降级为回退。
6. 编译器:作用域入口/出口发 `RefMark`/`RefTruncate`;`HostLayout::from_registry`
   (§7.3)+ 字段名 / variant 名 → index 解析 + form 分流(§7.4)。

---

## 9. 留给后续轮次的接口锚点

| 后续能力 | 本轮已留的锚点 |
|---|---|
| World 绑定 | `HostSlot` 为 opaque newtype;World 轮替换其内部为 `{entity, component_id}` / `resource_id`,trait 签名不变 |
| 借用归还 | ref 表"作用域结束清空" + HostRef 不跨 yield 存活的约定 |
| Vec/List/Map 动态投影 | `PathSeg` 预留 `Index` / `Key` 变体;新增 `HostIndex` / `HostMapGet` / `HostLen` opcode |
| enum payload variant 重写 | 新增 `HostSetVariantPayload { variant, argc }`,从栈取 argc 个 payload,挂值构造轮次 |
| 句柄失效检测 | ref 表 generation 字段(本轮可省) |
