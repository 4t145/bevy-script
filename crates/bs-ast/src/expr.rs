//! Expressions — the full precedence hierarchy.
//!
//! The grammar defines two parallel hierarchies (`expr` and `expr_cond`)
//! that differ only at the primary level (struct literals are disallowed in
//! `expr_cond` to avoid `{` ambiguity with blocks). At AST level we unify
//! them into a single [`Expr`] type — the context where an expression
//! appeared is recorded by the *caller*, not by the expression itself.

use crate::ident::{Ident, Path};
use crate::literal::Literal;
use crate::pattern::Pattern;
use crate::span::Span;
use crate::stmt::Block;
use crate::r#type::{TypeBase, TypeSpec};

/// A single expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// `a = b`, `a += b`, etc. Right-associative.
    Assign {
        target: Box<Expr>,
        op: AssignOp,
        value: Box<Expr>,
        span: Span,
    },
    /// A range expression — one of 6 variants matching Rust's `std::ops`:
    ///
    /// - `a..b` → `Range { start: Some(a), end: Some(b), inclusive: false }`
    /// - `a..=b` → `Range { start: Some(a), end: Some(b), inclusive: true }`
    /// - `a..` → `Range { start: Some(a), end: None, inclusive: false }` (RangeFrom)
    /// - `..b` → `Range { start: None, end: Some(b), inclusive: false }` (RangeTo)
    /// - `..=b` → `Range { start: None, end: Some(b), inclusive: true }` (RangeToInclusive)
    /// - `..` → `Range { start: None, end: None, inclusive: false }` (RangeFull)
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
        span: Span,
    },
    /// Any left-associative binary operator: `||`, `&&`, `==`, `+`, `*`, …
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
        span: Span,
    },
    /// `!x`, `-x`, `*x` (deref).
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
        span: Span,
    },
    /// `x as f32` — numeric type cast.
    Cast {
        operand: Box<Expr>,
        target: Box<TypeBase>,
        span: Span,
    },
    /// Chained postfix ops on an operand: `a.foo().bar[0]`.
    Postfix {
        operand: Box<Expr>,
        ops: Vec<PostfixOp>,
        span: Span,
    },
    /// `if` / `else if` / `else`.
    If(Box<IfExpr>),
    /// `match scrutinee { arms }`.
    Match(Box<MatchExpr>),
    /// `{ stmts; tail }` — a block used as an expression.
    Block(Box<Block>),
    /// `loop { block }` — infinite loop, exits via `break value`.
    Loop(Box<Block>),
    /// `42`, `3.14f`, `"hello"`, `true`, `'a'`.
    Literal(Literal),
    /// `vec!(...)`, `map!(...)`, `format!(...)`.
    CollectionLit(Box<CollectionLit>),
    /// `Type { field: val, ... }`.
    StructLit(Box<StructLit>),
    /// `foo(args)` or bare path `foo::bar`.
    PathCall(Box<PathCall>),
    /// `self`.
    Self_(Span),
    /// `(a, b, c)` tuple, `()` unit, or `(a)` grouping.
    Paren(Box<ParenExpr>),
}

/// Assignment operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Le,
    Ge,
    Lt,
    Gt,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// Unary prefix operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    Not,
    Neg,
    Deref,
    /// `&expr` — shared borrow.
    Borrow,
    /// `&mut expr` — mutable borrow.
    BorrowMut,
}

/// Postfix operations, applied left-to-right.
#[derive(Debug, Clone, PartialEq)]
pub enum PostfixOp {
    /// `.field`
    Field(Ident),
    /// `.method::[T, U](args)`
    MethodCall {
        name: Ident,
        turbofish: Vec<TypeSpec>,
        args: Vec<Expr>,
    },
    /// `.0`, `.1`
    TupleIndex(u32),
    /// `[expr]`
    Index(Box<Expr>),
    /// `(args)` — call any expression as a function.
    /// E.g. `(if cond { f } else { g })(args)` or `var(args)`.
    Call(Vec<Expr>),
}

/// `if` / `else if` / `else` chain.
#[derive(Debug, Clone, PartialEq)]
pub struct IfExpr {
    pub cond: IfCond,
    pub then: Block,
    pub else_: Option<Box<ElseBranch>>,
    pub span: Span,
}

