//! System declarations and system parameters.
//!
//! A system is a `system fn name(params) { body }` declaration. The parameter
//! list is the heart of BevyScript — each parameter declares its
//! `param_kind` (query / writer / reader / resource / commands / local / …),
//! its binding name, and its type spec.

use crate::ident::Ident;
use crate::span::Span;
use crate::stmt::Block;
use crate::r#type::TypeSpec;

/// A `system fn name(params) { body }` declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemDecl {
    pub name: Ident,
    pub params: Vec<ParamDecl>,
    pub body: Block,
    pub span: Span,
}

/// One parameter in a system's parameter list.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamDecl {
    pub kind: ParamKind,
    pub span: Span,
}

/// The discriminant of a system parameter — determines which Bevy
/// `SystemParam` it maps to.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamKind {
    /// `query name { fields } where filter?`
    Query(QueryParam),
    /// `resource name: T` (Res<T>) or `resource mut name: T` (ResMut<T>)
    Resource {
        name: Ident,
        ty: TypeSpec,
        mutable: bool,
    },
    /// `writer name: T` — EventWriter<T>
    Writer { name: Ident, ty: TypeSpec },
    /// `reader name: T` — EventReader<T>
    Reader { name: Ident, ty: TypeSpec },
    /// `local name: T` — Local<T>
    Local { name: Ident, ty: TypeSpec },
    /// `non_send name: T` (NonSend<T>) or `non_send mut name: T` (NonSendMut<T>)
    NonSend {
        name: Ident,
        ty: TypeSpec,
        mutable: bool,
    },
    /// `name: Type` — fallback for SystemParam types
    /// without a dedicated keyword (e.g. `cmds: Commands`,
    /// `removed: RemovedComponents[T]`).
    Generic { name: Ident, ty: TypeSpec },
}

/// A `query name { fields } where filter?` parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryParam {
    pub name: Ident,
    pub fields: Vec<QueryField>,
    pub filter: Option<QueryFilter>,
    pub span: Span,
}

/// One field in a query — `name: &mut T` or `name: &T` or `name: T`.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryField {
    pub name: Ident,
    pub ty: TypeSpec,
    pub span: Span,
}

/// The `where` clause filter expression. Combinators `&` (AND) and `|`
/// (OR) have precedence `!` > `&` > `|`.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryFilter {
    pub root: FilterNode,
    pub span: Span,
}

/// A node in the filter expression tree.
#[derive(Debug, Clone, PartialEq)]
pub enum FilterNode {
    /// `A | B` — OR.
    Or(Box<FilterNode>, Box<FilterNode>),
    /// `A & B` — AND.
    And(Box<FilterNode>, Box<FilterNode>),
    /// `!A` — Without.
    Not(Box<FilterNode>),
    /// `+A` — Added.
    Added(Box<FilterNode>),
    /// `~A` — Changed.
    Changed(Box<FilterNode>),
    /// A path — `With<T>` by default.
    Path(crate::ident::Path),
}

impl SystemDecl {
    /// Construct from a pest `system_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::system_decl));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_system
        let name = Ident::from_pair(inner.next().expect("system has name"));
        // t_lparen, param_list?, t_rparen, block — skip t_* tokens.
        let params = inner
            .by_ref()
            .find(|p| p.as_rule() == Rule::param_list)
            .map(|p| {
                p.into_inner()
                    .filter(|q| q.as_rule() == Rule::param_decl)
                    .map(ParamDecl::from_pair)
                    .collect()
            })
            .unwrap_or_default();
        // Skip t_rparen, then block.
        let body = Block::from_pair(
            inner
                .by_ref()
                .find(|p| p.as_rule() == Rule::block)
                .expect("system has body"),
        );
        Self {
            name,
            params,
            body,
            span,
        }
    }
}

impl ParamDecl {
    /// Construct from a pest `param_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::param_decl));
        let span = Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("param_decl has one child");
        let kind = match inner.as_rule() {
            Rule::param_query => ParamKind::Query(QueryParam::from_pair(inner)),
            Rule::param_resource => {
                let (name, ty, mutable) = parse_name_ty_mut(inner);
                ParamKind::Resource { name, ty, mutable }
            }
            Rule::param_writer => {
                let (name, ty) = parse_name_ty_pair(inner);
                ParamKind::Writer { name, ty }
            }
            Rule::param_reader => {
                let (name, ty) = parse_name_ty_pair(inner);
                ParamKind::Reader { name, ty }
            }
            Rule::param_local => {
                let (name, ty) = parse_name_ty_pair(inner);
                ParamKind::Local { name, ty }
            }
            Rule::param_non_send => {
                let (name, ty, mutable) = parse_name_ty_mut(inner);
                ParamKind::NonSend { name, ty, mutable }
            }
            Rule::param_fallback => {
                let (name, ty) = parse_name_ty_pair(inner);
                ParamKind::Generic { name, ty }
            }
            other => unreachable!("unexpected param_decl child: {other:?}"),
        };
        Self { kind, span }
    }
}

