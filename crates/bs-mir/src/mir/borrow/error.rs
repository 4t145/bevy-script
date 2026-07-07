//! 借用检查错误类型。

use bs_ast::span::Span;

use super::super::local::Local;
use super::super::place::Place;
use super::borrow_table::Borrow;

/// 借用检查的结果。
pub type BorrowResult = Vec<BorrowError>;

/// 借用检查错误。
#[derive(Debug, Clone)]
pub enum BorrowError {
    /// 两个 `&mut` 同一 place（或重叠 place）。
    MultipleMutBorrows {
        place: Place,
        span: Span,
        existing: Borrow,
    },
    /// `&mut` 和 `&` 冲突。
    MutImmutConflict {
        place: Place,
        span: Span,
        existing: Borrow,
    },
    /// 写或移动被借用的 place。
    MoveWhileBorrowed {
        place: Place,
        span: Span,
        borrow: Borrow,
    },
    /// 使用已移动的值（非 Copy 类型）。
    UseOfMovedValue { place: Place, span: Span },
    /// 赋值给不可变 binding。
    AssignToImmutable { local: Local, span: Span },
    /// 通过 `&T` 写入。
    WriteThroughSharedRef { place: Place, span: Span },
    /// 引用逃逸 — 函数返回了一个指向局部变量的引用。
    /// 局部变量在函数返回后销毁，返回的引用会悬垂。
    /// 返回的引用只能来自函数参数（调用者保证存活）。
    EscapedReference {
        /// 被引用的局部变量。
        local: Local,
        span: Span,
    },
}