/// The condition of an `if`.
#[derive(Debug, Clone, PartialEq)]
pub enum IfCond {
    /// `if expr`
    Bool(Expr),
    /// `if let pattern = expr`
    Let { pattern: Pattern, value: Expr },
}

/// `else { ... }` or `else if ...`.
#[derive(Debug, Clone, PartialEq)]
pub enum ElseBranch {
    /// `else { ... }`
    Block(Block),
    /// `else if ...` — nested `if` expression.
    If(Box<IfExpr>),
}

/// `match scrutinee { arms }`.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchExpr {
    pub scrutinee: Expr,
    pub arms: Vec<MatchArm>,
    pub span: Span,
}

/// One arm of a `match`.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: MatchBody,
    pub span: Span,
}

/// The right-hand side of a match arm.
#[derive(Debug, Clone, PartialEq)]
pub enum MatchBody {
    Block(Block),
    Expr(Box<Expr>),
}

/// `vec!(...)`, `map!(...)`, `format!(...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectionLit {
    pub kind: CollectionKind,
    pub args: Vec<Expr>,
    pub span: Span,
}

/// The macro name prefix of a collection literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CollectionKind {
    Vec,
    Map,
    Format,
}

/// `Type { field: val, ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct StructLit {
    pub path: Path,
    pub fields: Vec<StructField>,
    /// `true` if the literal ends in `..default()` — remaining fields take their
    /// default (only meaningful for native types with a reflect `Default`).
    pub rest_default: bool,
    pub span: Span,
}

/// One `field: value` pair in a struct literal.
#[derive(Debug, Clone, PartialEq)]
pub struct StructField {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

/// `foo::bar(args)` or bare path `foo::bar`, with optional turbofish.
#[derive(Debug, Clone, PartialEq)]
pub struct PathCall {
    pub path: Path,
    pub turbofish: Option<Vec<TypeSpec>>,
    /// `None` means this is a bare path reference (constant/variant).
    pub args: Option<Vec<Expr>>,
    pub span: Span,
}

/// `(a, b, c)`, `()`, or `(a)`.
#[derive(Debug, Clone, PartialEq)]
pub enum ParenExpr {
    Unit(Span),
    Tuple { elems: Vec<Expr>, span: Span },
    Group { inner: Box<Expr>, span: Span },
}

impl Expr {
    /// Construct from a pest `expr` or `expr_cond` pair.
    ///
    /// Both rules share the same AST shape; the caller picks which rule to
    /// parse based on context (struct-literal-allowed vs. not).
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(
            matches!(pair.as_rule(), Rule::expr | Rule::expr_cond),
            "from_pair called on non-expr rule: {:?}",
            pair.as_rule()
        );
        let inner = pair.into_inner().next().expect("expr has one child");
        Self::from_assign(inner)
    }

