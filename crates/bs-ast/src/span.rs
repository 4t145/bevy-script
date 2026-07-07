//! Source span utilities — byte offsets into the original source text.
//!
//! Every AST node carries a [`Span`] so that later passes (type checker,
//! bytecode compiler, diagnostics) can report positions without re-parsing.

use pest::Span as PestSpan;

/// Half-open byte range `[start, end)` into the original source string.
///
/// Constructed from pest's `Span<'a>` — the lifetime is erased because we only
/// store offsets, not a reference to the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// Inclusive start byte offset.
    pub start: usize,
    /// Exclusive end byte offset.
    pub end: usize,
}

impl Span {
    /// Collapse to a zero-length span at `pos` — useful for synthetic nodes
    /// that don't originate from source (e.g. desugared defaults).
    pub const fn at(pos: usize) -> Self {
        Self {
            start: pos,
            end: pos,
        }
    }

    /// Empty span at the very start of the source — used by tests and by
    /// nodes whose position is irrelevant.
    pub const fn zero() -> Self {
        Self::at(0)
    }

    /// Wrap a pest span into our own type.
    pub fn from_pest(span: PestSpan<'_>) -> Self {
        Self {
            start: span.start(),
            end: span.end(),
        }
    }
    /// Byte length of the span.
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Whether the span covers zero bytes (e.g. a synthetic node).
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// A pair of (node, span) — the standard building block for AST nodes that
/// need to track their source position. Almost every AST struct embeds a
/// `span: Span` field rather than wrapping in this type, but it's exposed for
/// cases where a wrapper is more ergonomic (e.g. `Vec<Spanned<T>>`).
#[derive(Debug, Clone)]
pub struct Spanned<T> {
    pub node: T,
    pub span: Span,
}

impl<T> Spanned<T> {
    /// Construct a spanned node from a value and its span.
    pub const fn new(node: T, span: Span) -> Self {
        Self { node, span }
    }
}

/// 0-indexed line and column position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    pub col: usize,
}

/// Line-start offset index — converts byte offsets to line/column.
///
/// Pre-computes the byte offset of the start of each line at construction
/// time. `byte_offset_to_line_col` is then a binary search.
pub struct LineIndex {
    /// Byte offset of the start of each line (line 0 starts at offset 0).
    line_starts: Vec<usize>,
}

impl LineIndex {
    /// Build a `LineIndex` from source text.
    pub fn new(src: &str) -> Self {
        let mut line_starts = vec![0];
        for (offset, byte) in src.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(offset + 1);
            }
        }
        LineIndex { line_starts }
    }

    /// Convert a byte offset to 0-indexed `{line, col}`.
    ///
    /// `col` is a byte offset from the line start, not a UTF-16 code unit
    /// count. LSP requires UTF-16 positions — callers should convert if
    /// needed.
    pub fn byte_to_line_col(&self, offset: usize) -> LineCol {
        let line = self
            .line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1);
        let col = offset.saturating_sub(self.line_starts[line]);
        LineCol { line, col }
    }

    /// Convert 0-indexed `{line, col}` to a byte offset.
    pub fn line_col_to_byte(&self, pos: LineCol) -> usize {
        let line = pos.line.min(self.line_starts.len().saturating_sub(1));
        self.line_starts[line] + pos.col
    }

    /// Number of lines.
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }
}
