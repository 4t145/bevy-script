//! The resolver — walks the AST and binds name references to definitions.
//!
//! Two-pass:
//! 1. **Collect**: walk all top-level items, register them in [`DefMap`].
//!    This handles forward references — a function can call another function
//!    defined later in the file. For multi-module trees, sub-modules are
//!    collected recursively, each getting its own [`ModuleId`].
//! 2. **Resolve**: walk all expressions / patterns / types, binding name
//!    references to [`DefId`]s or [`LocalId`]s via [`ScopeChain`].

use std::collections::HashMap;

use bs_ast::ident::{Ident, Path};
use bs_ast::item::{
    EnumDecl, EnumVariant, FnDecl, ImplDecl, InterfaceDecl, Item, ItemKind, Module, StructBody,
    StructDecl, UseDecl, VariantData,
};
use bs_ast::span::Span;
use bs_ast::stmt::{Block, Stmt, StmtKind};
use bs_ast::system::SystemDecl;

use crate::builtins::Builtins;
use crate::def::{
    CtorKind, CtorOf, Def, DefId, DefKind, DefMap, ModuleId, Namespace, PathResolution, StructKind,
};
use crate::error::{ResolveError, ResolveResult, SpannedError};
use crate::scope::{Local, LocalId, ScopeChain, ScopeId};

/// The output of name resolution — a [`DefMap`] plus resolved references.
#[derive(Debug)]
pub struct ResolvedModule {
    /// The global symbol table.
    pub def_map: DefMap,
    /// For each expression / pattern / type, the resolved definition or local.
    /// Keyed by byte offset of the reference's span start (a cheap unique id).
    pub resolutions: HashMap<usize, Resolution>,
}

/// A resolved name reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// A local binding (let / param / for / match).
    Local(LocalId),
    /// A top-level definition.
    Def(DefId),
}

/// The resolver. Holds the DefMap being built and the current scope chain.
pub struct Resolver {
    def_map: DefMap,
    /// The module currently being processed. Defs are inserted into this
    /// module's namespace; path resolution starts from here.
    current_module: ModuleId,
    scopes: ScopeChain,
    resolutions: HashMap<usize, Resolution>,
    errors: Vec<SpannedError>,
    /// Counter for generating unique LocalIds.
    next_local: u32,
    /// Generic type parameter names active in the current context (e.g.
    /// `["S"]` while resolving `impl[S] Vec[S]`). When resolving a
    /// `TypeSpec` whose path is a single segment matching one of these
    /// names, it's a type parameter — not an unresolved type.
    type_params: Vec<String>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    /// Create a new resolver with the core prelude builtins pre-registered
    /// (`Option`/`Some`/`None`).
    pub fn new() -> Self {
        Self::with_builtins(Builtins::new())
    }

    /// Create a new resolver with custom builtins injected before user code.
    ///
    /// This is the extension point for standard library and Bevy host
    /// adapters to register their types (e.g. `Entity`, `Commands`,
    /// `String`, `Vec`) before user code is collected.
    pub fn with_builtins(builtins: Builtins) -> Self {
        let mut def_map = DefMap::new();
        builtins.inject(&mut def_map);
        Self {
            def_map,
            current_module: DefMap::root_module(),
            scopes: ScopeChain::new(),
            resolutions: HashMap::new(),
            errors: Vec::new(),
            next_local: 0,
            type_params: Vec::new(),
        }
    }

    /// Borrow the resolver's `DefMap` — for testing / introspection.
    pub fn def_map(&self) -> &DefMap {
        &self.def_map
    }

    /// Run name resolution on a single module (no sub-modules).
    pub fn resolve(module: &Module) -> ResolveResult<ResolvedModule> {
        let mut resolver = Resolver::new();
        resolver.collect_defs(module);
        resolver.resolve_module_items(module);
        if resolver.errors.is_empty() {
            Ok(ResolvedModule {
                def_map: resolver.def_map,
                resolutions: resolver.resolutions,
            })
        } else {
            Err(resolver.errors)
        }
    }

    /// Run name resolution on a single module, with the standard library
    /// pre-loaded as a prelude.
    ///
    /// The std lib's types and `#[intrinsic]` method declarations are
    /// collected into the same `DefMap` before the user's module, making
    /// `f32::sqrt`, `String::len`, etc. visible to name resolution.
    pub fn resolve_with_std(module: &Module) -> ResolveResult<ResolvedModule> {
        let std_loaded = crate::loader::load_std();
        let mut resolver = Resolver::new();
        // Collect std lib defs first (into root module scope).
        resolver.collect_loaded(&std_loaded);
        // Then collect user defs into the same root module.
        resolver.collect_defs(module);
        // Resolve std lib items (impl bodies — mostly bodyless intrinsics).
        resolver.resolve_loaded_items(&std_loaded);
        // Resolve user module items.
        resolver.resolve_module_items(module);
        if resolver.errors.is_empty() {
            Ok(ResolvedModule {
                def_map: resolver.def_map,
                resolutions: resolver.resolutions,
            })
        } else {
            Err(resolver.errors)
        }
    }

