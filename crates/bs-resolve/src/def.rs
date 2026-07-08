//! Definitions — the global symbol table.
//!
//! A [`Def`] is a top-level declaration (type, function, system, etc.) or a
//! constructor synthesized from a type declaration. Each def gets a unique
//! [`DefId`] used by later passes (type checker, codegen) to reference it.
//!
//! # Module structure
//!
//! The DefMap is **globally flat** — all defs from all modules live in one
//! `Vec<Def>` with unique `DefId`s. Modules are tracked separately via
//! [`ModuleId`] → [`ModuleScope`] mappings, where each `ModuleScope` holds
//! the type/value namespace HashMaps for that module. This avoids recursive
//! `Box<DefMap>` and keeps `DefId`s globally unique.

use std::collections::HashMap;

use bs_ast::ident::Path;
use bs_ast::span::Span;

/// Uniquely identifies a definition in the symbol table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DefId(pub u32);

/// Uniquely identifies a module in the DefMap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModuleId(pub u32);

/// A top-level definition or synthesized constructor.
#[derive(Debug, Clone)]
pub struct Def {
    pub id: DefId,
    pub kind: DefKind,
    /// The simple name of this def (e.g. `Health`, `resolve_aoe`).
    pub name: String,
    pub span: Span,
}

/// What kind of definition is this?
///
/// `Ctor` entries are synthesized from type declarations — a
/// `#[component] struct Foo(f32)` produces a `Struct(Component)` def in
/// the type namespace *and* a `Ctor(Struct, Fn)` def in the value namespace.
#[derive(Debug, Clone)]
pub enum DefKind {
    /// A `struct` declaration. The [`StructKind`] distinguishes plain
    /// values from Bevy components/resources/messages (via attributes).
    Struct(StructKind),
    /// An `enum` declaration.
    Enum,
    /// A variant of an enum.
    EnumVariant {
        /// The enum this variant belongs to.
        enum_id: DefId,
        /// The index of this variant in the enum's variant list
        /// (0-based, in declaration order). Used by MIR lowering to
        /// generate `SwitchInt` on the discriminant.
        variant_idx: u32,
    },
    /// An `interface` declaration (duck-typed method signatures).
    Interface,
    Fn,
    System,
    ScheduleLabel,
    SystemSet,
    Plugin,
    App,
    /// A sub-module declared with `mod foo;`.
    /// `module_id` points into the DefMap's module table.
    Module {
        module_id: ModuleId,
    },
    /// A synthesized constructor for a tuple/unit struct or enum variant.
    Ctor {
        of: CtorOf,
        kind: CtorKind,
        variant_id: Option<DefId>,
    },
}

/// The semantic role of a `struct` in the ECS world.
///
/// Determined by the attribute on the struct declaration:
/// - No attribute → `Value` (a plain data type)
/// - `#[component]` → `Component`
/// - `#[resource]` → `Resource`
/// - `#[message]` → `Message`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StructKind {
    /// A plain value type (no Bevy attribute).
    Value,
    /// An ECS component (`#[component]`).
    Component,
    /// An ECS resource (`#[resource]`).
    Resource,
    /// An ECS event/message (`#[message]`).
    Message,
}

/// What a constructor constructs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtorOf {
    Struct,
    Variant,
}

/// How a constructor is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtorKind {
    /// `Foo(a, b)` — tuple constructor, called like a function.
    Fn,
    /// `Foo` — unit constructor, a constant value.
    Const,
}

/// Whether a name lives in the type or value namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    Type,
    Value,
}

