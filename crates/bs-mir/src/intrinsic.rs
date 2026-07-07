//! Intrinsic function table.
//!
//! `#[intrinsic] fn i32_add(a: i32, b: i32) -> i32;` declares a function
//! whose "implementation" is a compiler built-in. When the MirBuilder
//! encounters a call to an intrinsic function, it **does not** emit a
//! `TerminatorKind::Call` — instead, it expands the call directly into
//! the corresponding `Rvalue` or `TerminatorKind`.
//!
//! This keeps intrinsics transparent in MIR: the MIR sees a `BinaryOp`,
//! not a function call. Codegen doesn't need to know about intrinsics
//! at all.
//!
//! # Naming convention
//!
//! Intrinsic names follow `<type>_<op>` (e.g. `i32_add`, `f32_mul`,
//! `bool_not`). The type prefix is informational — the MirBuilder
//! trusts the TypeChecker for type correctness.

use bs_ast::expr::{BinaryOp, UnaryOp};

/// What an intrinsic call expands to during MIR lowering.
#[derive(Debug, Clone, Copy)]
pub enum IntrinsicExpansion {
    /// Expands to `Rvalue::BinaryOp(op, (lhs, rhs))`.
    BinaryOp(BinaryOp),
    /// Expands to `Rvalue::UnaryOp(op, operand)`.
    UnaryOp(UnaryOp),
}

/// Look up an intrinsic by function name.
///
/// Returns `Some(IntrinsicExpansion)` if `name` is a registered intrinsic,
/// `None` otherwise.
///
/// # Examples
///
/// ```
/// use bs_mir::intrinsic::lookup;
/// use bs_ast::expr::BinaryOp;
/// assert!(matches!(lookup("i32_add"), Some(_)));
/// assert!(lookup("not_an_intrinsic").is_none());
/// ```
pub fn lookup(name: &str) -> Option<IntrinsicExpansion> {
    let expansion = match name {
        // ===== Arithmetic =====
        "i8_add" | "i16_add" | "i32_add" | "i64_add" | "u8_add" | "u16_add" | "u32_add"
        | "u64_add" | "f32_add" | "f64_add" => IntrinsicExpansion::BinaryOp(BinaryOp::Add),

        "i8_sub" | "i16_sub" | "i32_sub" | "i64_sub" | "u8_sub" | "u16_sub" | "u32_sub"
        | "u64_sub" | "f32_sub" | "f64_sub" => IntrinsicExpansion::BinaryOp(BinaryOp::Sub),

        "i8_mul" | "i16_mul" | "i32_mul" | "i64_mul" | "u8_mul" | "u16_mul" | "u32_mul"
        | "u64_mul" | "f32_mul" | "f64_mul" => IntrinsicExpansion::BinaryOp(BinaryOp::Mul),

        "i8_div" | "i16_div" | "i32_div" | "i64_div" | "u8_div" | "u16_div" | "u32_div"
        | "u64_div" | "f32_div" | "f64_div" => IntrinsicExpansion::BinaryOp(BinaryOp::Div),

        "i8_rem" | "i16_rem" | "i32_rem" | "i64_rem" | "u8_rem" | "u16_rem" | "u32_rem"
        | "u64_rem" | "f32_rem" | "f64_rem" => IntrinsicExpansion::BinaryOp(BinaryOp::Rem),

        // ===== Comparison =====
        "i8_eq" | "i16_eq" | "i32_eq" | "i64_eq" | "u8_eq" | "u16_eq" | "u32_eq" | "u64_eq"
        | "f32_eq" | "f64_eq" | "bool_eq" => IntrinsicExpansion::BinaryOp(BinaryOp::Eq),

        "i8_ne" | "i16_ne" | "i32_ne" | "i64_ne" | "u8_ne" | "u16_ne" | "u32_ne" | "u64_ne"
        | "f32_ne" | "f64_ne" | "bool_ne" => IntrinsicExpansion::BinaryOp(BinaryOp::Ne),

        "i8_lt" | "i16_lt" | "i32_lt" | "i64_lt" | "u8_lt" | "u16_lt" | "u32_lt" | "u64_lt"
        | "f32_lt" | "f64_lt" => IntrinsicExpansion::BinaryOp(BinaryOp::Lt),

        "i8_le" | "i16_le" | "i32_le" | "i64_le" | "u8_le" | "u16_le" | "u32_le" | "u64_le"
        | "f32_le" | "f64_le" => IntrinsicExpansion::BinaryOp(BinaryOp::Le),

        "i8_gt" | "i16_gt" | "i32_gt" | "i64_gt" | "u8_gt" | "u16_gt" | "u32_gt" | "u64_gt"
        | "f32_gt" | "f64_gt" => IntrinsicExpansion::BinaryOp(BinaryOp::Gt),

        "i8_ge" | "i16_ge" | "i32_ge" | "i64_ge" | "u8_ge" | "u16_ge" | "u32_ge" | "u64_ge"
        | "f32_ge" | "f64_ge" => IntrinsicExpansion::BinaryOp(BinaryOp::Ge),

        // ===== Logical =====
        "bool_and" => IntrinsicExpansion::BinaryOp(BinaryOp::And),
        "bool_or" => IntrinsicExpansion::BinaryOp(BinaryOp::Or),

        // ===== Unary =====
        "i8_neg" | "i16_neg" | "i32_neg" | "i64_neg" | "u8_neg" | "u16_neg" | "u32_neg"
        | "u64_neg" | "f32_neg" | "f64_neg" => IntrinsicExpansion::UnaryOp(UnaryOp::Neg),

        "bool_not" => IntrinsicExpansion::UnaryOp(UnaryOp::Not),

        _ => return None,
    };
    Some(expansion)
}
