//! Top-level items and the module (file) root.
//!
//! A `.bs` file parses into a [`Module`], which is a list of [`Item`]s.

use crate::ident::{Ident, Path, Visibility};
use crate::schedule::{AppDecl, PluginDecl, ScheduleLabelDecl, SystemSetDecl};
use crate::span::Span;
use crate::stmt::Block;
use crate::system::SystemDecl;
use crate::r#type::{TypeBase, TypeSpec};

/// The root AST node — one `.bs` file's worth of top-level items.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
    pub span: Span,
}

/// A top-level declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    /// Attributes preceding this item (`#[intrinsic]`, `#[cfg(...)]`, etc.).
    pub attrs: Vec<Attr>,
    pub span: Span,
}

/// `#[name(args)]` or `#[name]`.
///
/// `args` is the raw text inside the parentheses (without the parens),
/// or `None` if the attribute had no argument list.
/// Interpretation is deferred to whichever pass consumes the attribute.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Attr {
    pub name: String,
    pub args: Option<String>,
    pub span: Span,
}

/// The discriminant — what kind of top-level item is this?
#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    /// `use foo::bar;`
    Use(UseDecl),
    /// `mod foo;`
    Mod(ModDecl),
    /// `struct X { ... }` / `struct X(f32, f32);` / `struct X;`
    ///
    /// With `#[component]`, `#[resource]`, or `#[message]` attributes
    /// to mark the struct as a Bevy data type.
    Struct(StructDecl),
    /// `enum X { ... }`
    Enum(EnumDecl),
    /// `interface X { fn ...; fn ... { body } }`
    Interface(InterfaceDecl),
    /// `impl X { ... }` (inherent only — no trait impl)
    Impl(ImplDecl),
    /// `fn name(params) -> T { body }`
    Fn(FnDecl),
    /// `system fn name(params) { body }`
    System(SystemDecl),
    /// `schedule label X;`
    ScheduleLabel(ScheduleLabelDecl),
    /// `system set X;`
    SystemSet(SystemSetDecl),
    /// `plugin X { ... }`
    Plugin(PluginDecl),
    /// `app X { ... }`
    App(AppDecl),
}

/// `use foo::bar::{a, b};` or `use foo::*;`, optionally `pub use` to re-export.
#[derive(Debug, Clone, PartialEq)]
pub struct UseDecl {
    /// `pub use` re-exports the imported names; a plain `use` is module-private.
    pub visibility: Visibility,
    pub tree: UseTree,
    pub span: Span,
}

/// The tree structure of a `use` declaration.
#[derive(Debug, Clone, PartialEq)]
pub enum UseTree {
    /// `foo::bar::Baz`
    Path { path: Path },
    /// `foo::bar::*`
    Glob { path: Path },
    /// `foo::bar::{a, b, c}`
    Group { path: Path, items: Vec<UseTree> },
}

/// `mod foo;`
#[derive(Debug, Clone, PartialEq)]
pub struct ModDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub span: Span,
}

/// A generic type parameter, e.g. `T` or `T: Clone` (bounds future).
#[derive(Debug, Clone, PartialEq)]
pub struct TypeParam {
    pub name: Ident,
    /// Optional bound (`t_colon ~ type_spec`). Not yet enforced.
    pub bound: Option<TypeSpec>,
    pub span: Span,
}

/// A `struct` declaration — the unified form for all struct-like types.
///
/// `struct X { x: f32, y: f32 }` / `struct X(f32, f32);` / `struct X;`
///
/// Bevy data type semantics are conveyed via attributes:
/// - `#[component]` — ECS component
/// - `#[resource]` — ECS resource
/// - `#[message]` — ECS event/message
/// - No attribute — plain value type
#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub body: StructBody,
    pub span: Span,
}

/// The body of a struct-like declaration.
#[derive(Debug, Clone, PartialEq)]
pub enum StructBody {
    /// `{ field: T, field: T }`
    Named { fields: Vec<FieldDecl> },
    /// `(T, T, T)` — at least one field.
    Tuple { fields: Vec<TypeSpec> },
    /// `;` — no fields.
    Unit,
}

/// One `name: Type` field in a struct body.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: Ident,
    pub ty: TypeSpec,
    pub span: Span,
}

