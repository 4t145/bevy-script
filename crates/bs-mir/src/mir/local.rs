//! 局部变量 — MIR 中的栈槽。
//!
//! `Local(0)` 是返回值位置（`RETURN_PLACE`），
//! `Local(1..=arg_count)` 是函数参数，
//! 其余是用户变量和编译器生成的临时变量。

use bs_ast::span::Span;

use bs_types::ty::Ty;

use super::index_vec::Idx;

/// 局部变量 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Local(pub u32);

/// 返回值的位置。
pub const RETURN_PLACE: Local = Local(0);

impl Idx for Local {
    fn new(idx: usize) -> Self {
        Local(idx as u32)
    }
    fn index(self) -> usize {
        self.0 as usize
    }
}

impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if *self == RETURN_PLACE {
            write!(f, "_return")
        } else {
            write!(f, "_{}", self.0)
        }
    }
}

/// 局部变量声明信息。
#[derive(Debug, Clone)]
pub struct LocalDecl {
    /// 变量名 — 用户变量为源码名，临时变量为 `_N`。
    pub name: String,
    /// 变量类型 — lowering 时为 `Error`，类型检查后填充。
    pub ty: Ty,
    /// 是否为 `let mut` 绑定。
    pub mutable: bool,
    /// 是否为函数参数。
    pub is_param: bool,
    /// Whether this local holds a host `HostRef` handle at runtime rather than
    /// a VM value/address. Set for a system's World-backed parameters (resource
    /// bindings, query rows, …): field access on them compiles to host reflect
    /// opcodes even when the component/resource type is script-defined.
    pub host_backed: bool,
    /// 源 span — 用于诊断。
    pub span: Span,
}

impl LocalDecl {
    /// 创建一个用户变量声明。
    pub fn user(name: String, mutable: bool, span: Span) -> Self {
        Self {
            name,
            ty: Ty::Error,
            mutable,
            is_param: false,
            host_backed: false,
            span,
        }
    }

    /// 创建一个函数参数声明。
    pub fn param(name: String, span: Span) -> Self {
        Self {
            name,
            ty: Ty::Error,
            mutable: true,
            is_param: true,
            host_backed: false,
            span,
        }
    }

    /// 创建一个临时变量声明。
    pub fn temp(span: Span) -> Self {
        Self {
            name: String::new(),
            ty: Ty::Error,
            mutable: true,
            is_param: false,
            host_backed: false,
            span,
        }
    }
}
