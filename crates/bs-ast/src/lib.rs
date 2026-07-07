//! BevyScript AST — typed syntax tree produced from pest `Pairs<Rule>`.
//!
//! Pipeline: `.bs` source → [`parse`] → [`Module`] (AST root).
//! The AST preserves source spans for diagnostics; it is lossless with respect
//! to the grammar (every grammar production has an AST node or is folded into
//! one).
//!
//! Module layout mirrors the grammar sections:
//! - [`ident`] — identifiers, paths
//! - [`literal`] — integer / float / bool / string / char literals
//! - [`r#type`] — type specifications (`?T`, `@T`, `Vec[T]`, tuples, …)
//! - [`pattern`] — match / let / for patterns
//! - [`expr`] — expression hierarchy
//! - [`stmt`] — statements (let / if / for / while / return / break / continue)
//! - [`item`] — top-level declarations (value / component / enum / resource / …)
//! - [`system`] — system declarations and system parameters
//! - [`schedule`] — schedule_label / system_set / plugin / app

pub mod expr;
pub mod ident;
pub mod item;
pub mod literal;
pub mod parser;
pub mod pattern;
pub mod schedule;
pub mod span;
pub mod stmt;
pub mod system;
#[path = "type.rs"]
pub mod r#type;

pub use item::Module;
pub use parser::{ParseError, parse};
pub use span::{LineCol, LineIndex};

/// Re-export of pest's `Rule` enum for downstream users that want to inspect
/// raw parse pairs before AST folding.
pub use parser::Rule;
