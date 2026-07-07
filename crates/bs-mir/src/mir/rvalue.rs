//! Rvalue — 赋值语句的右侧。
//!
//! Rvalue 是 MIR 中"计算出一个值"的操作。它被赋值给一个 `Place`：
//!
//! ```text
//! place = rvalue
//! ```
//!
//! Rvalue 的操作数是 `Operand` — 可以是 `Copy(place)`、`Move(place)` 或
//! `Constant(literal)`。

use bs_ast::expr::{BinaryOp, UnaryOp};
use bs_ast::ident::Ident;
use bs_ast::literal::Literal;
use bs_resolve::DefId;

use bs_types::ty::Ty;

use super::place::Place;

/// 借用类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BorrowKind {
    /// `&T` — 共享借用。
    Shared,
    /// `&mut T` — 可变借用。
    Mutable,
}

/// 赋值右侧 — 计算出一个值并赋给 place。
#[derive(Debug, Clone)]
pub enum Rvalue {
    /// `place` — 直接使用一个值。
    Use(Operand),
    /// `&place` 或 `&mut place` — 创建引用。
    Ref(BorrowKind, Place),
    /// `a + b`、`a && b` 等。
    BinaryOp(BinaryOp, Box<(Operand, Operand)>),
    /// `!x`、`-x`。
    UnaryOp(UnaryOp, Operand),
    /// `expr as Ty` — 类型转换。
    Cast(Operand, Ty),
    /// 元组 / 集合构造。
    Aggregate(AggregateKind, Vec<Operand>),
    /// `Type { field: val, ... }` — 结构体字面量。
    StructLit(DefId, Vec<(Ident, Operand)>),
    /// `f"hello {name}"` — 字符串拼接。
    /// 操作数列表交替为文本常量和插值表达式结果。
    /// 后端将每个操作数转为 String 然后拼接。
    StringConcat(Vec<Operand>),
    /// Open a query cursor — `QueryIter { query_idx }`. Produces the cursor
    /// handle for `for p in query`.
    QueryIter { query_idx: u16 },
    /// Advance a query cursor, yielding whether a row exists — `QueryNext`.
    /// The operand is the cursor place.
    QueryNext(Operand),
    /// Project a query cursor's current row to field `field`'s component
    /// `HostRef` — `QueryRowField`. The operand is the cursor place.
    QueryRowField { cursor: Operand, field: u16 },
    /// Random-access a query by entity — `query.get(entity)` (Bevy's
    /// `Query::get`). The operand is the entity; produces a single-row cursor
    /// handle positioned at that entity, or a sentinel when the entity doesn't
    /// match. Wrapped into an `Option` row-view by the lowering.
    QueryGet { query_idx: u16, entity: Operand },
    /// Record a deferred entity spawn — `cmds.spawn(component)` (Bevy's
    /// `Commands::spawn`). `component` is the linear-memory address of the
    /// built component value; `component_def` is its script type. Produces an
    /// `EntityCommands` handle (a `u32`) for chaining `.insert` / `.despawn`.
    CmdSpawn {
        component_def: DefId,
        component: Operand,
        /// When the component literal ended in `..default()`, the names of the
        /// fields the script actually set — so the host applies only those onto
        /// the type's default. `None` means all fields were set (full value).
        set_fields: Option<Vec<String>>,
    },
    /// `cmds.entity(e)` (Bevy's `Commands::entity`) — an `EntityCommands` handle
    /// targeting an existing entity. The operand is the entity id.
    CmdEntity { entity: Operand },
    /// `ec.insert(component)` on an `EntityCommands` handle (Bevy's
    /// `EntityCommands::insert`). `handle` is the target; `component` is the
    /// built component's address. Produces the same handle (chainable).
    CmdInsert {
        handle: Operand,
        component_def: DefId,
        component: Operand,
        /// See [`Rvalue::CmdSpawn::set_fields`].
        set_fields: Option<Vec<String>>,
    },
    /// `ec.despawn()` on an `EntityCommands` handle (Bevy's
    /// `EntityCommands::despawn`). `handle` is the target.
    CmdDespawn { handle: Operand },
    /// Write a message — `writer.write(msg)` (Bevy's `MessageWriter::write`).
    /// `value` is the linear-memory address of the built message; `message_def`
    /// is its script type. Appended to the shared message buffer.
    MsgWrite { message_def: DefId, value: Operand },
}

/// 聚合构造的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateKind {
    /// `(a, b, c)`
    Tuple,
    /// `vec!(...)`
    Vec,
    /// `map!(...)`
    Map,
    /// 枚举变体构造 —— `Faction::Player`（无 payload）、`Shape::Circle(r)`
    /// （tuple payload）、`Line { x, y }`（named payload）。
    /// 操作数是 payload 字段（声明顺序）；unit 变体无操作数。
    Enum {
        /// 变体在枚举声明中的索引，写入 enum 内存布局的 tag 槽。
        variant_idx: u32,
    },
}

/// 操作数 — rvalue 的参数。
#[derive(Debug, Clone)]
pub enum Operand {
    /// 从 place 拷贝（Copy 类型）。
    Copy(Place),
    /// 从 place 移动（非 Copy 类型）。
    Move(Place),
    /// 常量字面量。
    Constant(Literal),
    /// 函数引用 — 用于 `TerminatorKind::Call` 的 `func` 字段。
    FnPtr(DefId),
    /// 方法引用 — receiver 类型 + 方法名。
    /// 用于 `a.foo(x)` 形式的方法调用，后端通过 `(type_def_id, method_name)`
    /// 查方法表分派。receiver 作为第一个参数传入 `args`。
    Method {
        type_def_id: DefId,
        method_name: Ident,
    },
}

impl Operand {
    /// 从 place 创建 Copy 或 Move，取决于类型是否 Copy。
    /// 类型检查前默认为 Copy。
    pub fn from_place(place: Place) -> Self {
        // 类型检查后才能确定 Copy/Move，lowering 阶段先用 Copy。
        Operand::Copy(place)
    }
}
