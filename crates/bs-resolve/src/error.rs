//! Errors produced by name resolution.

use bs_ast::span::Span;
use thiserror::Error;

/// A name resolution error.
#[derive(Debug, Clone, Error)]
pub enum ResolveError {
    /// A name was not found in any namespace.
    #[error("unresolved name `{name}`")]
    Unresolved { name: String, span: Span },

    /// A name was not found in the expected namespace.
    #[error("`{name}` is not a {expected_ns} name")]
    WrongNamespace {
        name: String,
        expected_ns: &'static str,
        span: Span,
    },

    /// A bare-path pattern resolved to a tuple constructor — use `Foo(...)`
    /// syntax instead.
    #[error("`{name}` is a tuple variant/struct — use `{name}(...)` pattern syntax")]
    TupleCtorInBarePattern { name: String, span: Span },

    /// A bare-path pattern resolved to a struct with named fields — use
    /// `Foo {{ ... }}` syntax.
    #[error("`{name}` is a struct with named fields — use `{name} {{ ... }}` pattern syntax")]
    StructInBarePattern { name: String, span: Span },

    /// A duplicate definition was found.
    #[error("duplicate definition of `{name}`")]
    Duplicate {
        name: String,
        span: Span,
        prev: Span,
    },

    /// A multi-segment path was used where a single-segment name was expected.
    #[error("path `{path}` has too many segments for this context")]
    TooManySegments { path: String, span: Span },

    /// A path's first segment didn't resolve to a known module or type.
    #[error("unresolved path segment `{segment}` in path `{path}`")]
    UnresolvedPathSegment {
        segment: String,
        path: String,
        span: Span,
    },
}

/// A span associated with a [`ResolveError`] — kept as a separate struct so
/// that errors can be collected into a list without losing source positions.
#[derive(Debug, Clone)]
pub struct SpannedError {
    pub error: ResolveError,
    pub span: Span,
}

impl ResolveError {
    /// Attach a span to this error.
    pub fn at(self, span: Span) -> SpannedError {
        SpannedError { error: self, span }
    }
}

pub type ResolveResult<T> = Result<T, Vec<SpannedError>>;