/// `interface X { fn ...; fn ... { body } }`
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub methods: Vec<InterfaceMethod>,
    pub span: Span,
}

/// One method in an interface.
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceMethod {
    pub name: Ident,
    pub receiver: Option<MethodReceiver>,
    pub params: Vec<FnParam>,
    pub ret: Option<TypeSpec>,
    pub body: Option<Block>,
    pub span: Span,
}

/// `enum X { Variant, Variant(T), Variant { x: T } }`
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

/// One variant of an enum.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariant {
    pub name: Ident,
    pub data: Option<VariantData>,
    pub span: Span,
}

/// The data shape of an enum variant.
#[derive(Debug, Clone, PartialEq)]
pub enum VariantData {
    /// `Variant(T, U)`
    Tuple(Vec<TypeSpec>),
    /// `Variant { x: T, y: T }`
    Named(Vec<FieldDecl>),
}

/// `impl X { ... }` or `impl[S] Vec[S] { ... }` (inherent only — no trait impl)
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    /// Generic type parameters on this impl, e.g. `[S]` in `impl[S] Vec[S]`.
    pub type_params: Vec<TypeParam>,
    /// The type the impl is for — a `TypeBase` to support `Vec[S]`.
    pub target: TypeBase,
    pub methods: Vec<ImplMethod>,
    pub span: Span,
}

/// One method in an impl block.
#[derive(Debug, Clone, PartialEq)]
pub struct ImplMethod {
    pub attrs: Vec<Attr>,
    pub name: Ident,
    /// Generic type parameters on this method, e.g. `[T]` in `fn foo[T]()`.
    pub type_params: Vec<TypeParam>,
    pub receiver: Option<MethodReceiver>,
    pub params: Vec<FnParam>,
    pub ret: Option<TypeSpec>,
    /// `None` for bodyless `#[intrinsic] fn foo();` declarations.
    pub body: Option<Block>,
    pub span: Span,
}

/// `fn name(params) -> T { body }`
#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<FnParam>,
    pub ret: Option<TypeSpec>,
    pub body: Block,
    pub span: Span,
}

/// One `name: T` parameter of a free function.
#[derive(Debug, Clone, PartialEq)]
pub struct FnParam {
    pub name: Ident,
    pub ty: TypeSpec,
    pub span: Span,
}

/// Method receiver — `&self`, `&mut self`, or `self`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MethodReceiver {
    /// `&self` — shared reference receiver.
    Ref,
    /// `&mut self` — mutable reference receiver.
    RefMut,
    /// `self` — by-value receiver (consumes).
    Owned,
}

impl Module {
    /// Construct from a pest `file` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::file));
        let span = Span::from_pest(pair.as_span());
        let items = pair
            .into_inner()
            .filter(|p| p.as_rule() == Rule::item)
            .map(Item::from_pair)
            .collect();
        Self { items, span }
    }
}

impl Item {
    /// Construct from a pest `item` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::item));
        let span = Span::from_pest(pair.as_span());

        let mut attrs = Vec::new();
        let mut decl_pair = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::attr => attrs.push(Attr::from_pair(inner)),
                _ => {
                    decl_pair = Some(inner);
                    break;
                }
            }
        }
        let inner = decl_pair.expect("item has one declaration child");
        let kind = match inner.as_rule() {
            Rule::use_decl => ItemKind::Use(UseDecl::from_pair(inner)),
            Rule::mod_decl => ItemKind::Mod(ModDecl::from_pair(inner)),
            Rule::struct_decl => ItemKind::Struct(StructDecl::from_pair(inner)),
            Rule::enum_decl => ItemKind::Enum(EnumDecl::from_pair(inner)),
            Rule::interface_decl => ItemKind::Interface(InterfaceDecl::from_pair(inner)),
            Rule::impl_decl => ItemKind::Impl(ImplDecl::from_pair(inner)),
            Rule::fn_decl => ItemKind::Fn(FnDecl::from_pair(inner)),
            Rule::system_decl => ItemKind::System(SystemDecl::from_pair(inner)),
            Rule::schedule_label_decl => {
                ItemKind::ScheduleLabel(ScheduleLabelDecl::from_pair(inner))
            }
            Rule::system_set_decl => ItemKind::SystemSet(SystemSetDecl::from_pair(inner)),
            Rule::plugin_decl => ItemKind::Plugin(PluginDecl::from_pair(inner)),
            Rule::app_decl => ItemKind::App(AppDecl::from_pair(inner)),
            other => unreachable!("unexpected item child: {other:?}"),
        };
        Self { kind, attrs, span }
    }
}