    /// Run name resolution on a loaded module tree.
    ///
    /// Recursively collects defs from the root module and all sub-modules
    /// (declared via `mod foo;`), building a single DefMap with module-
    /// path-aware name resolution.
    pub fn resolve_loaded(loaded: &crate::loader::LoadedModule) -> ResolveResult<ResolvedModule> {
        let mut resolver = Resolver::new();
        resolver.collect_loaded(loaded);
        resolver.resolve_loaded_items(loaded);
        if resolver.errors.is_empty() {
            Ok(ResolvedModule {
                def_map: resolver.def_map,
                resolutions: resolver.resolutions,
            })
        } else {
            Err(resolver.errors)
        }
    }

    /// Run name resolution on a loaded module tree, with the standard
    /// library pre-loaded as a prelude.
    pub fn resolve_loaded_with_std(
        loaded: &crate::loader::LoadedModule,
    ) -> ResolveResult<ResolvedModule> {
        let std_loaded = crate::loader::load_std();
        let mut resolver = Resolver::new();
        // Collect std lib first.
        resolver.collect_loaded(&std_loaded);
        // Then collect user's module tree.
        resolver.collect_loaded(loaded);
        // Resolve std lib items.
        resolver.resolve_loaded_items(&std_loaded);
        // Resolve user module items.
        resolver.resolve_loaded_items(loaded);
        if resolver.errors.is_empty() {
            Ok(ResolvedModule {
                def_map: resolver.def_map,
                resolutions: resolver.resolutions,
            })
        } else {
            Err(resolver.errors)
        }
    }

    // ===== Pass 1: Collect =====

    /// Collect all top-level definitions from a single module into the
    /// `DefMap`'s current module scope.
    pub fn collect_defs(&mut self, module: &Module) {
        for item in &module.items {
            self.collect_item(item);
        }
    }

    /// Collect defs from a loaded module tree, recursively processing
    /// sub-modules declared via `mod foo;`.
    ///
    /// Each sub-module gets its own [`ModuleId`] in the flat DefMap. The
    /// parent module gets a `DefKind::Module { module_id }` def in its type
    /// namespace so that `foo::bar` paths can walk into the sub-module.
    pub fn collect_loaded(&mut self, loaded: &crate::loader::LoadedModule) {
        // Collect all items in this module (including `mod foo;` which is
        // a no-op during collect — we process children separately below).
        for item in &loaded.module.items {
            self.collect_item(item);
        }
        // Recursively collect sub-modules. For each `mod foo;` child, we:
        // 1. Allocate a new ModuleId (with parent set to current module)
        // 2. Recursively collect the child's defs into that module
        // 3. Register `foo` as a `DefKind::Module` in the parent's type ns
        for (name, child) in &loaded.children {
            let child_module_id = self.def_map.new_module_with_parent(self.current_module);
            // Register the module def in the parent's type namespace.
            self.def_map.insert_in(
                Def {
                    id: DefId(u32::MAX), // overwritten by insert_in
                    kind: DefKind::Module {
                        module_id: child_module_id,
                    },
                    name: name.clone(),
                    span: Span::zero(),
                },
                self.current_module,
            );
            // Switch to the child module and recurse.
            let parent_module = self.current_module;
            self.current_module = child_module_id;
            self.collect_loaded(child);
            self.current_module = parent_module;
        }
    }

    /// Resolve items in a loaded module tree, recursively.
    ///
    /// Each module's items are resolved in the context of that module
    /// (so `use foo::bar;` in a sub-module resolves relative to the
    /// sub-module's namespace). The `module_id` parameter is the
    /// [`ModuleId`] assigned to this module during [`collect_loaded`].
    pub fn resolve_loaded_items(&mut self, loaded: &crate::loader::LoadedModule) {
        // Resolve `use` imports first, to a fixpoint: a `use a::*` may pull in
        // names that `a` itself only gained via its own `pub use b::X`, so a
        // single order-dependent pass can miss re-exports. Re-running until the
        // alias count stabilizes makes import resolution order-independent.
        self.resolve_uses_to_fixpoint(loaded, DefMap::root_module());
        self.resolve_loaded_items_in(loaded, DefMap::root_module());
    }

    /// Resolve `use` imports across a module tree, repeating until no new alias
    /// appears (a fixpoint). Order-independent — handles glob imports of modules
    /// whose names come from their own `pub use` re-exports.
    fn resolve_uses_to_fixpoint(
        &mut self,
        loaded: &crate::loader::LoadedModule,
        root_module: ModuleId,
    ) {
        // Bounded so a pathological cycle can't loop forever; each pass either
        // adds ≥1 alias or we stop.
        let max_passes = 64;
        for _ in 0..max_passes {
            let before = self.def_map.total_name_count();
            self.resolve_uses_in(loaded, root_module);
            if self.def_map.total_name_count() == before {
                break;
            }
        }
    }

