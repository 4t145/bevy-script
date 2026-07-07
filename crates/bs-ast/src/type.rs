//! Type specifications — the `type_spec` grammar rule and friends.
//!
//! Covers `?T`, `&T`, `&mut T`, `~T`, paths with generics (`Vec[f32]`),
//! tuples `(T, U)`, fixed arrays `(T; N)`, and unit `()`.

use crate::expr::Expr;
use crate::ident::Path;
use crate::span::Span;

/// A type specification, e.g. `?Health`, `&Transform`, `~Image`, `Vec[Entity]`.
///
/// Prefixes nest: `?&mut Health` means `Option<&mut Health>`.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeSpec {
    /// Prefix modifiers — applied left-to-right.
    pub modifiers: Vec<TypePrefix>,
    /// The base type.
    pub base: TypeBase,
    pub span: Span,
}

/// Prefix modifiers on a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypePrefix {
    /// `?` — `Option<T>`. Syntax sugar, expanded before type checking.
    Option,
    /// `&` — `&T` (shared reference).
    Ref,
    /// `&mut` — `&mut T` (mutable reference).
    RefMut,
    /// `~` — `~T` (`Handle<T>`).
    Handle,
}

/// The base type after all `?`/`@` prefixes are stripped.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeBase {
    /// A named or path-qualified type, optionally with generic arguments.
    /// `f32`, `Entity`, `Vec[f32]`, `Map[String, i32]`, `combat::Health`.
    Path { path: Path, args: Vec<TypeSpec> },
    /// `impl Iterator[i32]` — an existential interface type.
    /// The inner `TypeBase` is always a `Path` referencing an interface.
    Impl(Box<TypeBase>, Span),
    /// `()` — the unit type.
    Unit(Span),
    /// `(T, U, V)` — a tuple of two or more types.
    Tuple { elems: Vec<TypeSpec>, span: Span },
    /// `(T; N)` — a fixed-size array. `N` is an expression, not a type.
    Array {
        elem: Box<TypeSpec>,
        /// The length expression — must evaluate to a compile-time constant,
        /// but that check happens in a later pass.
        len: Expr,
        span: Span,
    },
}

impl TypeBase {
    /// If this is a `Path` base, return its path; otherwise `None`.
    pub fn path(&self) -> Option<&Path> {
        match self {
            TypeBase::Path { path, .. } => Some(path),
            TypeBase::Impl(inner, _) => inner.path(),
            _ => None,
        }
    }
}

impl TypeSpec {
    /// Construct from a pest `type_spec` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = crate::span::Span::from_pest(pair.as_span());
        let mut modifiers = Vec::new();
        let mut base_pair = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::type_base => base_pair = Some(inner),
                Rule::t_question => modifiers.push(TypePrefix::Option),
                Rule::type_prefix => {
                    modifiers.push(parse_type_prefix(inner));
                }
                other => unreachable!("unexpected type_spec child: {other:?}"),
            }
        }
        let base_pair = base_pair.expect("type_spec must have a base");
        let base = TypeBase::from_pair(base_pair);
        Self {
            modifiers,
            base,
            span,
        }
    }
}

/// Parse a `type_prefix` rule pair into a [`TypePrefix`].
///
/// Grammar: `t_amp ~ kw_mut?` → Ref / RefMut, `t_tilde` → Handle.
fn parse_type_prefix(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> TypePrefix {
    use crate::parser::Rule;
    debug_assert!(matches!(pair.as_rule(), Rule::type_prefix));
    let mut inner = pair.into_inner();
    let first = inner.next().expect("type_prefix has a token");
    match first.as_rule() {
        Rule::t_amp => {
            // Check for optional `kw_mut`
            if inner.next().is_some() {
                TypePrefix::RefMut
            } else {
                TypePrefix::Ref
            }
        }
        Rule::t_tilde => TypePrefix::Handle,
        other => unreachable!("unexpected type_prefix token: {other:?}"),
    }
}

impl TypeBase {
    /// Construct from a pest `type_base` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = crate::span::Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("type_base has one child");
        match inner.as_rule() {
            Rule::type_impl => {
                // `impl Iterator[i32]` — parse the inner type_path as the
                // interface reference.
                let mut inner_inner = inner.into_inner();
                inner_inner.next(); // skip kw_impl
                let type_path_pair = inner_inner.next().expect("type_impl has a type_path");
                let interface_base = Self::from_type_path_pair(type_path_pair);
                TypeBase::Impl(Box::new(interface_base), span)
            }
            Rule::type_path => Self::from_type_path_pair(inner),
            Rule::type_paren => {
                // Now that all structural tokens are named, we can disambiguate
                // unit/tuple/array/paren by inspecting pair types directly:
                //   unit:   t_lparen ~ t_rparen           → no type_spec
                //   array:  t_lparen ~ type_spec ~ t_semi ~ expr ~ t_rparen
                //   tuple:  t_lparen ~ type_spec ~ t_comma ~ ... ~ t_rparen
                //   paren:  t_lparen ~ type_spec ~ t_rparen
                let mut inner = inner.into_inner();
                // Skip leading t_lparen
                inner.next().expect("type_paren starts with t_lparen");
                // Peek next: t_rparen → unit; otherwise type_spec.
                let second = inner.next();
                let Some(second) = second else {
                    return TypeBase::Unit(span);
                };
                match second.as_rule() {
                    Rule::t_rparen => TypeBase::Unit(span),
                    Rule::type_spec => {
                        let elem = TypeSpec::from_pair(second);
                        // After type_spec: t_semi → array, t_comma → tuple,
                        // t_rparen → paren (group).
                        match inner.next().expect("type_spec followed by token").as_rule() {
                            Rule::t_semi => {
                                // Array: `(T; N)`
                                let len =
                                    Expr::from_pair(inner.next().expect("array has length expr"));
                                TypeBase::Array {
                                    elem: Box::new(elem),
                                    len,
                                    span,
                                }
                            }
                            Rule::t_comma => {
                                // Tuple: collect remaining type_spec pairs.
                                let mut elems = vec![elem];
                                for p in inner {
                                    if p.as_rule() == Rule::type_spec {
                                        elems.push(TypeSpec::from_pair(p));
                                    }
                                }
                                TypeBase::Tuple { elems, span }
                            }
                            Rule::t_rparen => {
                                // Paren: `(T)` folds to T's base.
                                elem.base
                            }
                            other => unreachable!("unexpected token after type_spec: {other:?}"),
                        }
                    }
                    other => unreachable!("unexpected type_paren child: {other:?}"),
                }
            }
            _ => unreachable!("type_base contains only type_path or type_paren"),
        }
    }

    /// Construct from a pest `type_path` pair directly.
    ///
    /// Used by `impl_decl` where the grammar has `type_path` (not `type_base`)
    /// as the impl target — allows `impl[S] Vec[S] { ... }`.
    pub fn from_type_path_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::type_path));
        let mut path = None;
        let mut args = Vec::new();
        for p in pair.into_inner() {
            match p.as_rule() {
                Rule::path => path = Some(Path::from_pair(p)),
                Rule::type_args => {
                    for arg in p.into_inner() {
                        if arg.as_rule() == Rule::type_spec {
                            args.push(TypeSpec::from_pair(arg));
                        }
                    }
                }
                _ => unreachable!("type_path contains only path and type_args"),
            }
        }
        let path = path.expect("type_path has a path");
        TypeBase::Path { path, args }
    }
}
