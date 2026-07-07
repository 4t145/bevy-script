//! Document analysis cache — stores parse + resolve + typecheck results.
//!
//! On each document update, the full pipeline re-runs and results are
//! cached for query handlers (hover, goto-def, completion).

use bs_ast::LineIndex;
use bs_ast::Module;
use bs_ast::span::Span;
use bs_resolve::ResolvedModule;
use bs_types::TypeMap;

/// The result of running the full pipeline on a document.
pub struct Analysis {
    pub source: String,
    pub line_index: LineIndex,
    pub module: Option<Module>,
    pub resolved: Option<ResolvedModule>,
    pub type_map: Option<TypeMap>,
}

impl Analysis {
    /// Run the full analysis pipeline on source text.
    pub fn new(src: &str) -> Self {
        let line_index = LineIndex::new(src);
        let source = src.to_string();

        let module = bs_ast::parse(src).ok();

        let resolved = module
            .as_ref()
            .and_then(|m| bs_resolve::Resolver::resolve(m).ok());

        let type_map = resolved.as_ref().and_then(|r| {
            module
                .as_ref()
                .and_then(|m| bs_types::TypeChecker::check(m, r).ok())
        });

        Analysis {
            source,
            line_index,
            module,
            resolved,
            type_map,
        }
    }

    /// Find the smallest AST node that contains `offset`.
    ///
    /// Returns `Some(span)` if any expression in the module contains the
    /// offset. Used by hover/goto-def to locate the node under the cursor.
    pub fn enclosing_span(&self, offset: usize) -> Option<Span> {
        let module = self.module.as_ref()?;
        find_enclosing_span(module, offset)
    }

    /// Get the type of the expression at `offset`.
    pub fn type_at(&self, offset: usize) -> Option<&bs_types::ty::Ty> {
        let type_map = self.type_map.as_ref()?;
        // TypeMap keys are full expression spans. Find the smallest span
        // containing the offset.
        let span = self.enclosing_span(offset)?;
        type_map.types.get(&span)
    }
}

/// Walk the module's items and find the smallest span containing `offset`.
fn find_enclosing_span(module: &Module, offset: usize) -> Option<Span> {
    let mut best: Option<Span> = None;
    for item in &module.items {
        if span_contains(item.span, offset) {
            best = Some(item.span);
            // Items don't contain sub-expressions to search — for now,
            // the item-level span is the best we can do without a full
            // AST visitor.
        }
    }
    best
}

fn span_contains(span: Span, offset: usize) -> bool {
    offset >= span.start && offset < span.end
}