    /// Resolve only the `use` decls in this module (and recurse into children),
    /// leaving item bodies for the main pass. `use` aliases are idempotent, so
    /// this is safe to run repeatedly for the fixpoint.
    fn resolve_uses_in(&mut self, loaded: &crate::loader::LoadedModule, module_id: ModuleId) {
        self.current_module = module_id;
        let root = self.scopes.push_root();
        for item in &loaded.module.items {
            if let ItemKind::Use(d) = &item.kind {
                self.resolve_use(d, root);
            }
        }
        let child_module_ids = self.child_module_ids(module_id);
        for (name, child) in &loaded.children {
            if let Some(child_module_id) = child_module_ids
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, id)| *id)
            {
                self.resolve_uses_in(child, child_module_id);
            }
        }
        self.current_module = module_id;
    }

    /// The `(name, ModuleId)` of each sub-module registered in `module_id`'s type
    /// namespace (via `mod foo;`).
    fn child_module_ids(&self, module_id: ModuleId) -> Vec<(String, ModuleId)> {
        self.def_map
            .module(module_id)
            .iter()
            .filter_map(|(ns, name, def_id)| {
                if ns != Namespace::Type {
                    return None;
                }
                match self.def_map.get(def_id)?.kind {
                    DefKind::Module { module_id } => Some((name.to_string(), module_id)),
                    _ => None,
                }
            })
            .collect()
    }

    fn resolve_loaded_items_in(
        &mut self,
        loaded: &crate::loader::LoadedModule,
        module_id: ModuleId,
    ) {
        self.current_module = module_id;
        let root = self.scopes.push_root();
        for item in &loaded.module.items {
            // `use` decls were resolved to a fixpoint before this pass.
            if matches!(item.kind, ItemKind::Use(_)) {
                continue;
            }
            self.resolve_item(item, root);
        }
        // Recursively resolve sub-module items.
        let child_module_ids = self.child_module_ids(module_id);
        for (name, child) in &loaded.children {
            let Some(child_module_id) = child_module_ids
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, id)| *id)
            else {
                continue;
            };
            self.resolve_loaded_items_in(child, child_module_id);
        }
        self.current_module = module_id;
    }

    fn collect_item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Struct(d) => self.collect_struct(d, &item.attrs),
            ItemKind::Enum(d) => self.collect_enum(d),
            ItemKind::Interface(d) => self.collect_interface(d),
            ItemKind::Fn(d) => self.collect_fn(d),
            ItemKind::System(d) => self.collect_system(d),
            ItemKind::ScheduleLabel(d) => {
                self.insert_def(DefKind::ScheduleLabel, &d.name, d.span);
            }
            ItemKind::SystemSet(d) => {
                self.insert_def(DefKind::SystemSet, &d.name, d.span);
            }
            ItemKind::Plugin(d) => {
                self.insert_def(DefKind::Plugin, &d.name, d.span);
            }
            ItemKind::App(d) => {
                self.insert_def(DefKind::App, &d.name, d.span);
            }
            ItemKind::Impl(_) | ItemKind::Use(_) | ItemKind::Mod(_) => {
                // No top-level def — impl methods are collected as part of
                // their target type, use/mod are resolved during traversal.
            }
        }
    }

    /// Determine the [`StructKind`] from a struct's attributes.
    ///
    /// - `#[component]` → `StructKind::Component`
    /// - `#[resource]` → `StructKind::Resource`
    /// - `#[message]` → `StructKind::Message`
    /// - No matching attribute → `StructKind::Value`
    fn struct_kind_from_attrs(attrs: &[bs_ast::item::Attr]) -> StructKind {
        for attr in attrs {
            match attr.name.as_str() {
                "component" => return StructKind::Component,
                "resource" => return StructKind::Resource,
                "message" => return StructKind::Message,
                _ => {}
            }
        }
        StructKind::Value
    }

    fn collect_struct(&mut self, d: &StructDecl, attrs: &[bs_ast::item::Attr]) {
        let kind = Self::struct_kind_from_attrs(attrs);
        self.insert_def(DefKind::Struct(kind), &d.name, d.span);
        // Synthesize constructor if tuple or unit form.
        match &d.body {
            StructBody::Tuple { .. } => {
                self.insert_ctor(CtorOf::Struct, CtorKind::Fn, &d.name, d.span, None);
            }
            StructBody::Unit => {
                self.insert_ctor(CtorOf::Struct, CtorKind::Const, &d.name, d.span, None);
            }
            StructBody::Named { .. } => {
                // Named-field structs have no value-namespace constructor.
            }
        }
        // Note: field type validation happens in resolve_item, not here,
        // because collect runs before all types are registered (forward
        // references). The resolve pass sees the complete DefMap.
    }

    fn collect_enum(&mut self, d: &EnumDecl) {
        let enum_id = self.insert_def(DefKind::Enum, &d.name, d.span);
        for (idx, variant) in d.variants.iter().enumerate() {
            self.collect_variant(enum_id, variant, idx as u32);
        }
    }

    fn collect_variant(&mut self, enum_id: DefId, variant: &EnumVariant, variant_idx: u32) {
        let variant_id = self.insert_def(
            DefKind::EnumVariant {
                enum_id,
                variant_idx,
            },
            &variant.name,
            variant.span,
        );
        // Synthesize constructor based on variant data shape.
        let ctor_kind = match &variant.data {
            Some(VariantData::Tuple(_)) => CtorKind::Fn,
            Some(VariantData::Named(_)) => CtorKind::Const, // Named-field variants use Foo { ... } syntax
            None => CtorKind::Const,                        // Unit variants
        };
        // For named-field variants, don't create a constructor — they use
        // struct-literal syntax. Only tuple/unit variants get ctors.
        match &variant.data {
            Some(VariantData::Named(_)) => {}
            _ => {
                self.insert_ctor(
                    CtorOf::Variant,
                    ctor_kind,
                    &variant.name,
                    variant.span,
                    Some(variant_id),
                );
            }
        }
    }

    fn collect_interface(&mut self, d: &InterfaceDecl) {
        self.insert_def(DefKind::Interface, &d.name, d.span);
    }

    fn collect_fn(&mut self, d: &FnDecl) {
        self.insert_def(DefKind::Fn, &d.name, d.span);
    }

    fn collect_system(&mut self, d: &SystemDecl) {
        self.insert_def(DefKind::System, &d.name, d.span);
    }

    /// Insert a def into the current module's namespace.
    fn insert_def(&mut self, kind: DefKind, name: &Ident, span: Span) -> DefId {
        let def = Def {
            id: DefId(u32::MAX), // Placeholder — set by DefMap::insert_in
            kind,
            name: name.name.clone(),
            span,
        };
        self.def_map.insert_in(def, self.current_module)
    }

    fn insert_ctor(
        &mut self,
        of: CtorOf,
        kind: CtorKind,
        name: &Ident,
        span: Span,
        variant_id: Option<DefId>,
    ) {
        let def = Def {
            id: DefId(u32::MAX),
            kind: DefKind::Ctor {
                of,
                kind,
                variant_id,
            },
            name: name.name.clone(),
            span,
        };
        self.def_map.insert_in(def, self.current_module);
    }

    // ===== Pass 2: Resolve =====

    /// Validate a [`TypeSpec`] — ensure all type names it references are
    /// resolvable in the current module's type namespace.
    ///
    /// This catches typos like `fn foo(p: NonExistentType)` at resolve time
    /// rather than waiting for type checking. It also validates generic
    /// arguments (e.g. `Vec[f32]` — both `Vec` and `f32` must exist).
    fn resolve_type_spec(&mut self, spec: &bs_ast::r#type::TypeSpec) {
        use bs_ast::r#type::{TypeBase, TypePrefix};

        // Modifiers (`?`, `&`, `&mut`, `~`) don't carry names — no validation.
        // Validate the base type.
        match &spec.base {
            TypeBase::Path { path, args } => {
                // Special case: `Self` is valid inside impl blocks.
                if path.segments.len() == 1 && path.segments[0].name == "Self" {
                    // Self is resolved by the type checker, not the resolver.
                    return;
                }
                // Type parameter reference — e.g. `S` in `impl[S] Vec[S]`.
                if path.segments.len() == 1 && self.type_params.contains(&path.segments[0].name) {
                    // Type params are valid type references; no def to resolve.
                    // Still validate generic args if any.
                    for arg in args {
                        self.resolve_type_spec(arg);
                    }
                    return;
                }
                // Resolve the path in the type namespace.
                if self
                    .def_map
                    .resolve_path_from(Namespace::Type, path, self.current_module)
                    .is_none()
                {
                    self.errors.push(
                        ResolveError::Unresolved {
                            name: path.render(),
                            span: path.span,
                        }
                        .at(path.span),
                    );
                }
                // Recursively validate generic type arguments.
                for arg in args {
                    self.resolve_type_spec(arg);
                }
            }
            TypeBase::Tuple { elems, .. } => {
                for elem in elems {
                    self.resolve_type_spec(elem);
                }
            }
            TypeBase::Array { elem, .. } => {
                self.resolve_type_spec(elem);
            }
            TypeBase::Unit(_) => {}
            TypeBase::Impl(inner, _) => {
                // `impl Iterator[i32]` — validate the inner type path
                // (must reference an interface) and its type args.
                if let TypeBase::Path { path, args } = inner.as_ref() {
                    if self
                        .def_map
                        .resolve_path_from(Namespace::Type, path, self.current_module)
                        .is_none()
                    {
                        self.errors.push(
                            ResolveError::Unresolved {
                                name: path.render(),
                                span: path.span,
                            }
                            .at(path.span),
                        );
                    }
                    for arg in args {
                        self.resolve_type_spec(arg);
                    }
                }
            }
        }

        // Validate that modifiers are well-formed — no validation needed,
        // all modifier combinations are syntactically valid.
        let _ = spec.modifiers.iter().map(|m| match m {
            TypePrefix::Option | TypePrefix::Ref | TypePrefix::RefMut | TypePrefix::Handle => {}
        });
    }

    fn resolve_module_items(&mut self, module: &Module) {
        let root = self.scopes.push_root();
        for item in &module.items {
            self.resolve_item(item, root);
        }
    }

    fn resolve_item(&mut self, item: &Item, scope: ScopeId) {
        match &item.kind {
            ItemKind::Fn(d) => self.resolve_fn(d, scope),
            ItemKind::System(d) => self.resolve_system(d, scope),
            ItemKind::Struct(d) => {
                // Push type params so `T` in `struct Foo[T] { value: T }` resolves.
                let saved = self.push_type_params(&d.type_params);
                // Validate field types (now that all defs are collected).
                match &d.body {
                    StructBody::Named { fields } => {
                        for field in fields {
                            self.resolve_type_spec(&field.ty);
                        }
                    }
                    StructBody::Tuple { fields } => {
                        for ty in fields {
                            self.resolve_type_spec(ty);
                        }
                    }
                    StructBody::Unit => {}
                }
                self.pop_type_params(saved);
            }
            ItemKind::Enum(d) => {
                let saved = self.push_type_params(&d.type_params);
                // Validate variant data types.
                for variant in &d.variants {
                    if let Some(data) = &variant.data {
                        match data {
                            VariantData::Tuple(tys) => {
                                for ty in tys {
                                    self.resolve_type_spec(ty);
                                }
                            }
                            VariantData::Named(fields) => {
                                for field in fields {
                                    self.resolve_type_spec(&field.ty);
                                }
                            }
                        }
                    }
                }
                self.pop_type_params(saved);
            }
            ItemKind::Impl(d) => self.resolve_impl(d, scope),
            ItemKind::Interface(d) => self.resolve_interface(d, scope),
            ItemKind::Use(d) => self.resolve_use(d, scope),
            ItemKind::Mod(_) => {}
            _ => {
                // Schedule/plugin/app items don't have types to validate.
            }
        }
    }

    /// Push the given type params onto the active list, returning the old list.
    /// Call [`pop_type_params`] to restore.
    fn push_type_params(&mut self, params: &[bs_ast::item::TypeParam]) -> Vec<String> {
        let saved = std::mem::take(&mut self.type_params);
        for tp in params {
            self.type_params.push(tp.name.name.clone());
        }
        saved
    }

    /// Restore the type param list to its previous state.
    fn pop_type_params(&mut self, saved: Vec<String>) {
        self.type_params = saved;
    }

    /// Resolve a `use` declaration.
    ///
    /// `use foo::bar;` — imports `bar` from module `foo` into the current
    /// module's namespace as an alias (re-export of the same DefId — no
    /// def duplication). `use foo::*;` imports all public names from `foo`.
    /// `use foo::{a, b};` imports each listed name.
    fn resolve_use(&mut self, d: &UseDecl, _scope: ScopeId) {
        use bs_ast::item::UseTree;
        // `pub use` re-exports (visible to downstream glob imports); a plain
        // `use` is a private import (resolvable locally, not re-exported).
        let public = d.visibility == bs_ast::ident::Visibility::Public;
        match &d.tree {
            UseTree::Path { path } => {
                self.import_path(path, path.segments.last(), public, d.span);
            }
            UseTree::Glob { path } => {
                // Resolve `path` — could be a module or an enum.
                if let Some(PathResolution::Resolved(target_def_id)) = self
                    .def_map
                    .resolve_path_from(Namespace::Type, path, self.current_module)
                {
                    let target_def = self.def_map.get(target_def_id);
                    match target_def.map(|d| &d.kind) {
                        Some(DefKind::Module { module_id }) => {
                            // Module glob: import all names from the module's
                            // namespace tables.
                            let child_module_id = *module_id;
                            let entries: Vec<(Namespace, String, DefId)> = self
                                .def_map
                                .module(child_module_id)
                                .iter()
                                .map(|(ns, name, id)| (ns, name.to_string(), id))
                                .collect();
                            for (ns, name, id) in entries {
                                self.insert_import(ns, name, id, public);
                            }
                        }
                        Some(DefKind::Enum) => {
                            // Enum glob: import all variants into both
                            // type and value namespaces.
                            // e.g. `use Option::*;` brings `Some` (ctor)
                            // and `None` (ctor) into value ns, and the
                            // variant defs into type ns.
                            let variants = self.def_map.enum_variants(target_def_id);
                            for (name, variant_id, ctor_id) in variants {
                                self.insert_import(
                                    Namespace::Type,
                                    name.clone(),
                                    variant_id,
                                    public,
                                );
                                if let Some(ctor) = ctor_id {
                                    self.insert_import(Namespace::Value, name, ctor, public);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            UseTree::Group { path, items } => {
                for item in items {
                    if let UseTree::Path { path: item_path } = item {
                        let full_segments: Vec<Ident> = path
                            .segments
                            .iter()
                            .chain(item_path.segments.iter())
                            .cloned()
                            .collect();
                        let full_path = Path {
                            segments: full_segments.clone(),
                            span: d.span,
                        };
                        self.import_path(&full_path, full_segments.last(), public, d.span);
                    }
                }
            }
        }
    }

    /// Insert an imported name into the current module — public (re-exportable)
    /// or private (resolvable locally, not re-exported).
    fn insert_import(&mut self, ns: Namespace, name: String, id: DefId, public: bool) {
        if public {
            self.def_map.insert_alias(self.current_module, ns, name, id);
        } else {
            self.def_map
                .insert_alias_private(self.current_module, ns, name, id);
        }
    }

    /// Import the last segment of `path` into the current module as aliases.
    ///
    /// Resolves `path` in both type and value namespaces, inserting an alias
    /// for each that resolves. A single `use combat::Health;` may import
    /// both the `Component` def (type ns) and the `Ctor` def (value ns) —
    /// both are needed so that `Health { ... }` (type) and `Health(1.0)`
    /// (value ctor) both work after the import.
    fn import_path(
        &mut self,
        path: &bs_ast::ident::Path,
        last_segment: Option<&bs_ast::ident::Ident>,
        public: bool,
        _span: Span,
    ) {
        let Some(seg) = last_segment else {
            return;
        };
        let name = seg.name.clone();
        let mut imported_any = false;
        for ns in [Namespace::Type, Namespace::Value] {
            if let Some(PathResolution::Resolved(def_id)) =
                self.def_map
                    .resolve_path_from(ns, path, self.current_module)
            {
                self.insert_import(ns, name.clone(), def_id, public);
                imported_any = true;
            }
        }
        if !imported_any {
            // Neither resolves — silently ignore. The def may be provided
            // by a host adapter at runtime (e.g. `use bevy::prelude::*;`).
        }
    }

    fn resolve_fn(&mut self, d: &FnDecl, parent: ScopeId) {
        // Push type params so `T` in `fn id[T](x: T) -> T` resolves.
        let saved = self.push_type_params(&d.type_params);
        // Validate parameter and return types.
        for param in &d.params {
            self.resolve_type_spec(&param.ty);
        }
        if let Some(ret) = &d.ret {
            self.resolve_type_spec(ret);
        }
        let scope = self.scopes.push(parent);
        for param in &d.params {
            self.define_local(scope, &param.name, false, param.span);
        }
        self.resolve_block(&d.body, scope);
        self.pop_type_params(saved);
    }

    fn resolve_system(&mut self, d: &SystemDecl, parent: ScopeId) {
        let scope = self.scopes.push(parent);
        // System parameters define bindings in the system body's scope.
        for param in &d.params {
            self.resolve_param_binding(scope, param);
        }
        self.resolve_block(&d.body, scope);
    }

    fn resolve_impl(&mut self, d: &ImplDecl, parent: ScopeId) {
        // Push the impl's type params into scope so that `S` in
        // `impl[S] Vec[S] { fn push(&mut self, value: S); }` resolves.
        let saved_params = self.push_type_params(&d.type_params);

        // Validate impl target — a TypeBase (path with optional type args).
        // For `impl Vec`, target is `Path { path: Vec, args: [] }`.
        // For `impl[S] Vec[S]`, target is `Path { path: Vec, args: [S] }`.
        use bs_ast::r#type::TypeBase;
        if let TypeBase::Path { path, args } = &d.target {
            // The path itself (e.g. `Vec`) must exist in the type namespace.
            if path.segments.len() == 1
                && !self.type_params.contains(&path.segments[0].name)
                && self
                    .def_map
                    .resolve_path_from(Namespace::Type, path, self.current_module)
                    .is_none()
            {
                self.errors.push(
                    ResolveError::Unresolved {
                        name: path.render(),
                        span: d.span,
                    }
                    .at(d.span),
                );
            }
            // Validate generic type args (e.g. `S` in `Vec[S]`).
            for arg in args {
                self.resolve_type_spec(arg);
            }
        }

        for method in &d.methods {
            // Validate parameter and return types.
            for param in &method.params {
                self.resolve_type_spec(&param.ty);
            }
            if let Some(ret) = &method.ret {
                self.resolve_type_spec(ret);
            }
            // Bodyless `#[intrinsic] fn foo();` has no body to resolve.
            let Some(body) = &method.body else {
                continue;
            };
            let scope = self.scopes.push(parent);
            if let Some(receiver) = method.receiver {
                self.define_local(
                    scope,
                    &Ident::new("self", method.span),
                    matches!(receiver, bs_ast::item::MethodReceiver::RefMut),
                    method.span,
                );
            }
            for param in &method.params {
                self.define_local(scope, &param.name, false, param.span);
            }
            self.resolve_block(body, scope);
        }

        // Restore the type param scope.
        self.pop_type_params(saved_params);
    }

    fn resolve_interface(&mut self, d: &InterfaceDecl, parent: ScopeId) {
        let saved = self.push_type_params(&d.type_params);
        for method in &d.methods {
            // Validate parameter and return types.
            for param in &method.params {
                self.resolve_type_spec(&param.ty);
            }
            if let Some(ret) = &method.ret {
                self.resolve_type_spec(ret);
            }
            if let Some(body) = &method.body {
                let scope = self.scopes.push(parent);
                if let Some(receiver) = method.receiver {
                    self.define_local(
                        scope,
                        &Ident::new("self", method.span),
                        matches!(receiver, bs_ast::item::MethodReceiver::RefMut),
                        method.span,
                    );
                }
                for param in &method.params {
                    self.define_local(scope, &param.name, false, param.span);
                }
                self.resolve_block(body, scope);
            }
        }
        self.pop_type_params(saved);
    }

    fn resolve_block(&mut self, block: &Block, parent: ScopeId) {
        let scope = self.scopes.push(parent);
        for stmt in &block.stmts {
            self.resolve_stmt(stmt, scope);
        }
        // Tail expression (if any) resolves in the same scope.
        if let Some(tail) = &block.tail {
            self.resolve_expr(tail, scope);
        }
    }

    fn resolve_stmt(&mut self, stmt: &Stmt, scope: ScopeId) {
        match &stmt.kind {
            StmtKind::Let { pattern, value, .. } => {
                self.resolve_expr(value, scope);
                self.resolve_pattern(pattern, scope, true);
            }
            StmtKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.resolve_expr(iterable, scope);
                let body_scope = self.scopes.push(scope);
                self.resolve_pattern(pattern, body_scope, true);
                self.resolve_block(body, body_scope);
            }
            StmtKind::While { cond, body } => {
                self.resolve_expr(cond, scope);
                self.resolve_block(body, scope);
            }
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.resolve_expr(e, scope);
                }
            }
            StmtKind::Expr(e) => self.resolve_expr(e, scope),
            StmtKind::Tail(e) => self.resolve_expr(e, scope),
            StmtKind::Break(expr) => {
                if let Some(e) = expr {
                    self.resolve_expr(e, scope);
                }
            }
            StmtKind::Continue => {}
        }
    }

    // ===== Expression resolution =====

    fn resolve_expr(&mut self, expr: &bs_ast::expr::Expr, scope: ScopeId) {
        use bs_ast::expr::Expr;
        match expr {
            Expr::PathCall(pc) => {
                // Resolve the path in the value namespace.
                self.resolve_value_path(&pc.path, scope);
                if let Some(args) = &pc.args {
                    for arg in args {
                        self.resolve_expr(arg, scope);
                    }
                }
            }
            Expr::StructLit(sl) => {
                // Struct literals resolve in the type namespace.
                self.resolve_type_path(&sl.path, scope);
                for field in &sl.fields {
                    self.resolve_expr(&field.value, scope);
                }
            }
            Expr::Literal(_) | Expr::Self_(_) => {}
            Expr::Paren(p) => match &**p {
                bs_ast::expr::ParenExpr::Unit(_) => {}
                bs_ast::expr::ParenExpr::Tuple { elems, .. } => {
                    for e in elems {
                        self.resolve_expr(e, scope);
                    }
                }
                bs_ast::expr::ParenExpr::Group { inner, .. } => self.resolve_expr(inner, scope),
            },
            Expr::CollectionLit(cl) => {
                for arg in &cl.args {
                    self.resolve_expr(arg, scope);
                }
            }
            Expr::Assign { target, value, .. } => {
                self.resolve_expr(target, scope);
                self.resolve_expr(value, scope);
            }
            Expr::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.resolve_expr(s, scope);
                }
                if let Some(e) = end {
                    self.resolve_expr(e, scope);
                }
            }
            Expr::Binary { left, right, .. } => {
                self.resolve_expr(left, scope);
                self.resolve_expr(right, scope);
            }
            Expr::Unary { operand, .. } => self.resolve_expr(operand, scope),
            Expr::Cast { operand, .. } => self.resolve_expr(operand, scope),
            Expr::Postfix { operand, ops, .. } => {
                self.resolve_expr(operand, scope);
                for op in ops {
                    match op {
                        bs_ast::expr::PostfixOp::Index(e) => self.resolve_expr(e, scope),
                        bs_ast::expr::PostfixOp::MethodCall { args, .. } => {
                            for arg in args {
                                self.resolve_expr(arg, scope);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Expr::If(if_expr) => {
                self.resolve_if_expr(if_expr, scope);
            }
            Expr::Match(match_expr) => {
                self.resolve_expr(&match_expr.scrutinee, scope);
                for arm in &match_expr.arms {
                    let arm_scope = self.scopes.push(scope);
                    self.resolve_pattern(&arm.pattern, arm_scope, true);
                    match &arm.body {
                        bs_ast::expr::MatchBody::Block(b) => self.resolve_block(b, arm_scope),
                        bs_ast::expr::MatchBody::Expr(e) => self.resolve_expr(e, arm_scope),
                    }
                }
            }
            Expr::Block(block) => {
                self.resolve_block(block, scope);
            }
            Expr::Loop(body) => {
                self.resolve_block(body, scope);
            }
        }
    }

    fn resolve_if_expr(&mut self, if_expr: &bs_ast::expr::IfExpr, scope: ScopeId) {
        use bs_ast::expr::IfCond;
        match &if_expr.cond {
            IfCond::Bool(e) => self.resolve_expr(e, scope),
            IfCond::Let { pattern, value } => {
                self.resolve_expr(value, scope);
                let let_scope = self.scopes.push(scope);
                self.resolve_pattern(pattern, let_scope, true);
                // The then-block resolves in a child of let_scope so it can
                // see the pattern bindings.
                self.resolve_block(&if_expr.then, let_scope);
                if let Some(else_branch) = &if_expr.else_ {
                    use bs_ast::expr::ElseBranch;
                    match &**else_branch {
                        ElseBranch::Block(b) => self.resolve_block(b, scope),
                        ElseBranch::If(inner) => self.resolve_if_expr(inner, scope),
                    }
                }
                return;
            }
        }
        self.resolve_block(&if_expr.then, scope);
        if let Some(else_branch) = &if_expr.else_ {
            use bs_ast::expr::ElseBranch;
            match &**else_branch {
                ElseBranch::Block(b) => self.resolve_block(b, scope),
                ElseBranch::If(inner) => self.resolve_if_expr(inner, scope),
            }
        }
    }

    // ===== Pattern resolution =====
    //
    // Pattern resolution is a single pass that both:
    // 1. Defines bindings (for `Path` patterns that don't resolve to a ctor)
    // 2. Resolves name references (constructor paths, struct type paths)
    //
    // For `Constructor { path, args }`: resolve `path` in value namespace,
    // then for each arg, recursively resolve_pattern (which will define
    // bindings for bare-path args).
    //
    // For `Path(path)`: try value namespace — if it's a ctor, record it; if
    // not found, define it as a binding.

    fn resolve_pattern(
        &mut self,
        pattern: &bs_ast::pattern::Pattern,
        scope: ScopeId,
        _define_bindings: bool,
    ) {
        use bs_ast::pattern::PatternBase;
        match &pattern.base {
            PatternBase::Wildcard(_) => {}
            PatternBase::Literal(_) => {}
            PatternBase::Tuple { elems, .. } => {
                for elem in elems {
                    self.resolve_pattern(elem, scope, true);
                }
            }
            PatternBase::Struct { path, fields, .. } => {
                self.resolve_type_path(path, scope);
                for field in fields {
                    if let Some(sub) = &field.sub {
                        self.resolve_pattern(sub, scope, true);
                    } else {
                        // Shorthand `x` → binding named `x`.
                        self.define_local(scope, &field.name, false, field.span);
                    }
                }
            }
            PatternBase::Constructor { path, args, .. } => {
                self.resolve_value_path(path, scope);
                for arg in args {
                    self.resolve_pattern(arg, scope, true);
                }
            }
            PatternBase::Path(path) => {
                self.resolve_bare_path_pattern(path, scope, pattern.mutable);
            }
        }
    }

    fn resolve_bare_path_pattern(&mut self, path: &Path, scope: ScopeId, mutable: bool) {
        // Multi-segment paths must resolve to a variant constructor.
        if path.segments.len() > 1 {
            self.resolve_value_path(path, scope);
            return;
        }
        let name = &path.segments[0].name;
        // Try value namespace first — is it a known constructor?
        if let Some(res) = self.lookup_value_name(name, scope)
            && let Resolution::Def(def_id) = res
            && let Some(def) = self.def_map.get(def_id)
            && let DefKind::Ctor { kind, .. } = def.kind
        {
            match kind {
                CtorKind::Const => {
                    self.record_resolution(path, res);
                    return;
                }
                CtorKind::Fn => {
                    self.errors.push(
                        ResolveError::TupleCtorInBarePattern {
                            name: name.clone(),
                            span: path.span,
                        }
                        .at(path.span),
                    );
                    return;
                }
            }
        }
        // Not a known constructor → define as a binding.
        self.define_local(scope, &path.segments[0], mutable, path.span);
    }

    // ===== Path resolution helpers =====

    fn resolve_value_path(&mut self, path: &Path, scope: ScopeId) {
        let span = path.span;
        if let Some(res) = self.lookup_value_path(path, scope) {
            self.record_resolution_at_span(span, res);
        } else if path.segments.len() > 1 {
            // Multi-segment path that doesn't resolve — likely a host
            // function (e.g. `log::debug`, `log::info`). Don't report an
            // error; just leave it unresolved. The VM will resolve it at
            // runtime via the host function registry.
        } else {
            self.errors.push(
                ResolveError::Unresolved {
                    name: path.render(),
                    span,
                }
                .at(span),
            );
        }
    }

    fn resolve_type_path(&mut self, path: &Path, _scope: ScopeId) {
        let span = path.span;
        if let Some(def_id) = self
            .def_map
            .resolve_path_from(Namespace::Type, path, self.current_module)
            .map(|r| match r {
                PathResolution::Resolved(id) => id,
            })
        {
            self.record_resolution_at_span(span, Resolution::Def(def_id));
        } else {
            self.errors.push(
                ResolveError::Unresolved {
                    name: path.render(),
                    span,
                }
                .at(span),
            );
        }
    }

    fn lookup_value_path(&self, path: &Path, scope: ScopeId) -> Option<Resolution> {
        // Single-segment: check local scope first, then walk up the module
        // hierarchy from current_module.
        if path.segments.len() == 1 {
            let name = &path.segments[0].name;
            if let Some(local) = self.scopes.lookup(scope, name) {
                return Some(Resolution::Local(local.id));
            }
            if let Some(def_id) =
                self.def_map
                    .lookup_in_with_parent_walk(Namespace::Value, name, self.current_module)
            {
                return Some(Resolution::Def(def_id));
            }
            return None;
        }
        // Multi-segment: try def_map path resolution from current module.
        self.def_map
            .resolve_path_from(Namespace::Value, path, self.current_module)
            .map(|r| match r {
                PathResolution::Resolved(id) => Resolution::Def(id),
            })
    }

    fn lookup_value_name(&self, name: &str, scope: ScopeId) -> Option<Resolution> {
        if let Some(local) = self.scopes.lookup(scope, name) {
            return Some(Resolution::Local(local.id));
        }
        self.def_map
            .lookup_in_with_parent_walk(Namespace::Value, name, self.current_module)
            .map(Resolution::Def)
    }

    // ===== Utilities =====

    fn define_local(&mut self, scope: ScopeId, name: &Ident, mutable: bool, span: Span) {
        let id = LocalId(self.next_local);
        self.next_local += 1;
        self.scopes.define(
            scope,
            name.name.clone(),
            Local {
                id,
                name: name.name.clone(),
                mutable,
                span,
            },
        );
    }

    fn record_resolution(&mut self, path: &Path, res: Resolution) {
        self.record_resolution_at_span(path.span, res);
    }

    fn record_resolution_at_span(&mut self, span: Span, res: Resolution) {
        self.resolutions.insert(span.start, res);
    }

    fn resolve_param_binding(&mut self, scope: ScopeId, param: &bs_ast::system::ParamDecl) {
        use bs_ast::system::ParamKind;
        match &param.kind {
            ParamKind::Query(q) => {
                self.define_local(scope, &q.name, false, q.span);
            }
            // All these variants have a `name: Ident` field — bind it.
            ParamKind::Resource { name, .. }
            | ParamKind::Writer { name, .. }
            | ParamKind::Reader { name, .. }
            | ParamKind::Local { name, .. }
            | ParamKind::NonSend { name, .. }
            | ParamKind::Generic { name, .. } => {
                self.define_local(scope, name, false, param.span);
            }
        }
    }
}
