//! Schedule labels, system sets, plugin blocks, and app entry points.
//!
//! These are the top-level "assembly" declarations that wire systems into
//! Bevy's schedule graph and assemble plugins into runnable apps. See
//! `spec/intro.md` §5 for the design rationale.

use crate::expr::Expr;
use crate::ident::{Ident, Path};
use crate::span::Span;

/// `schedule label X;` — custom ScheduleLabel.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleLabelDecl {
    pub name: Ident,
    pub span: Span,
}

/// `system set X;` — custom SystemSet.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemSetDecl {
    pub name: Ident,
    pub span: Span,
}

/// `plugin X { ... }` — assembly unit, mirrors `impl Plugin for X`.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginDecl {
    pub name: Ident,
    pub items: Vec<PluginItem>,
    pub span: Span,
}

/// One item inside a `plugin { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginItem {
    /// `register component/resource/message T;`
    Register {
        kind: RegisterKind,
        ty: Path,
        span: Span,
    },
    /// `init resource T;` — insert default-constructed resource.
    InitResource { ty: Path, span: Span },
    /// `schedule <Label> { ... }` — wire systems under a ScheduleLabel.
    Schedule(ScheduleBlock),
    /// `use plugin X;` — depend on another plugin.
    UsePlugin { plugin: Path, span: Span },
}

/// What kind of type to register.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegisterKind {
    Component,
    Resource,
    Message,
}

/// `schedule <Label> { system ...; system ...; }` block inside a plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleBlock {
    pub label: Path,
    pub items: Vec<ScheduleItem>,
    pub span: Span,
}

/// One `system X in_set S after Y run_if(...);` entry inside a schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleItem {
    /// The system's path (may be cross-module: `combat::resolve_aoe`).
    pub system: Path,
    /// `in_set S` — optional system set membership.
    pub in_set: Option<Path>,
    /// `before X` / `after X` — zero or more ordering constraints.
    pub orderings: Vec<ScheduleOrdering>,
    /// `run_if(expr)` — optional condition.
    pub condition: Option<Expr>,
    pub span: Span,
}

/// A `.before(X)` / `.after(X)` clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleOrdering {
    Before { other: Path },
    After { other: Path },
}

/// `app X { ... }` — entry point / variant.
#[derive(Debug, Clone, PartialEq)]
pub struct AppDecl {
    pub name: Ident,
    pub items: Vec<AppItem>,
    pub span: Span,
}

/// One item inside an `app { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub enum AppItem {
    /// `use plugin X;`
    UsePlugin { plugin: Path, span: Span },
    /// `init resource T;`
    InitResource { ty: Path, span: Span },
}

impl ScheduleLabelDecl {
    /// Construct from a pest `schedule_label_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::schedule_label_decl));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_schedule
        inner.next(); // kw_label
        let name = Ident::from_pair(inner.next().expect("schedule_label has name"));
        Self { name, span }
    }
}

impl SystemSetDecl {
    /// Construct from a pest `system_set_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::system_set_decl));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_system
        inner.next(); // kw_set
        let name = Ident::from_pair(inner.next().expect("system_set has name"));
        Self { name, span }
    }
}

impl PluginDecl {
    /// Construct from a pest `plugin_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::plugin_decl));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_plugin
        let name = Ident::from_pair(inner.next().expect("plugin has name"));
        let items = inner
            .filter(|p| p.as_rule() == Rule::plugin_item)
            .map(PluginItem::from_pair)
            .collect();
        Self { name, items, span }
    }
}

