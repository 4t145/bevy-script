//! Patterns — used in `let`, `for`, `match`, and `if let`.
//!
//! Grammar rule: `pattern = { kw_mut? ~ pattern_base }`.
//! The `mut` marker applies to a single binding inside the pattern, not the
//! whole pattern — so `let (mut a, b) = ...` has `mut` only on the first
//! binding.

use crate::ident::{Ident, Path};
use crate::literal::Literal;
use crate::span::Span;

/// A pattern with an optional `mut` marker on its root binding.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    /// `mut` on the outermost binding of this pattern.
    pub mutable: bool,
    pub base: PatternBase,
    pub span: Span,
}

/// The shape of a pattern, independent of `mut`.
#[derive(Debug, Clone, PartialEq)]
pub enum PatternBase {
    /// `_` — matches anything, binds nothing.
    Wildcard(Span),
    /// A tuple pattern: `(a, b, c)`.
    Tuple { elems: Vec<Pattern>, span: Span },
    /// A struct pattern: `Point { x, y: 0.0 }`.
    Struct {
        path: Path,
        fields: Vec<FieldPattern>,
        span: Span,
    },
    /// A constructor pattern: `Some(x)`, `Shape::Circle(r)`.
    Constructor {
        path: Path,
        /// Sub-patterns inside `()`. May be empty for `Foo()`.
        args: Vec<Pattern>,
        span: Span,
    },
    /// A literal pattern: `0`, `"hello"`, `true`, `'a'`.
    Literal(Literal),
    /// A path pattern — either an enum variant (`Faction::Player`) or a
    /// binding (`x`). Disambiguation happens at name resolution.
    Path(Path),
}

/// One field inside a struct pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldPattern {
    /// The field name.
    pub name: Ident,
    /// `None` for shorthand `x` (= `x: x`); `Some(p)` for explicit `x: p`.
    pub sub: Option<Pattern>,
    pub span: Span,
}

impl Pattern {
    /// Construct from a pest `pattern` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = Span::from_pest(pair.as_span());
        let mut mutable = false;
        let mut base_pair = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_mut => mutable = true,
                Rule::pattern_base => base_pair = Some(inner),
                _ => unreachable!("pattern contains only kw_mut and pattern_base"),
            }
        }
        let base = PatternBase::from_pair(base_pair.expect("pattern has a pattern_base"));
        Self {
            mutable,
            base,
            span,
        }
    }
}

impl PatternBase {
    /// Construct from a pest `pattern_base` pair.
    ///
    /// `pattern_base` is an ordered-choice rule with 6 alternatives. Pest
    /// flattens the matched alternative's tokens into the pair's inner
    /// iterator. We dispatch on the first child's rule type.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = Span::from_pest(pair.as_span());
        // The first meaningful pair (after skipping structural tokens) tells
        // us which alternative matched:
        //   None              → wildcard `_` (no inner pairs)
        //   literal           → literal pattern
        //   path              → path / struct / constructor pattern
        //     + field_pattern → struct pattern
        //     + pattern       → constructor pattern
        //     + nothing       → plain path
        //   pattern           → tuple pattern `(p, p, ...)`
        let mut inner = pair.into_inner().filter(|p| {
            !matches!(
                p.as_rule(),
                Rule::t_lparen | Rule::t_rparen | Rule::t_lbrace | Rule::t_rbrace | Rule::t_comma
            )
        });
        let Some(first) = inner.next() else {
            return PatternBase::Wildcard(span);
        };
        match first.as_rule() {
            Rule::literal => PatternBase::Literal(Literal::from_pair(first)),
            Rule::path => {
                let path = Path::from_pair(first);
                match inner.next() {
                    None => PatternBase::Path(path),
                    Some(second) => match second.as_rule() {
                        Rule::field_pattern => {
                            let mut fields = vec![FieldPattern::from_pair(second)];
                            for rest in inner {
                                if rest.as_rule() == Rule::field_pattern {
                                    fields.push(FieldPattern::from_pair(rest));
                                }
                            }
                            PatternBase::Struct { path, fields, span }
                        }
                        Rule::pattern => {
                            let mut args = vec![Pattern::from_pair(second)];
                            for rest in inner {
                                if rest.as_rule() == Rule::pattern {
                                    args.push(Pattern::from_pair(rest));
                                }
                            }
                            PatternBase::Constructor { path, args, span }
                        }
                        _ => PatternBase::Path(path),
                    },
                }
            }
            Rule::pattern => {
                // Tuple pattern: `( p, p, ... )`.
                let mut elems = vec![Pattern::from_pair(first)];
                for rest in inner {
                    if rest.as_rule() == Rule::pattern {
                        elems.push(Pattern::from_pair(rest));
                    }
                }
                PatternBase::Tuple { elems, span }
            }
            _ => PatternBase::Wildcard(span),
        }
    }
}

impl FieldPattern {
    /// Construct from a pest `field_pattern` pair.
    ///
    /// `field_pattern = { identifier ~ (t_colon ~ pattern)? }`
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = Span::from_pest(pair.as_span());
        let mut name = None;
        let mut sub = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::identifier => {
                    name = Some(Ident::from_pair(inner));
                }
                Rule::pattern => {
                    sub = Some(Pattern::from_pair(inner));
                }
                _ => {} // skip t_colon
            }
        }
        Self {
            name: name.expect("field_pattern has a name"),
            sub,
            span,
        }
    }
}