    fn from_assign(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_assign | Rule::expr_cond_assign
        ));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let left = Self::from_range(inner.next().expect("assign has left"));
        let Some(op_pair) = inner.next() else {
            return left;
        };
        let op = AssignOp::from_str(op_pair.as_str());
        let value = Self::from_assign(inner.next().expect("assign has value"));
        Expr::Assign {
            target: Box::new(left),
            op,
            value: Box::new(value),
            span,
        }
    }

    fn from_range(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_range | Rule::expr_cond_range
        ));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner().peekable();

        // The grammar has 6 alternatives:
        //   expr_or ~ range_op ~ expr_or   (a..b, a..=b)
        //   expr_or ~ t_dot2               (a..)
        //   t_dot2 ~ t_eq ~ expr_or        (..=b)
        //   t_dot2 ~ expr_or               (..b)
        //   t_dot2                         (..)
        //   expr_or                        (no range — plain expr)
        //
        // We determine which alternative by peeking at the first inner pair.

        // Case: first pair is t_dot2 → starts with `..`
        if matches!(inner.peek().map(|p| p.as_rule()), Some(Rule::t_dot2)) {
            // Consume t_dot2
            inner.next();
            // Peek next: t_eq (..=b), expr_or (..b), or nothing (..)
            if matches!(inner.peek().map(|p| p.as_rule()), Some(Rule::t_eq)) {
                // ..=b (RangeToInclusive)
                inner.next(); // consume t_eq
                let end = Self::from_or(inner.next().expect("..=b has end"));
                return Expr::Range {
                    start: None,
                    end: Some(Box::new(end)),
                    inclusive: true,
                    span,
                };
            }
            if inner.peek().is_some() {
                // ..b (RangeTo)
                let end = Self::from_or(inner.next().expect("..b has end"));
                return Expr::Range {
                    start: None,
                    end: Some(Box::new(end)),
                    inclusive: false,
                    span,
                };
            }
            // .. (RangeFull)
            return Expr::Range {
                start: None,
                end: None,
                inclusive: false,
                span,
            };
        }

        // First pair is expr_or — the left operand.
        let left = Self::from_or(inner.next().expect("range has left"));
        let Some(op_pair) = inner.next() else {
            // No range operator — plain expression.
            return left;
        };

        // op_pair is either range_op (..= or ..) or t_dot2 (a.. RangeFrom)
        match op_pair.as_rule() {
            Rule::range_op => {
                let inclusive = op_pair.as_str() == "..=";
                let right = Self::from_or(inner.next().expect("range has right"));
                Expr::Range {
                    start: Some(Box::new(left)),
                    end: Some(Box::new(right)),
                    inclusive,
                    span,
                }
            }
            Rule::t_dot2 => {
                // a.. (RangeFrom)
                Expr::Range {
                    start: Some(Box::new(left)),
                    end: None,
                    inclusive: false,
                    span,
                }
            }
            other => unreachable!("unexpected range op {other:?}"),
        }
    }

    fn from_or(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::expr_or | Rule::expr_cond_or));
        fold_binary_with_op_pair(pair, Self::from_and, |s| match s {
            "||" => BinaryOp::Or,
            other => unreachable!("unexpected or op {other:?}"),
        })
    }

    fn from_and(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_and | Rule::expr_cond_and
        ));
        fold_binary_with_op_pair(pair, Self::from_eq, |s| match s {
            "&&" => BinaryOp::And,
            other => unreachable!("unexpected and op {other:?}"),
        })
    }

    fn from_eq(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::expr_eq | Rule::expr_cond_eq));
        fold_binary_with_op_pair(pair, Self::from_cmp, |s| match s {
            "==" => BinaryOp::Eq,
            "!=" => BinaryOp::Ne,
            other => unreachable!("unexpected eq op {other:?}"),
        })
    }

    fn from_cmp(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_cmp | Rule::expr_cond_cmp
        ));
        fold_binary_with_op_pair(pair, Self::from_add, |s| match s {
            "<=" => BinaryOp::Le,
            ">=" => BinaryOp::Ge,
            "<" => BinaryOp::Lt,
            ">" => BinaryOp::Gt,
            other => unreachable!("unexpected cmp op {other:?}"),
        })
    }

    fn from_add(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_add | Rule::expr_cond_add
        ));
        fold_binary_with_op_pair(pair, Self::from_mul, |s| match s {
            "+" => BinaryOp::Add,
            "-" => BinaryOp::Sub,
            other => unreachable!("unexpected add op {other:?}"),
        })
    }

    fn from_mul(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_mul | Rule::expr_cond_mul
        ));
        fold_binary_with_op_pair(pair, Self::from_cast, |s| match s {
            "*" => BinaryOp::Mul,
            "/" => BinaryOp::Div,
            "%" => BinaryOp::Rem,
            other => unreachable!("unexpected mul op {other:?}"),
        })
    }

    fn from_cast(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_cast | Rule::expr_cond_cast
        ));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let operand = Self::from_unary(inner.next().expect("cast has operand"));
        let Some(type_pair) = inner.next() else {
            return operand;
        };
        // type_pair is `type_base` (the `kw_as` is silently consumed by pest).
        let target = Box::new(TypeBase::from_pair(type_pair));
        Expr::Cast {
            operand: Box::new(operand),
            target,
            span,
        }
    }

    fn from_unary(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_unary | Rule::expr_cond_unary
        ));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        // Grammar: `(unary_op | borrow_op)* ~ expr_postfix`. Collect ops then
        // wrap right-to-left.
        let mut ops = Vec::new();
        let mut postfix_pair = None;
        for p in inner.by_ref() {
            match p.as_rule() {
                Rule::expr_postfix | Rule::expr_cond_postfix => {
                    postfix_pair = Some(p);
                    break;
                }
                Rule::unary_op => ops.push(UnaryOp::from_str(p.as_str())),
                Rule::borrow_op => {
                    // borrow_op = { t_amp ~ kw_mut? }
                    let is_mut = p.into_inner().any(|q| q.as_rule() == Rule::kw_mut);
                    ops.push(if is_mut {
                        UnaryOp::BorrowMut
                    } else {
                        UnaryOp::Borrow
                    });
                }
                _ => unreachable!("unexpected unary child: {:?}", p.as_rule()),
            }
        }
        let postfix_pair = postfix_pair.expect("unary has postfix");
        let mut expr = Self::from_postfix(postfix_pair);
        for op in ops.into_iter().rev() {
            expr = Expr::Unary {
                op,
                operand: Box::new(expr),
                span,
            };
        }
        expr
    }

    fn from_postfix(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_postfix | Rule::expr_cond_postfix
        ));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let operand = Self::from_primary(inner.next().expect("postfix has primary"));
        let ops: Vec<PostfixOp> = inner.map(PostfixOp::from_pair).collect();
        if ops.is_empty() {
            return operand;
        }
        Expr::Postfix {
            operand: Box::new(operand),
            ops,
            span,
        }
    }

    fn from_primary(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(
            pair.as_rule(),
            Rule::expr_primary | Rule::expr_cond_primary
        ));
        let span = Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("primary has one child");
        match inner.as_rule() {
            Rule::if_expr => Expr::If(Box::new(IfExpr::from_pair(inner))),
            Rule::match_expr => Expr::Match(Box::new(MatchExpr::from_pair(inner))),
            Rule::literal => Expr::Literal(Literal::from_pair(inner)),
            Rule::collection_lit => Expr::CollectionLit(Box::new(CollectionLit::from_pair(inner))),
            Rule::struct_lit => Expr::StructLit(Box::new(StructLit::from_pair(inner))),
            Rule::path_call => Expr::PathCall(Box::new(PathCall::from_pair(inner))),
            Rule::kw_self => Expr::Self_(span),
            Rule::paren_expr => Expr::Paren(Box::new(ParenExpr::from_pair(inner))),
            Rule::block => Expr::Block(Box::new(Block::from_pair(inner))),
            Rule::loop_expr => {
                // loop_expr = { kw_loop ~ block }
                let block_pair = inner
                    .into_inner()
                    .find(|p| p.as_rule() == Rule::block)
                    .expect("loop_expr has a block");
                Expr::Loop(Box::new(Block::from_pair(block_pair)))
            }
            other => unreachable!("unexpected primary child rule: {other:?}"),
        }
    }
}