impl PluginItem {
    /// Construct from a pest `plugin_item` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::plugin_item));
        let span = Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("plugin_item has one child");
        match inner.as_rule() {
            Rule::schedule_block => PluginItem::Schedule(ScheduleBlock::from_pair(inner)),
            Rule::plugin_register => {
                let mut p = inner.into_inner();
                p.next(); // kw_register
                let kind_pair = p.next().expect("register has kind");
                let kind = match kind_pair.as_rule() {
                    Rule::kw_component => RegisterKind::Component,
                    Rule::kw_resource => RegisterKind::Resource,
                    Rule::kw_message => RegisterKind::Message,
                    other => unreachable!("unexpected register kind: {other:?}"),
                };
                let ty = Path::from_pair(p.next().expect("register has type"));
                PluginItem::Register { kind, ty, span }
            }
            Rule::plugin_init_resource => {
                let mut p = inner.into_inner();
                p.next(); // kw_init
                p.next(); // kw_resource
                let ty = Path::from_pair(p.next().expect("init resource has type"));
                PluginItem::InitResource { ty, span }
            }
            Rule::plugin_use => {
                let mut p = inner.into_inner();
                p.next(); // kw_use
                p.next(); // kw_plugin
                let plugin = Path::from_pair(p.next().expect("use plugin has target"));
                PluginItem::UsePlugin { plugin, span }
            }
            other => unreachable!("unexpected plugin_item child: {other:?}"),
        }
    }
}

impl ScheduleBlock {
    /// Construct from a pest `schedule_block` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::schedule_block));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_schedule
        let label = Path::from_pair(inner.next().expect("schedule_block has label"));
        let items = inner
            .filter(|p| p.as_rule() == Rule::schedule_item)
            .map(ScheduleItem::from_pair)
            .collect();
        Self { label, items, span }
    }
}

impl ScheduleItem {
    /// Construct from a pest `schedule_item` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::schedule_item));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_system
        let system = Path::from_pair(inner.next().expect("schedule_item has system"));
        let mut in_set = None;
        let mut orderings = Vec::new();
        let mut condition = None;
        for p in inner {
            match p.as_rule() {
                Rule::kw_in_set => {
                    // followed by a path
                    // The path is the next pair in the original iterator,
                    // but we've already consumed kw_in_set. Need to restructure.
                    // Actually pest groups `kw_in_set ~ path` so the path
                    // comes as the next pair here.
                    let path_pair = p.into_inner().next();
                    if let Some(pp) = path_pair {
                        in_set = Some(Path::from_pair(pp));
                    }
                }
                Rule::schedule_ordering => {
                    let mut q = p.into_inner();
                    let kw = q.next().expect("ordering has kw");
                    let other = Path::from_pair(q.next().expect("ordering has target"));
                    match kw.as_rule() {
                        Rule::kw_before => orderings.push(ScheduleOrdering::Before { other }),
                        Rule::kw_after => orderings.push(ScheduleOrdering::After { other }),
                        other_rule => unreachable!("unexpected ordering kw: {other_rule:?}"),
                    }
                }
                Rule::schedule_condition => {
                    // schedule_condition = { kw_run_if ~ t_lparen ~ expr ~ t_rparen }
                    let expr_pair = p
                        .into_inner()
                        .find(|q| matches!(q.as_rule(), Rule::expr | Rule::expr_cond))
                        .expect("condition has expr");
                    condition = Some(Expr::from_pair(expr_pair));
                }
                _ => {}
            }
        }
        Self {
            system,
            in_set,
            orderings,
            condition,
            span,
        }
    }
}

impl AppDecl {
    /// Construct from a pest `app_decl` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::app_decl));
        let span = Span::from_pest(pair.as_span());
        let mut inner = pair.into_inner();
        inner.next(); // kw_app
        let name = Ident::from_pair(inner.next().expect("app has name"));
        let items = inner
            .filter(|p| p.as_rule() == Rule::app_item)
            .map(AppItem::from_pair)
            .collect();
        Self { name, items, span }
    }
}

impl AppItem {
    /// Construct from a pest `app_item` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        debug_assert!(matches!(pair.as_rule(), Rule::app_item));
        let span = Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("app_item has one child");
        match inner.as_rule() {
            Rule::plugin_use => {
                let mut p = inner.into_inner();
                p.next(); // kw_use
                p.next(); // kw_plugin
                let plugin = Path::from_pair(p.next().expect("use plugin has target"));
                AppItem::UsePlugin { plugin, span }
            }
            Rule::plugin_init_resource => {
                let mut p = inner.into_inner();
                p.next(); // kw_init
                p.next(); // kw_resource
                let ty = Path::from_pair(p.next().expect("init resource has type"));
                AppItem::InitResource { ty, span }
            }
            other => unreachable!("unexpected app_item child: {other:?}"),
        }
    }
}