impl Attr {
    /// Construct from a pest `attr` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::attr));
        let span = Span::from_pest(pair.as_span());
        let mut name = String::new();
        let mut args = None;
        for inner in pair.into_inner() {
            if inner.as_rule() == Rule::attr_inner {
                for part in inner.into_inner() {
                    match part.as_rule() {
                        Rule::identifier => name = part.as_str().to_string(),
                        Rule::attr_args => {
                            let raw = part
                                .into_inner()
                                .find(|p| p.as_rule() == Rule::inner_attr_args);
                            args = raw.map(|p| p.as_str().trim().to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        Self { name, args, span }
    }
}

impl UseDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::use_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut tree = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                // A `vis` pair means `pub` (with an optional restriction we don't
                // yet distinguish); its absence leaves the default `Private`.
                Rule::vis => visibility = Visibility::Public,
                Rule::kw_use => {}
                Rule::use_tree => tree = Some(UseTree::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            visibility,
            tree: tree.expect("use has tree"),
            span,
        }
    }
}

impl UseTree {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::use_tree));
        let span = Span::from_pest(pair.as_span());
        let full_str = pair.as_str();
        let mut inner = pair.into_inner();
        let path = Path::from_pair(inner.next().expect("use_tree has path"));
        // The grammar is: `path ~ t_colon2 ~ (group | "*") | path`.
        // When there are more tokens after `path`, the next one is `t_colon2`
        // (the `::` separator), which we skip. Then:
        // - If `*` was matched, it's an inline string — no pest pair is
        //   produced, so `inner.next()` returns `None`.
        // - If `{ ... }` was matched, `t_lbrace` is the next pair.
        let tree = match inner.next() {
            None => UseTree::Path { path },
            Some(second) => {
                debug_assert_eq!(
                    second.as_rule(),
                    Rule::t_colon2,
                    "expected :: after path in use_tree"
                );
                match inner.next() {
                    None => {
                        // `*` was matched as an inline string (no pair).
                        UseTree::Glob { path }
                    }
                    Some(third) => {
                        debug_assert_eq!(
                            third.as_str(),
                            "{",
                            "expected {{ or * after :: in use_tree, got {:?}",
                            third.as_str()
                        );
                        // The group items are nested inside a `use_group`
                        // child pair. Find it and extract its `use_tree`
                        // children.
                        let items: Vec<UseTree> = inner
                            .find(|p| p.as_rule() == Rule::use_group)
                            .into_iter()
                            .flat_map(|group| {
                                group.into_inner().filter(|p| p.as_rule() == Rule::use_tree)
                            })
                            .map(UseTree::from_pair)
                            .collect();
                        UseTree::Group { path, items }
                    }
                }
            }
        };
        let _ = (span, full_str);
        tree
    }
}

impl ModDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::mod_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut name = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_pub => visibility = Visibility::Public,
                Rule::kw_mod => {}
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            visibility,
            name: name.expect("mod has name"),
            span,
        }
    }
}

impl TypeParam {
    /// Construct from a pest `type_param` pair.
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::type_param));
        let span = Span::from_pest(pair.as_span());
        let mut name = None;
        let mut bound = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_spec => bound = Some(TypeSpec::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            name: name.expect("type_param has name"),
            bound,
            span,
        }
    }
}

/// Parse a `type_params` pair (if present) into a `Vec<TypeParam>`.
fn parse_type_params_from_pair(
    pair: pest::iterators::Pair<'_, crate::parser::Rule>,
) -> Vec<TypeParam> {
    use crate::parser::Rule;
    debug_assert!(matches!(pair.as_rule(), Rule::type_params));
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::type_param)
        .map(TypeParam::from_pair)
        .collect()
}

