//! 借用记录 — loan 的创建、存储和查询。
//!
//! 每当 MIR 中出现 `Rvalue::Ref(kind, place)`，就创建一个 [`Borrow`] 记录。
//! 借用检查器通过 [`BorrowTable`] 查询借用的信息。

use bs_ast::span::Span;

use super::super::local::Local;
use super::super::place::Place;
use super::super::rvalue::BorrowKind;

/// 借用 ID — 在一个 `Body` 中唯一标识一个借用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BorrowId(pub u32);

/// 借用的归属 — loan 附加到哪个变量上。
///
/// 在 Polonius 中，origin 等价于 lifetime。我们没有 lifetime 参数，
/// 所以 origin 就是"持有引用的变量"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// `let r = &x;` — r 是 origin。
    /// origin 活跃性 = r 的 NLL 活跃性。
    Var(Local),
    /// `foo(&x)` — 临时借用，不存储到变量。
    /// 活跃性 = 仅在当前表达式内，不跨语句传播。
    Temporary(u32),
}

impl Origin {
    /// 获取 origin 对应的 Local（如果是 Var）。
    pub fn as_local(&self) -> Option<Local> {
        match self {
            Origin::Var(l) => Some(*l),
            Origin::Temporary(_) => None,
        }
    }
}

/// 一个借用记录 — 创建于 `Rvalue::Ref`。
#[derive(Debug, Clone)]
pub struct Borrow {
    /// 唯一 ID。
    pub id: BorrowId,
    /// 被借的 place（如 `x`、`x.field`）。
    pub place: Place,
    /// 共享 `&` 或可变 `&mut`。
    pub kind: BorrowKind,
    /// 归属的 origin — 持有引用的变量。
    pub origin: Origin,
    /// 源 span — 诊断用。
    pub span: Span,
}

/// 所有借用的表。
#[derive(Debug, Clone, Default)]
pub struct BorrowTable {
    borrows: Vec<Borrow>,
}

impl BorrowTable {
    /// 注册一个新借用，返回其 ID。
    pub fn register(&mut self, mut borrow: Borrow) -> BorrowId {
        let id = BorrowId(self.borrows.len() as u32);
        borrow.id = id;
        self.borrows.push(borrow);
        id
    }

    /// 按 ID 查询借用。
    pub fn get(&self, id: BorrowId) -> &Borrow {
        &self.borrows[id.0 as usize]
    }

    /// 迭代所有借用。
    pub fn iter(&self) -> impl Iterator<Item = &Borrow> {
        self.borrows.iter()
    }

    /// 借用数量。
    pub fn len(&self) -> usize {
        self.borrows.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.borrows.is_empty()
    }
}
