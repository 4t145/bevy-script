//! Unified diagnostic conversion — parse/resolve/type errors → LSP diagnostics.

use bs_ast::LineIndex;
use bs_ast::span::Span;
use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range};

/// Run the full analysis pipeline and return LSP diagnostics.
pub fn analyze_and_diagnostics(src: &str) -> Vec<Diagnostic> {
    let line_index = LineIndex::new(src);
    let mut diags = Vec::new();

    // Parse
    let module = match bs_ast::parse(src) {
        Ok(m) => m,
        Err(e) => {
            diags.push(parse_error_to_diagnostic(&e, &line_index));
            return diags;
        }
    };

    // Resolve
    let resolved = match bs_resolve::Resolver::resolve(&module) {
        Ok(r) => r,
        Err(errors) => {
            for e in &errors {
                diags.push(resolve_error_to_diagnostic(e, &line_index));
            }
            // Can't typecheck without resolution, but we have parse+resolve
            // diagnostics.
            return diags;
        }
    };

    // Typecheck
    match bs_types::TypeChecker::check(&module, &resolved) {
        Ok(_type_map) => {}
        Err(errors) => {
            for e in &errors {
                diags.push(type_error_to_diagnostic(e, &line_index));
            }
        }
    }

    diags
}

fn span_to_range(span: Span, line_index: &LineIndex) -> Range {
    let start = line_index.byte_to_line_col(span.start);
    let end = line_index.byte_to_line_col(span.end);
    Range {
        start: Position {
            line: start.line as u32,
            character: start.col as u32,
        },
        end: Position {
            line: end.line as u32,
            character: end.col as u32,
        },
    }
}

fn parse_error_to_diagnostic(error: &bs_ast::ParseError, line_index: &LineIndex) -> Diagnostic {
    use pest::error::ErrorVariant;
    let (msg, span) = match error {
        bs_ast::ParseError::Syntax(e) => {
            let msg = match &e.variant {
                ErrorVariant::ParsingError {
                    positives,
                    negatives,
                } => {
                    let pos = positives
                        .iter()
                        .map(|r| format!("{r:?}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let neg = negatives
                        .iter()
                        .map(|r| format!("{r:?}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if negatives.is_empty() {
                        format!("expected {pos}")
                    } else {
                        format!("expected {pos}, unexpected {neg}")
                    }
                }
                ErrorVariant::CustomError { message } => message.clone(),
            };
            let offset = match e.location {
                pest::error::InputLocation::Pos(p) => p,
                pest::error::InputLocation::Span((s, _)) => s,
            };
            (
                msg,
                Span {
                    start: offset,
                    end: offset + 1,
                },
            )
        }
    };

    Diagnostic {
        range: span_to_range(span, line_index),
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("bs-parse".to_string()),
        message: msg,
        ..Default::default()
    }
}

fn resolve_error_to_diagnostic(
    error: &bs_resolve::SpannedError,
    line_index: &LineIndex,
) -> Diagnostic {
    Diagnostic {
        range: span_to_range(error.span, line_index),
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("bs-resolve".to_string()),
        message: error.error.to_string(),
        ..Default::default()
    }
}

fn type_error_to_diagnostic(error: &bs_types::TypeError, line_index: &LineIndex) -> Diagnostic {
    let span = match error {
        bs_types::TypeError::Mismatch { span, .. }
        | bs_types::TypeError::InvalidBinaryOp { span, .. }
        | bs_types::TypeError::InvalidUnaryOp { span, .. }
        | bs_types::TypeError::UndefinedVar { span, .. }
        | bs_types::TypeError::UndefinedFn { span, .. }
        | bs_types::TypeError::UndefinedType { span, .. }
        | bs_types::TypeError::ArgCountMismatch { span, .. }
        | bs_types::TypeError::AssignMismatch { span, .. }
        | bs_types::TypeError::UnknownField { span, .. }
        | bs_types::TypeError::UnknownMethod { span, .. }
        | bs_types::TypeError::AssetLoadNeedsType { span, .. }
        | bs_types::TypeError::NotIndexable { span, .. }
        | bs_types::TypeError::TupleIndexOutOfBounds { span, .. }
        | bs_types::TypeError::NotATuple { span, .. }
        | bs_types::TypeError::BranchTypeMismatch { span, .. }
        | bs_types::TypeError::Unimplemented { span, .. } => *span,
    };

    Diagnostic {
        range: span_to_range(span, line_index),
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("bs-types".to_string()),
        message: error.to_string(),
        ..Default::default()
    }
}