/// Helper for left-associative binary rules. The inner pairs alternate
/// between operand and operator (both are named pairs in the grammar).
fn fold_binary_with_op_pair(
    pair: pest::iterators::Pair<'_, crate::parser::Rule>,
    recur: fn(pest::iterators::Pair<'_, crate::parser::Rule>) -> Expr,
    parse_op: fn(&str) -> BinaryOp,
) -> Expr {
    let span = Span::from_pest(pair.as_span());
    let mut inner = pair.into_inner();
    let mut left = recur(inner.next().expect("binary has left"));
    while let Some(op_pair) = inner.next() {
        let op = parse_op(op_pair.as_str());
        let right = recur(inner.next().expect("binary has right after op"));
        left = Expr::Binary {
            left: Box::new(left),
            op,
            right: Box::new(right),
            span,
        };
    }
    left
}

impl AssignOp {
    fn from_str(s: &str) -> Self {
        match s {
            "=" => Self::Assign,
            "+=" => Self::AddAssign,
            "-=" => Self::SubAssign,
            "*=" => Self::MulAssign,
            "/=" => Self::DivAssign,
            "%=" => Self::RemAssign,
            other => unreachable!("unexpected assign op {other:?}"),
        }
    }
}

impl UnaryOp {
    fn from_str(s: &str) -> Self {
        match s {
            "!" => Self::Not,
            "-" => Self::Neg,
            "*" => Self::Deref,
            other => unreachable!("unexpected unary op {other:?}"),
        }
    }
}

impl PostfixOp {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::postfix_op));
        let src = pair.as_str();
        let mut inner = pair.into_inner();
        // Four alternatives:
        //   t_dot ~ identifier ~ turbofish? ~ call_args   (method call)
        //   t_dot ~ identifier                              (field access)
        //   t_dot ~ ASCII_DIGIT+                           (tuple index — digits silently consumed)
        //   t_lbracket ~ expr ~ t_rbracket                  (index)
        let first = inner.next().expect("postfix_op has a token");
        match first.as_rule() {
            Rule::t_lbracket => {
                // `[expr]` — index
                let expr_pair = inner.next().expect("index has expr");
                PostfixOp::Index(Box::new(Expr::from_pair(expr_pair)))
            }
            Rule::call_args => {
                // `(args)` — call any expression
                PostfixOp::Call(parse_call_args(first))
            }
            Rule::t_dot => {
                // `.field` / `.method(args)` / `.0`
                match inner.next() {
                    Some(q) => match q.as_rule() {
                        Rule::identifier => {
                            let name = Ident::from_pair(q);
                            match inner.next() {
                                None => PostfixOp::Field(name),
                                Some(next) => match next.as_rule() {
                                    Rule::turbofish => {
                                        let turbofish = next
                                            .into_inner()
                                            .filter(|p| p.as_rule() == Rule::type_spec)
                                            .map(TypeSpec::from_pair)
                                            .collect();
                                        let call_args =
                                            inner.next().expect("turbofish followed by call_args");
                                        let args = parse_call_args(call_args);
                                        PostfixOp::MethodCall {
                                            name,
                                            turbofish,
                                            args,
                                        }
                                    }
                                    Rule::call_args => {
                                        let args = parse_call_args(next);
                                        PostfixOp::MethodCall {
                                            name,
                                            turbofish: Vec::new(),
                                            args,
                                        }
                                    }
                                    _ => PostfixOp::Field(name),
                                },
                            }
                        }
                        other => unreachable!("unexpected postfix_op child after t_dot: {other:?}"),
                    },
                    None => {
                        // Tuple index `.N` — pest consumes the digits as an
                        // anonymous literal. Recover by parsing src.
                        let digits = src.strip_prefix('.').unwrap_or(src).trim();
                        let idx: u32 = digits
                            .parse()
                            .unwrap_or_else(|_| panic!("invalid tuple index: {digits:?}"));
                        PostfixOp::TupleIndex(idx)
                    }
                }
            }
            other => unreachable!("unexpected postfix_op first child: {other:?}"),
        }
    }
}