/// The per-module namespace table — maps `(namespace, name)` → [`DefId`].
///
/// Each module has its own `ModuleScope`, so name resolution is
/// module-scoped even though all defs share a global id space. The
/// `parent` field allows path resolution to walk up the module hierarchy
/// (a child module can see names from its parent, like Rust's item paths).
#[derive(Debug, Default, Clone)]
pub struct ModuleScope {
    type_ns: HashMap<String, DefId>,
    value_ns: HashMap<String, DefId>,
    /// Names brought in by a *private* `use` (as opposed to `pub use` or a
    /// native declaration). These resolve locally ([`lookup`](Self::lookup)) but
    /// are **not** re-exported — [`iter`](Self::iter), the glob-import surface,
    /// skips them, matching Rust's `use` (private) vs `pub use` (re-export).
    private_imports: std::collections::HashSet<(Namespace, String)>,
    /// Parent module in the hierarchy. `None` for the root module.
    parent: Option<ModuleId>,
}

impl ModuleScope {
    /// Insert a name→DefId mapping in the given namespace. This is a *public*
    /// entry (native declaration or `pub use`) — visible to glob re-export.
    pub fn insert(&mut self, ns: Namespace, name: String, id: DefId) {
        // A public insert overrides any prior private-import marker for the name.
        self.private_imports.remove(&(ns, name.clone()));
        match ns {
            Namespace::Type => {
                self.type_ns.insert(name, id);
            }
            Namespace::Value => {
                self.value_ns.insert(name, id);
            }
        }
    }

    /// Insert a name→DefId mapping brought in by a private `use`: resolvable
    /// locally but not re-exported through glob imports.
    pub fn insert_private(&mut self, ns: Namespace, name: String, id: DefId) {
        self.private_imports.insert((ns, name.clone()));
        match ns {
            Namespace::Type => {
                self.type_ns.insert(name, id);
            }
            Namespace::Value => {
                self.value_ns.insert(name, id);
            }
        }
    }

    /// Number of name→DefId entries in this module (both namespaces).
    pub fn name_count(&self) -> usize {
        self.type_ns.len() + self.value_ns.len()
    }

    /// Look up a single name in a namespace within this module (sees both public
    /// entries and private imports).
    pub fn lookup(&self, ns: Namespace, name: &str) -> Option<DefId> {
        match ns {
            Namespace::Type => self.type_ns.get(name).copied(),
            Namespace::Value => self.value_ns.get(name).copied(),
        }
    }

    /// Iterate over the module's **re-exportable** (name, DefId) pairs — public
    /// entries only, skipping private imports. This is what glob imports read.
    pub fn iter(&self) -> impl Iterator<Item = (Namespace, &str, DefId)> {
        let type_iter = self
            .type_ns
            .iter()
            .filter(|(n, _)| {
                !self
                    .private_imports
                    .contains(&(Namespace::Type, (*n).clone()))
            })
            .map(|(n, id)| (Namespace::Type, n.as_str(), *id));
        let value_iter = self
            .value_ns
            .iter()
            .filter(|(n, _)| {
                !self
                    .private_imports
                    .contains(&(Namespace::Value, (*n).clone()))
            })
            .map(|(n, id)| (Namespace::Value, n.as_str(), *id));
        type_iter.chain(value_iter)
    }
}

/// The global symbol table.
///
/// All defs from all modules live in a single `defs: Vec<Def>` with globally
/// unique `DefId`s. Each module's name→DefId mappings are stored in
/// `modules: Vec<ModuleScope>`. The root module is always `ModuleId(0)`.
///
/// `Default::default()` pre-allocates the root module so that
/// `DefMap::default()` + `insert()` works for the single-module case.
#[derive(Debug, Clone)]
pub struct DefMap {
    defs: Vec<Def>,
    modules: Vec<ModuleScope>,
}

impl Default for DefMap {
    fn default() -> Self {
        Self::new()
    }
}

impl DefMap {
    /// Create a new DefMap with a root module pre-allocated.
    pub fn new() -> Self {
        Self {
            defs: Vec::new(),
            modules: vec![ModuleScope::default()],
        }
    }

    /// Allocate a new child module of `parent`, returning its id.
    pub fn new_module_with_parent(&mut self, parent: ModuleId) -> ModuleId {
        let id = ModuleId(self.modules.len() as u32);
        self.modules.push(ModuleScope {
            parent: Some(parent),
            ..Default::default()
        });
        id
    }

