//! Statements and blocks.

use crate::expr::Expr;
use crate::pattern::Pattern;
use crate::span::Span;
use crate::r#type::TypeSpec;

/// A brace-delimited block `{ stmt* }` with an optional trailing expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// Optional trailing expression — the value of the block when used as an
    /// expression (e.g. `if` / `match` arms).
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

impl Block {
    /// Construct from a pest `block` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::block));
        let span = Span::from_pest(pair.as_span());
        let mut stmts: Vec<Stmt> = Vec::new();
        let mut tail: Option<Box<crate::expr::Expr>> = None;
        // Collect all stmts first, then decide which is the tail.
        let mut raw_stmts: Vec<Stmt> = pair
            .into_inner()
            .filter(|p| p.as_rule() == Rule::stmt)
            .map(Stmt::from_pair)
            .collect();
        // The last stmt may be a Tail (no semicolon). If there are stmts
        // after a Tail, convert earlier Tails to Exprs.
        let total = raw_stmts.len();
        for (i, stmt) in raw_stmts.drain(..).enumerate() {
            let is_last = i + 1 == total;
            match stmt.kind {
                StmtKind::Tail(e) => {
                    if !is_last {
                        // Not actually a tail — convert to expr stmt.
                        stmts.push(Stmt {
                            kind: StmtKind::Expr(e),
                            span: Span::zero(),
                        });
                    } else if let Some(prev) = tail.take() {
                        stmts.push(Stmt {
                            kind: StmtKind::Expr(*prev),
                            span: Span::zero(),
                        });
                        tail = Some(Box::new(e));
                    } else {
                        tail = Some(Box::new(e));
                    }
                }
                _ => {
                    if let Some(prev) = tail.take() {
                        stmts.push(Stmt {
                            kind: StmtKind::Expr(*prev),
                            span: Span::zero(),
                        });
                    }
                    stmts.push(stmt);
                }
            }
        }
        Self { stmts, tail, span }
    }
}

/// A single statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

/// The discriminant — what kind of statement is this?
#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    /// `let pattern: T = expr;`
    Let {
        pattern: Pattern,
        ty: Option<TypeSpec>,
        value: Expr,
    },
    /// `for pattern in expr { block }`
    For {
        pattern: Pattern,
        iterable: Expr,
        body: Block,
    },
    /// `while expr { block }`
    While { cond: Expr, body: Block },
    /// `return expr?;`
    Return(Option<Expr>),
    /// `break expr?;` — exits a loop, optionally with a value (for `loop`).
    Break(Option<Expr>),
    /// `continue;`
    Continue,
    /// `expr;` — expression statement (value discarded).
    Expr(Expr),
    /// A bare expression without semicolon — only valid as the last item in
    /// a block (becomes the block's tail value).
    Tail(Expr),
}

impl Stmt {
    /// Construct from a pest `stmt` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::stmt));
        let span = Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("stmt has one child");
        let kind = match inner.as_rule() {
            Rule::let_stmt => parse_let_stmt(inner),
            Rule::for_stmt => parse_for_stmt(inner),
            Rule::while_stmt => parse_while_stmt(inner),
            Rule::return_stmt => {
                let mut p = inner.into_inner();
                p.next(); // kw_return
                let value = p
                    .next()
                    .filter(|q| matches!(q.as_rule(), Rule::expr | Rule::expr_cond))
                    .map(Expr::from_pair);
                StmtKind::Return(value)
            }
            Rule::break_stmt => {
                // break_stmt = { kw_break ~ expr? ~ t_semi }
                let value = inner
                    .into_inner()
                    .find(|p| matches!(p.as_rule(), Rule::expr | Rule::expr_cond))
                    .map(Expr::from_pair);
                StmtKind::Break(value)
            }
            Rule::continue_stmt => StmtKind::Continue,
            Rule::expr_stmt => {
                let mut p = inner.into_inner();
                let e = Expr::from_pair(p.next().expect("expr_stmt has expr"));
                StmtKind::Expr(e)
            }
            Rule::expr | Rule::expr_cond => {
                let e = Expr::from_pair(inner);
                StmtKind::Tail(e)
            }
            other => unreachable!("unexpected stmt child: {other:?}"),
        };
        Self { kind, span }
    }
}

fn parse_let_stmt(inner: pest::iterators::Pair<'_, crate::parser::Rule>) -> StmtKind {
    use crate::parser::Rule;
    let mut p = inner.into_inner();
    p.next(); // kw_let
    let pattern = Pattern::from_pair(p.next().expect("let has pattern"));
    let mut ty = None;
    let mut value = None;
    for q in p {
        match q.as_rule() {
            Rule::t_colon => {}
            Rule::type_spec if ty.is_none() => ty = Some(TypeSpec::from_pair(q)),
            Rule::t_eq => {}
            Rule::expr | Rule::expr_cond => value = Some(Expr::from_pair(q)),
            Rule::t_semi => {}
            _ => {}
        }
    }
    StmtKind::Let {
        pattern,
        ty,
        value: value.expect("let has value"),
    }
}

fn parse_for_stmt(inner: pest::iterators::Pair<'_, crate::parser::Rule>) -> StmtKind {
    let mut p = inner.into_inner();
    p.next(); // kw_for
    let pattern = Pattern::from_pair(p.next().expect("for has pattern"));
    p.next(); // kw_in
    let iterable = Expr::from_pair(p.next().expect("for has iterable"));
    let body = Block::from_pair(p.next().expect("for has body"));
    StmtKind::For {
        pattern,
        iterable,
        body,
    }
}

fn parse_while_stmt(inner: pest::iterators::Pair<'_, crate::parser::Rule>) -> StmtKind {
    let mut p = inner.into_inner();
    p.next(); // kw_while
    let cond = Expr::from_pair(p.next().expect("while has cond"));
    let body = Block::from_pair(p.next().expect("while has body"));
    StmtKind::While { cond, body }
}