fn parse_call_args(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Vec<Expr> {
    pair.into_inner()
        .filter(|p| {
            matches!(
                p.as_rule(),
                crate::parser::Rule::expr | crate::parser::Rule::expr_cond
            )
        })
        .map(Expr::from_pair)
        .collect()
}

impl IfExpr {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::if_expr));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        // optional kw_if consumed
        inner.next().expect("if starts with kw_if");
        // Peek the next pair: if it's kw_let, we have an `if let`; otherwise
        // it's the condition expression. We use `clone()` to peek without
        // consuming — `Pairs` doesn't have `peek()` that returns a `Pair`
        // with the right lifetime here.
        let next_pair = inner.next().expect("if has cond or let");
        let cond = if next_pair.as_rule() == Rule::kw_let {
            // if let: kw_let ~ pattern ~ t_eq ~ expr_cond ~ block
            let pattern = Pattern::from_pair(inner.next().expect("if let has pattern"));
            inner.next(); // t_eq
            let value = Expr::from_pair(inner.next().expect("if let has value"));
            IfCond::Let { pattern, value }
        } else {
            // plain if — next_pair is the condition expression
            IfCond::Bool(Expr::from_pair(next_pair))
        };
        let then = Block::from_pair(inner.next().expect("if has then block"));
        let else_ = inner.next().map(|p| {
            debug_assert!(matches!(p.as_rule(), Rule::kw_else));
            let branch = inner.next().expect("else has body");
            Box::new(match branch.as_rule() {
                Rule::if_expr => ElseBranch::If(Box::new(IfExpr::from_pair(branch))),
                Rule::block => ElseBranch::Block(Block::from_pair(branch)),
                other => unreachable!("unexpected else body: {other:?}"),
            })
        });
        Self {
            cond,
            then,
            else_,
            span,
        }
    }
}