    /// Allocate a new root-level module (no parent). Kept for
    /// compatibility — prefer [`DefMap::new_module_with_parent`].
    pub fn new_module(&mut self) -> ModuleId {
        let id = ModuleId(self.modules.len() as u32);
        self.modules.push(ModuleScope::default());
        id
    }

    /// Get a module scope by id.
    pub fn module(&self, id: ModuleId) -> &ModuleScope {
        &self.modules[id.0 as usize]
    }

    /// Get a module scope by id, mutably.
    pub fn module_mut(&mut self, id: ModuleId) -> &mut ModuleScope {
        &mut self.modules[id.0 as usize]
    }

    /// Total number of name→DefId entries across all module scopes (both
    /// namespaces). Used to detect a fixpoint when resolving `use` imports
    /// iteratively (re-running until no new alias appears).
    pub fn total_name_count(&self) -> usize {
        self.modules.iter().map(|m| m.name_count()).sum()
    }

    /// The root module's id (always 0).
    pub const fn root_module() -> ModuleId {
        ModuleId(0)
    }

    /// Insert a new def into the root module, returning its id.
    ///
    /// This is a convenience for the common single-module case. For
    /// multi-module DefMaps, use [`DefMap::insert_in`].
    pub fn insert(&mut self, def: Def) -> DefId {
        self.insert_in(def, Self::root_module())
    }

    /// Insert a new def into a specific module, returning its id.
    ///
    /// The def's `id` field is overwritten with the assigned id.
    pub fn insert_in(&mut self, mut def: Def, module: ModuleId) -> DefId {
        let id = DefId(self.defs.len() as u32);
        def.id = id;
        let name = def.name.clone();
        let ns = def.kind.namespace();
        self.defs.push(def);
        self.module_mut(module).insert(ns, name, id);
        id
    }

    /// Insert a name→DefId alias into a module's namespace (without
    /// creating a new def). Used by `use` declarations to re-export
    /// an existing def under a (possibly different) name.
    pub fn insert_alias(&mut self, module: ModuleId, ns: Namespace, name: String, id: DefId) {
        self.module_mut(module).insert(ns, name, id);
    }

    /// Insert a *private*-import alias (a plain `use`): resolvable in `module`
    /// but not re-exported through glob imports. See [`ModuleScope::iter`].
    pub fn insert_alias_private(
        &mut self,
        module: ModuleId,
        ns: Namespace,
        name: String,
        id: DefId,
    ) {
        self.module_mut(module).insert_private(ns, name, id);
    }

    /// Look up a single-segment name in the root module's namespace.
    pub fn lookup(&self, ns: Namespace, name: &str) -> Option<DefId> {
        self.module(Self::root_module()).lookup(ns, name)
    }

    /// Look up a single-segment name in a specific module's namespace
    /// (no parent walk).
    pub fn lookup_in(&self, ns: Namespace, name: &str, module: ModuleId) -> Option<DefId> {
        self.module(module).lookup(ns, name)
    }

    /// Look up a single-segment name in a specific module's namespace,
    /// walking up the parent chain if not found.
    ///
    /// This mirrors Rust's behavior: a name not found in the current
    /// module is looked up in the parent module, grandparent, etc.
    pub fn lookup_in_with_parent_walk(
        &self,
        ns: Namespace,
        name: &str,
        module: ModuleId,
    ) -> Option<DefId> {
        let mut current = Some(module);
        while let Some(mid) = current {
            if let Some(id) = self.module(mid).lookup(ns, name) {
                return Some(id);
            }
            current = self.module(mid).parent;
        }
        None
    }

    /// Resolve a [`Path`] in the root module's namespace.
    ///
    /// Multi-segment paths walk through modules:
    /// - `foo::bar` — look up `foo` as a module, then `bar` in that module.
    /// - `Foo::Variant` — look up `Foo` as an enum, then `Variant` as a variant.
    /// - `foo::bar::Baz` — walk through `foo` → `bar` modules, then `Baz`.
    pub fn resolve_path(&self, ns: Namespace, path: &Path) -> Option<PathResolution> {
        self.resolve_path_from(ns, path, Self::root_module())
    }

