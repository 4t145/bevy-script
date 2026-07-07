//! Type checker errors.
//!
//! The type checker collects all errors it encounters during a pass,
//! rather than stopping at the first one. Each error carries a [`Span`]
//! for diagnostics.

use bs_ast::span::Span;
use thiserror::Error;

#[derive(Debug, Clone, Error)]
pub enum TypeError {
    #[error("type mismatch: expected {expected}, got {actual}")]
    Mismatch {
        expected: String,
        actual: String,
        span: Span,
    },

    #[error("cannot apply `{op}` to `{left}` and `{right}`")]
    InvalidBinaryOp {
        op: String,
        left: String,
        right: String,
        span: Span,
    },

    #[error("cannot apply unary `{op}` to `{operand}`")]
    InvalidUnaryOp {
        op: String,
        operand: String,
        span: Span,
    },

    #[error("undefined variable `{name}`")]
    UndefinedVar { name: String, span: Span },

    #[error("undefined function `{name}`")]
    UndefinedFn { name: String, span: Span },

    #[error("undefined type `{name}`")]
    UndefinedType { name: String, span: Span },

    #[error("expected {expected} arguments, got {actual}")]
    ArgCountMismatch {
        expected: usize,
        actual: usize,
        span: Span,
    },

    #[error("cannot assign `{actual}` to `{expected}`")]
    AssignMismatch {
        expected: String,
        actual: String,
        span: Span,
    },

    #[error("field `{field}` does not exist on `{ty}`")]
    UnknownField {
        field: String,
        ty: String,
        span: Span,
    },

    #[error("method `{method}` does not exist on `{ty}`")]
    UnknownMethod {
        method: String,
        ty: String,
        span: Span,
    },

    #[error(
        "`AssetServer::load` needs a known asset type — annotate the result, e.g. `let h: Handle[Mesh] = assets.load(..)`"
    )]
    AssetLoadNeedsType { span: Span },

    #[error("cannot index into `{ty}`")]
    NotIndexable { ty: String, span: Span },

    #[error("tuple index {index} out of bounds for `{ty}`")]
    TupleIndexOutOfBounds { index: u32, ty: String, span: Span },

    #[error("cannot use tuple index on `{ty}`")]
    NotATuple { ty: String, span: Span },

    #[error("incompatible branches: `{left}` and `{right}`")]
    BranchTypeMismatch {
        left: String,
        right: String,
        span: Span,
    },

    #[error("`{feature}` is not yet supported")]
    Unimplemented { feature: String, span: Span },
}

pub type TypeResult<T> = Result<T, Vec<TypeError>>;