impl StructDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::struct_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut name = None;
        let mut type_params = Vec::new();
        let mut body = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_pub => visibility = Visibility::Public,
                Rule::kw_struct => {}
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_params => type_params = parse_type_params_from_pair(inner),
                Rule::type_body => {
                    body = Some(StructBody::Named {
                        fields: inner
                            .into_inner()
                            .filter(|p| p.as_rule() == Rule::field_decl)
                            .map(FieldDecl::from_pair)
                            .collect(),
                    });
                }
                Rule::tuple_body => {
                    body = Some(StructBody::Tuple {
                        fields: inner
                            .into_inner()
                            .filter(|p| p.as_rule() == Rule::type_spec)
                            .map(TypeSpec::from_pair)
                            .collect(),
                    });
                }
                Rule::t_semi if body.is_none() => {
                    body = Some(StructBody::Unit);
                }
                _ => {}
            }
        }
        Self {
            visibility,
            name: name.expect("struct has name"),
            type_params,
            body: body.expect("struct has body"),
            span,
        }
    }
}

impl FieldDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::field_decl));
        let span = Span::from_pest(pair.as_span());
        let mut name = None;
        let mut ty = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_spec => ty = Some(TypeSpec::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            name: name.expect("field has name"),
            ty: ty.expect("field has type"),
            span,
        }
    }
}

impl EnumDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::enum_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut name = None;
        let mut type_params = Vec::new();
        let mut variants = Vec::new();
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_pub => visibility = Visibility::Public,
                Rule::kw_enum => {}
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_params => type_params = parse_type_params_from_pair(inner),
                Rule::enum_variant => variants.push(EnumVariant::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            visibility,
            name: name.expect("enum has name"),
            type_params,
            variants,
            span,
        }
    }
}

impl EnumVariant {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::enum_variant));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        let name = Ident::from_pair(inner.next().expect("variant has name"));
        // Find optional `enum_variant_data` (skip t_comma etc.)
        let data = inner
            .find(|p| p.as_rule() == Rule::enum_variant_data)
            .map(|data_pair| {
                let data_inner = data_pair
                    .into_inner()
                    .next()
                    .expect("enum_variant_data has child");
                match data_inner.as_rule() {
                    Rule::tuple_body => VariantData::Tuple(
                        data_inner
                            .into_inner()
                            .filter(|p| p.as_rule() == Rule::type_spec)
                            .map(TypeSpec::from_pair)
                            .collect(),
                    ),
                    Rule::type_body => VariantData::Named(
                        data_inner
                            .into_inner()
                            .filter(|p| p.as_rule() == Rule::field_decl)
                            .map(FieldDecl::from_pair)
                            .collect(),
                    ),
                    other => unreachable!("unexpected enum_variant_data child: {other:?}"),
                }
            });
        Self { name, data, span }
    }
}

impl InterfaceDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::interface_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut name = None;
        let mut type_params = Vec::new();
        let mut methods = Vec::new();
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_pub => visibility = Visibility::Public,
                Rule::kw_interface => {}
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_params => type_params = parse_type_params_from_pair(inner),
                Rule::interface_method => methods.push(InterfaceMethod::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            visibility,
            name: name.expect("interface has name"),
            type_params,
            methods,
            span,
        }
    }
}

impl InterfaceMethod {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::interface_method));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_fn
        let name = Ident::from_pair(inner.next().expect("method has name"));
        let (receiver, params) = parse_method_params(inner.next().expect("method has params"));
        // ret_type wraps type_spec; peel it.
        let mut ret = None;
        let mut body = None;
        for p in inner {
            match p.as_rule() {
                Rule::ret_type => {
                    let ts = p
                        .into_inner()
                        .find(|q| q.as_rule() == Rule::type_spec)
                        .expect("ret_type has type_spec");
                    ret = Some(TypeSpec::from_pair(ts));
                }
                Rule::block => body = Some(Block::from_pair(p)),
                _ => {}
            }
        }
        Self {
            name,
            receiver,
            params,
            ret,
            body,
            span,
        }
    }
}

impl ImplDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::impl_decl));
        let span = Span::from_pest(pair.as_span());
        let mut type_params = Vec::new();
        let mut target = None;
        let mut methods = Vec::new();
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_impl => {}
                Rule::type_params => type_params = parse_type_params_from_pair(inner),
                Rule::type_path => {
                    target = Some(TypeBase::from_type_path_pair(inner));
                }
                Rule::impl_method => methods.push(ImplMethod::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            type_params,
            target: target.expect("impl has target"),
            methods,
            span,
        }
    }
}