    /// Resolve a [`Path`] starting from a specific module.
    ///
    /// This is the module-aware path resolver. For `foo::bar` it looks up
    /// `foo` starting from `start_module` (walking up the parent chain if
    /// not found); if `foo` is a module, it then looks up `bar` in `foo`'s
    /// module scope. If `foo` is an enum, it resolves `bar` as a variant.
    ///
    /// Parent-walking only applies to the **first** segment — once we've
    /// entered a module, subsequent segments resolve within that module
    /// (no parent walk).
    pub fn resolve_path_from(
        &self,
        ns: Namespace,
        path: &Path,
        start_module: ModuleId,
    ) -> Option<PathResolution> {
        let segs = &path.segments;
        match segs.len() {
            1 => self
                .lookup_in_with_parent_walk(ns, &segs[0].name, start_module)
                .map(PathResolution::Resolved),
            2 => {
                let first = &segs[0].name;
                let second = &segs[1].name;

                // Try module resolution first: foo::bar
                // Walk up the parent chain to find `foo`.
                if let Some(module_def_id) =
                    self.lookup_in_with_parent_walk(Namespace::Type, first, start_module)
                {
                    let module_def = self.get(module_def_id)?;
                    if let DefKind::Module { module_id } = &module_def.kind {
                        return self
                            .module(*module_id)
                            .lookup(ns, second)
                            .map(PathResolution::Resolved);
                    }
                }

                // Fall back to Enum::Variant resolution.
                let enum_id =
                    self.lookup_in_with_parent_walk(Namespace::Type, first, start_module)?;
                let enum_def = self.get(enum_id)?;
                if !matches!(enum_def.kind, DefKind::Enum) {
                    return None;
                }
                let variant_id = self
                    .defs
                    .iter()
                    .find(|d| {
                        matches!(
                            d.kind,
                            DefKind::EnumVariant { enum_id: e, .. } if e == enum_id
                        ) && d.name == *second
                    })
                    .map(|d| d.id)?;
                match ns {
                    Namespace::Type => Some(PathResolution::Resolved(variant_id)),
                    Namespace::Value => {
                        let ctor_id = self.defs.iter().find(|d| {
                            matches!(
                                d.kind,
                                DefKind::Ctor {
                                    of: CtorOf::Variant,
                                    variant_id: Some(v),
                                    ..
                                } if v == variant_id
                            )
                        })?;
                        Some(PathResolution::Resolved(ctor_id.id))
                    }
                }
            }
            _ => {
                // 3+ segments: walk through modules, then the last two
                // segments are resolved as Module::Item or Enum::Variant.
                let n = segs.len();
                let mut current_module = start_module;

                // Walk through all segments except the last two.
                // These must all be modules.
                for (i, seg) in segs.iter().take(n - 2).enumerate() {
                    let seg = &seg.name;
                    let def_id = if i == 0 {
                        self.lookup_in_with_parent_walk(Namespace::Type, seg, current_module)?
                    } else {
                        self.module(current_module).lookup(Namespace::Type, seg)?
                    };
                    let def = self.get(def_id)?;
                    let DefKind::Module { module_id } = &def.kind else {
                        return None;
                    };
                    current_module = *module_id;
                }

                // The last two segments: resolve as Module::Item or
                // Enum::Variant, starting from current_module.
                let first = &segs[n - 2].name;
                let second = &segs[n - 1].name;

                // Try module resolution: foo::bar
                if let Some(module_def_id) =
                    self.module(current_module).lookup(Namespace::Type, first)
                {
                    let module_def = self.get(module_def_id)?;
                    if let DefKind::Module { module_id } = &module_def.kind {
                        return self
                            .module(*module_id)
                            .lookup(ns, second)
                            .map(PathResolution::Resolved);
                    }
                }

                // Fall back to Enum::Variant resolution.
                let enum_id = self.module(current_module).lookup(Namespace::Type, first)?;
                let enum_def = self.get(enum_id)?;
                if !matches!(enum_def.kind, DefKind::Enum) {
                    return None;
                }
                let variant_id = self
                    .defs
                    .iter()
                    .find(|d| {
                        matches!(
                            d.kind,
                            DefKind::EnumVariant { enum_id: e, .. } if e == enum_id
                        ) && d.name == *second
                    })
                    .map(|d| d.id)?;
                match ns {
                    Namespace::Type => Some(PathResolution::Resolved(variant_id)),
                    Namespace::Value => {
                        let ctor_id = self.defs.iter().find(|d| {
                            matches!(
                                d.kind,
                                DefKind::Ctor {
                                    of: CtorOf::Variant,
                                    variant_id: Some(v),
                                    ..
                                } if v == variant_id
                            )
                        })?;
                        Some(PathResolution::Resolved(ctor_id.id))
                    }
                }
            }
        }
    }