impl MatchExpr {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::match_expr));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_match
        let scrutinee = Expr::from_pair(inner.next().expect("match has scrutinee"));
        let arms = inner
            .filter(|p| p.as_rule() == Rule::match_arm)
            .map(MatchArm::from_pair)
            .collect();
        Self {
            scrutinee,
            arms,
            span,
        }
    }
}

impl MatchArm {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::match_arm));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let match_pattern = inner.next().expect("arm has match_pattern");
        // match_pattern wraps a single `pattern` pair.
        let pattern = Pattern::from_pair(
            match_pattern
                .into_inner()
                .next()
                .expect("match_pattern has a pattern"),
        );
        // Skip t_fatarrow
        inner.next();
        let body_pair = inner.next().expect("arm has body");
        let body = match body_pair.as_rule() {
            Rule::block => MatchBody::Block(Block::from_pair(body_pair)),
            _ => MatchBody::Expr(Box::new(Expr::from_pair(body_pair))),
        };
        Self {
            pattern,
            body,
            span,
        }
    }
}

impl CollectionLit {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::collection_lit));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let macro_pair = inner.next().expect("collection_lit has macro");
        let kind = match macro_pair.as_str().trim_end_matches('!') {
            "vec" => CollectionKind::Vec,
            "map" => CollectionKind::Map,
            "format" => CollectionKind::Format,
            other => unreachable!("unexpected collection macro {other:?}"),
        };
        // `(` is anonymous; args follow.
        let args = inner
            .filter(|p| matches!(p.as_rule(), Rule::expr | Rule::expr_cond))
            .map(Expr::from_pair)
            .collect();
        Self { kind, args, span }
    }
}

impl StructLit {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::struct_lit));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let path = Path::from_pair(inner.next().expect("struct_lit has path"));
        let mut rest_default = false;
        let mut fields = Vec::new();
        for p in inner {
            match p.as_rule() {
                Rule::field_init => {
                    let fspan = Span::from_pest(p.as_span());
                    let mut f = p.into_inner();
                    let name = Ident::from_pair(f.next().expect("field_init has name"));
                    // Skip t_colon, find the value expr.
                    let value = Expr::from_pair(
                        f.find(|q| matches!(q.as_rule(), Rule::expr | Rule::expr_cond))
                            .expect("field_init has value"),
                    );
                    fields.push(StructField {
                        name,
                        value,
                        span: fspan,
                    });
                }
                Rule::struct_rest => rest_default = true,
                _ => {}
            }
        }
        Self {
            path,
            fields,
            rest_default,
            span,
        }
    }
}

impl PathCall {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::path_call));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let path = Path::from_pair(inner.next().expect("path_call has path"));
        let mut turbofish = None;
        let mut args = None;
        for p in inner {
            match p.as_rule() {
                Rule::turbofish => {
                    turbofish = Some(
                        p.into_inner()
                            .filter(|q| q.as_rule() == Rule::type_spec)
                            .map(TypeSpec::from_pair)
                            .collect(),
                    );
                }
                Rule::call_args => {
                    args = Some(parse_call_args(p));
                }
                _ => unreachable!("unexpected path_call child: {:?}", p.as_rule()),
            }
        }
        Self {
            path,
            turbofish,
            args,
            span,
        }
    }
}

impl ParenExpr {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::paren_expr));
        let span = Span::from_pest(pair.as_span());
        // Filter out structural tokens — only keep expr / expr_cond pairs.
        let inner: Vec<_> = pair
            .into_inner()
            .filter(|p| matches!(p.as_rule(), Rule::expr | Rule::expr_cond))
            .collect();
        if inner.is_empty() {
            return ParenExpr::Unit(span);
        }
        if inner.len() == 1 {
            return ParenExpr::Group {
                inner: Box::new(Expr::from_pair(inner.into_iter().next().unwrap())),
                span,
            };
        }
        // tuple — inner has expr, comma, expr, comma, ...
        let elems = inner.into_iter().map(Expr::from_pair).collect();
        ParenExpr::Tuple { elems, span }
    }
}