impl ImplMethod {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::impl_method));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        // Collect method-level attributes.
        let mut attrs = Vec::new();
        while let Some(first) = inner.peek() {
            if first.as_rule() == Rule::attr {
                attrs.push(Attr::from_pair(inner.next().expect("attr")));
            } else {
                break;
            }
        }
        inner.next(); // kw_fn
        let name = Ident::from_pair(inner.next().expect("method has name"));
        // Optional type_params before method_param_list.
        let mut type_params = Vec::new();
        if let Some(peeked) = inner.peek()
            && peeked.as_rule() == Rule::type_params
        {
            type_params = parse_type_params_from_pair(inner.next().expect("type_params"));
        }
        let (receiver, params) = parse_method_params(inner.next().expect("method has params"));
        let mut ret = None;
        let mut body = None;
        for p in inner {
            match p.as_rule() {
                Rule::ret_type => {
                    let ts = p
                        .into_inner()
                        .find(|q| q.as_rule() == Rule::type_spec)
                        .expect("ret_type has type_spec");
                    ret = Some(TypeSpec::from_pair(ts));
                }
                Rule::block => body = Some(Block::from_pair(p)),
                _ => {}
            }
        }
        Self {
            attrs,
            name,
            type_params,
            receiver,
            params,
            ret,
            body,
            span,
        }
    }
}

impl FnDecl {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::fn_decl));
        let span = Span::from_pest(pair.as_span());
        let mut visibility = Visibility::Private;
        let mut name = None;
        let mut type_params = Vec::new();
        let mut params = Vec::new();
        let mut ret = None;
        let mut body = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::kw_pub => visibility = Visibility::Public,
                Rule::kw_fn => {}
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_params => type_params = parse_type_params_from_pair(inner),
                Rule::fn_param_list => {
                    params = inner
                        .into_inner()
                        .filter(|p| p.as_rule() == Rule::fn_param)
                        .map(FnParam::from_pair)
                        .collect();
                }
                Rule::ret_type => {
                    let ts = inner
                        .into_inner()
                        .find(|q| q.as_rule() == Rule::type_spec)
                        .expect("ret_type has type_spec");
                    ret = Some(TypeSpec::from_pair(ts));
                }
                Rule::block => body = Some(Block::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            visibility,
            name: name.expect("fn has name"),
            type_params,
            params,
            ret,
            body: body.expect("fn has body"),
            span,
        }
    }
}

impl FnParam {
    fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::fn_param));
        let span = Span::from_pest(pair.as_span());
        let mut name = None;
        let mut ty = None;
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::identifier => name = Some(Ident::from_pair(inner)),
                Rule::type_spec => ty = Some(TypeSpec::from_pair(inner)),
                _ => {}
            }
        }
        Self {
            name: name.expect("param has name"),
            ty: ty.expect("param has type"),
            span,
        }
    }
}

/// Parse a `method_param_list` into `(receiver, params)`.
///
/// The receiver is optional (for static methods). If absent, the first pair
/// is a `fn_param` instead.
fn parse_method_params(
    pair: pest::iterators::Pair<'_, crate::parser::Rule>,
) -> (Option<MethodReceiver>, Vec<FnParam>) {
    use crate::parser::Rule;
    debug_assert!(matches!(pair.as_rule(), Rule::method_param_list));
    let mut receiver = None;
    let mut params = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::method_receiver => {
                receiver = Some(parse_receiver(inner));
            }
            Rule::fn_param => params.push(FnParam::from_pair(inner)),
            _ => {}
        }
    }
    (receiver, params)
}

fn parse_receiver(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> MethodReceiver {
    use crate::parser::Rule;
    debug_assert!(matches!(pair.as_rule(), Rule::method_receiver));
    // Grammar: `kw_self | (t_amp ~ kw_mut?) ~ kw_self`
    let mut has_amp = false;
    let mut has_mut = false;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::t_amp => has_amp = true,
            Rule::kw_mut => has_mut = true,
            Rule::kw_self => {}
            _ => {}
        }
    }
    match (has_amp, has_mut) {
        (false, _) => MethodReceiver::Owned,
        (true, false) => MethodReceiver::Ref,
        (true, true) => MethodReceiver::RefMut,
    }
}