    /// Get a def by id.
    pub fn get(&self, id: DefId) -> Option<&Def> {
        self.defs.get(id.0 as usize)
    }

    /// Iterate over all defs.
    pub fn iter(&self) -> impl Iterator<Item = &Def> {
        self.defs.iter()
    }

    /// Find all variants (and their constructors) of an enum.
    ///
    /// Returns a list of `(variant_name, type_ns_def_id, value_ns_def_id)`
    /// where `type_ns_def_id` is the `EnumVariant` def and
    /// `value_ns_def_id` is the `Ctor(Variant, ..)` def (or the same
    /// for unit variants that have no separate ctor — actually unit
    /// variants do get a `Ctor(Variant, Const)` def).
    ///
    /// Used by `use Enum::*` glob imports.
    pub fn enum_variants(&self, enum_id: DefId) -> Vec<(String, DefId, Option<DefId>)> {
        let mut result = Vec::new();
        for d in &self.defs {
            if let DefKind::EnumVariant { enum_id: e, .. } = &d.kind
                && *e == enum_id
            {
                let variant_id = d.id;
                // Find the matching constructor (if any).
                let ctor_id = self.defs.iter().find(|c| {
                    matches!(
                        &c.kind,
                        DefKind::Ctor {
                            of: CtorOf::Variant,
                            variant_id: Some(v),
                            ..
                        } if *v == variant_id
                    )
                });
                result.push((d.name.clone(), variant_id, ctor_id.map(|c| c.id)));
            }
        }
        result
    }

    /// 查询一个枚举变体的 `variant_idx`（在枚举中的声明顺序索引）。
    /// 用于 MIR lowering 生成 `SwitchInt` 判别式分支。
    ///
    /// `variant_def_id` 是 `DefKind::EnumVariant` 对应的 DefId。
    pub fn variant_idx(&self, variant_def_id: DefId) -> Option<u32> {
        let def = self.get(variant_def_id)?;
        match &def.kind {
            DefKind::EnumVariant { variant_idx, .. } => Some(*variant_idx),
            _ => None,
        }
    }
}

/// Result of resolving a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathResolution {
    /// Resolved to a definition.
    Resolved(DefId),
}

impl DefKind {
    /// Which namespace does this def kind live in?
    pub fn namespace(&self) -> Namespace {
        match self {
            DefKind::Struct(..)
            | DefKind::Enum
            | DefKind::EnumVariant { .. }
            | DefKind::Interface
            | DefKind::ScheduleLabel
            | DefKind::SystemSet
            | DefKind::Module { .. } => Namespace::Type,
            DefKind::Fn
            | DefKind::System
            | DefKind::Plugin
            | DefKind::App
            | DefKind::Ctor { .. } => Namespace::Value,
        }
    }

    /// Is this a constructor?
    pub fn ctor_kind(&self) -> Option<(CtorOf, CtorKind)> {
        match self {
            DefKind::Ctor { of, kind, .. } => Some((*of, *kind)),
            _ => None,
        }
    }
}
