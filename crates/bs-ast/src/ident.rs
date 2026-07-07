//! Identifiers, paths, and visibility modifiers.

use crate::span::Span;

/// A plain identifier — not a reserved keyword.
///
/// Pest's grammar already excludes keywords at the lexer level, so by the
/// time we construct this, the string is guaranteed to be a valid
/// non-keyword identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ident {
    /// The identifier text.
    pub name: String,
    pub span: Span,
}

impl Ident {
    /// Construct from a name string and span.
    pub fn new(name: &str, span: Span) -> Self {
        Self {
            name: name.to_owned(),
            span,
        }
    }

    /// Construct from a pest pair whose rule is `identifier`.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        Self {
            name: pair.as_str().to_owned(),
            span: Span::from_pest(pair.as_span()),
        }
    }
}

/// A `::`-separated path, e.g. `combat::health::Health` or the single
/// segment `Update`.
///
/// Paths appear in type positions, expression positions, and schedule/plugin
/// references. The AST does not resolve them — resolution happens in a later
/// pass.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Path {
    /// Non-empty list of segments.
    pub segments: Vec<Ident>,
    pub span: Span,
}

impl Path {
    /// Construct from a pest pair whose rule is `path`.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        let span = Span::from_pest(pair.as_span());
        let segments = pair
            .into_inner()
            .filter(|p| p.as_rule() == crate::parser::Rule::identifier)
            .map(Ident::from_pair)
            .collect();
        Self { segments, span }
    }

    /// Single-segment path — convenience constructor for tests / desugaring.
    pub fn single(name: &str, span: Span) -> Self {
        Self {
            segments: vec![Ident {
                name: name.to_owned(),
                span,
            }],
            span,
        }
    }

    /// Render the path as a `::`-separated string — for diagnostics only.
    pub fn render(&self) -> String {
        self.segments
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join("::")
    }

    /// Whether the path is a single segment.
    pub fn is_single(&self) -> bool {
        self.segments.len() == 1
    }
}

/// `pub` visibility marker on top-level declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Module-private (the default — no `pub` keyword).
    #[default]
    Private,
    /// `pub` — visible to parent modules.
    Public,
}
