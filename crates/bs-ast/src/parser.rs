//! Pest grammar binding and the [`parse`] entry point.
//!
//! The grammar file is `spec/bevyscript.pest`, referenced relative to this
//! crate's `Cargo.toml` via `#[grammar = "../../spec/bevyscript.pest"]`.

use pest::Parser;
use pest_derive::Parser;

use crate::item::Module;

#[derive(Parser)]
#[grammar = "../../spec/bevyscript.pest"]
pub struct BsParser;

/// Parse-related errors.
///
/// Currently a thin wrapper around pest's error type. Later passes (AST
/// folding) may produce their own errors; this type is kept separate so that
/// the boundary between "syntax error" and "folding error" stays clean.
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    /// PEG parse failure — the source does not match the grammar.
    #[error("syntax error: {0}")]
    Syntax(#[from] pest::error::Error<Rule>),
}

/// Parse `.bs` source into a typed [`Module`] AST.
///
/// This is the standard entry point — it runs the pest parser and folds the
/// resulting pairs into typed AST nodes in one pass.
///
/// # Errors
///
/// Returns [`ParseError::Syntax`] if the source does not match the grammar.
pub fn parse(src: &str) -> Result<Module, ParseError> {
    let mut pairs = BsParser::parse(Rule::file, src)?;
    // pest's `file` rule matches SOI ~ item* ~ EOI; there is exactly one
    // `file` pair at the top.
    let file_pair = pairs.next().expect("file rule produces one pair");
    Ok(Module::from_pair(file_pair))
}

/// Parse `.bs` source into raw pest pairs — lower-level than [`parse`].
///
/// Useful for debugging the grammar or for callers that want to inspect the
/// raw parse tree before AST folding.
///
/// # Errors
///
/// Returns [`ParseError::Syntax`] if the source does not match the grammar.
pub fn parse_pairs(src: &str) -> Result<Vec<pest::iterators::Pair<'_, Rule>>, ParseError> {
    let pairs = BsParser::parse(Rule::file, src)?;
    Ok(pairs.collect())
}