impl QueryParam {
    /// Construct from a pest `param_query` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::param_query));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_query
        let name = Ident::from_pair(inner.next().expect("query has name"));
        let fields = inner
            .clone()
            .filter(|p| p.as_rule() == Rule::query_field)
            .map(QueryField::from_pair)
            .collect();
        let filter = inner
            .find(|p| p.as_rule() == Rule::query_filter)
            .map(QueryFilter::from_pair);
        Self {
            name,
            fields,
            filter,
            span,
        }
    }
}

impl QueryField {
    /// Construct from a pest `query_field` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::query_field));
        let span = Span::from_pest(pair.as_span());
        let mut name = None;
        let mut ty = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_spec => ty = Some(TypeSpec::from_pair(inner)),
                // Skip structural tokens (t_colon, etc.)
                _ => {}
            }
        }
        Self {
            name: name.expect("query_field has name"),
            ty: ty.expect("query_field has type"),
            span,
        }
    }
}

impl QueryFilter {
    /// Construct from a pest `query_filter` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(
            matches!(pair.as_rule(), Rule::query_filter),
            "QueryFilter::from_pair called on {:?}",
            pair.as_rule()
        );
        let span = Span::from_pest(pair.as_span());
        let root = FilterNode::from_or_pair(pair.into_inner().next().expect("filter has root"));
        Self { root, span }
    }
}

impl FilterNode {
    fn from_or_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::filter_or));
        // filter_or = { filter_and ~ (t_pipe ~ filter_and)* }
        // Inner pairs: filter_and, t_pipe, filter_and, t_pipe, ...
        let mut inner = pair.into_inner();
        let mut node = Self::from_and_pair(inner.next().expect("filter_or has left"));
        while let Some(tok) = inner.next() {
            // tok should be t_pipe — skip it
            let _ = tok;
            let right = Self::from_and_pair(inner.next().expect("filter_or has right"));
            node = FilterNode::Or(Box::new(node), Box::new(right));
        }
        node
    }

    fn from_and_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::filter_and));
        // filter_and = { filter_unary ~ (t_amp ~ filter_unary)* }
        let mut inner = pair.into_inner();
        let mut node = Self::from_unary_pair(inner.next().expect("filter_and has left"));
        while let Some(tok) = inner.next() {
            let _ = tok;
            let right = Self::from_unary_pair(inner.next().expect("filter_and has right"));
            node = FilterNode::And(Box::new(node), Box::new(right));
        }
        node
    }

    fn from_unary_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::filter_unary));
        let mut inner = pair.into_inner();
        let first = inner.next().expect("filter_unary has a child");
        match first.as_rule() {
            Rule::filter_primary => Self::from_primary_pair(first),
            Rule::t_bang => {
                let inner_node = Self::from_primary_pair(inner.next().expect("unary has primary"));
                FilterNode::Not(Box::new(inner_node))
            }
            Rule::t_plus => {
                let inner_node = Self::from_primary_pair(inner.next().expect("unary has primary"));
                FilterNode::Added(Box::new(inner_node))
            }
            Rule::t_tilde => {
                let inner_node = Self::from_primary_pair(inner.next().expect("unary has primary"));
                FilterNode::Changed(Box::new(inner_node))
            }
            other => unreachable!("unexpected filter_unary child: {other:?}"),
        }
    }

    fn from_primary_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::filter_primary));
        // filter_primary = { t_lparen ~ query_filter ~ t_rparen | path }
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::query_filter => {
                    // query_filter wraps a single filter_or
                    let filter_or = inner
                        .into_inner()
                        .next()
                        .expect("query_filter has filter_or");
                    return Self::from_or_pair(filter_or);
                }
                Rule::path => return FilterNode::Path(crate::ident::Path::from_pair(inner)),
                _ => {}
            }
        }
        unreachable!("filter_primary has query_filter or path")
    }
}

fn parse_name_ty_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> (Ident, TypeSpec) {
    use crate::parser::Rule;
    let mut name = None;
    let mut ty = None;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::identifier => name = Some(Ident::from_pair(inner)),
            Rule::type_spec => ty = Some(TypeSpec::from_pair(inner)),
            _ => {}
        }
    }
    (name.expect("param has name"), ty.expect("param has type"))
}

/// Parse `kw_mut? identifier : type_spec` — for `resource` and `non_send`
/// which support an optional `mut` modifier.
fn parse_name_ty_mut(
    pair: pest::iterators::Pair<'_, crate::parser::Rule>,
) -> (Ident, TypeSpec, bool) {
    use crate::parser::Rule;
    let mut name = None;
    let mut ty = None;
    let mut mutable = false;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::kw_mut => mutable = true,
            Rule::identifier => name = Some(Ident::from_pair(inner)),
            Rule::type_spec => ty = Some(TypeSpec::from_pair(inner)),
            _ => {}
        }
    }
    (
        name.expect("param has name"),
        ty.expect("param has type"),
        mutable,
    )
}
