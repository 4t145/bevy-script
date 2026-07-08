//! Whole-module compilation entry point.
//!
//! Turns BevyScript source into runnable artifacts: it walks a parsed module
//! tree, compiles every free function, impl method, and system into VM chunks
//! (wiring the `fn_table` / `import_table` so systems can call functions and
//! intrinsic methods), and resolves each `plugin { ... }` block into a
//! [`ScriptPlugin`] that can be added to a Bevy [`App`](bevy_app::App).
//!
//! Multi-file scripts work through [`compile_loaded`]: a
//! [`LoadedModule`](bs_resolve::LoadedModule) tree (built by
//! [`bs_resolve::load`] from `mod foo;` declarations) is resolved, checked, and
//! compiled as one unit. Every item is resolved in *its own* module scope, so a
//! `system` or `fn` in a sub-module is found by its name there rather than at
//! the root. [`compile_module`] is the single-file convenience wrapper.
//!
//! Interface/vtable dispatch inside systems, and systems calling free functions
//! (`Call(idx)`), are not yet wired here: a plugin's [`ScriptSystem`] ships only
//! its own chunk, so cross-chunk indices aren't valid at runtime yet. Plain
//! systems, intrinsic methods, and component/resource access all work.

use std::collections::HashMap;

use bs_ast::item::{Item, ItemKind};
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{
    DefId, DefKind, LoadedModule, ModuleId, Namespace, PathResolution, ResolvedModule, Resolver,
};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::Chunk;

use crate::plugin::{ScriptPlugin, SystemArtifact};

/// A compiled module tree: the resolved plugins plus the pieces the caller needs
/// to seed the World (entities/resources) against the same component ids.
pub struct CompiledModule {
    /// One resolved plugin per `plugin { ... }` block, in declaration order.
    pub plugins: Vec<ScriptPlugin>,
    /// The module's def map, so a host can resolve script type names to the
    /// `DefId`s the plugin registered (for spawning/seeding).
    pub def_map: bs_resolve::DefMap,
}

impl CompiledModule {
    /// Resolve a script type name to its `DefId`, for seeding the World against
    /// the same component ids the plugins registered. Accepts a `::`-separated
    /// module path (e.g. `"physics::Health"`) for types in sub-modules.
    pub fn type_def_id(&self, name: &str) -> Option<DefId> {
        let span = bs_ast::span::Span::zero();
        let segments = name
            .split("::")
            .map(|seg| bs_ast::ident::Ident::new(seg, span))
            .collect();
        let path = bs_ast::ident::Path { segments, span };
        self.def_map
            .resolve_path(Namespace::Type, &path)
            .map(|PathResolution::Resolved(id)| id)
    }
}

/// Compile a single-file BevyScript module into runnable [`ScriptPlugin`]s.
///
/// A convenience wrapper over [`compile_loaded`] for source with no
/// sub-modules; see it for the full pipeline.
///
/// # Errors
///
/// Returns `Err` with a human-readable message if parsing, name resolution,
/// type checking, or plugin resolution fails.
pub fn compile_module(src: &str) -> Result<CompiledModule, String> {
    let loaded = bs_resolve::load_from_source(src)?;
    compile_loaded(&loaded)
}

/// Compile a BevyScript file and all `mod foo;` sub-modules it declares,
/// resolving each sub-module file relative to the root file's directory.
///
/// This is the file-system entry point: `bs_resolve::load` walks the `mod`
/// declarations and reads each `foo.bs` from disk, then the whole tree is
/// resolved, checked, and compiled as one unit.
///
/// # Errors
///
/// Returns `Err` if a file can't be read or parsed, or compilation fails.
pub fn compile_path(root: &std::path::Path) -> Result<CompiledModule, String> {
    let loaded = bs_resolve::load(root)?;
    compile_loaded(&loaded)
}

/// Compile a whole BevyScript module tree (root plus `mod`-declared sub-modules)
/// into runnable [`ScriptPlugin`]s.
///
/// # Errors
///
/// Returns `Err` with a human-readable message if name resolution, type
/// checking, or plugin resolution fails.
pub fn compile_loaded(loaded: &LoadedModule) -> Result<CompiledModule, String> {
    let resolved =
        Resolver::resolve_loaded_with_std(loaded).map_err(|e| format!("resolve error: {e:?}"))?;
    let type_map = TypeChecker::check_loaded_with_std(loaded, &resolved)
        .map_err(|e| format!("type error: {e:?}"))?;

    // A flat, module-aware item list drives both the function table and the
    // system compilation, so their ordering (chunk indices) stays consistent.
    let items = flatten_with_modules(loaded, &resolved);

    let ctx = ModuleCompiler::new(&resolved, &type_map, &items);
    let artifacts = ctx.compile_systems();

    let intrinsics = crate::intrinsics::registry_with_host_intrinsics();
    let mut plugins = Vec::new();
    for scoped in &items {
        let ItemKind::Plugin(decl) = &scoped.item.kind else {
            continue;
        };
        let plugin = ScriptPlugin::resolve(
            decl,
            artifacts.clone(),
            type_map.clone(),
            resolved.def_map.clone(),
            intrinsics.clone(),
        )?;
        plugins.push(plugin);
    }

    let plugins = order_by_dependencies(plugins)?;

    Ok(CompiledModule {
        plugins,
        def_map: resolved.def_map,
    })
}

/// Order plugins so every `use plugin X;` dependency precedes the plugin that
/// uses it (topological sort), so a host adding them in order has each
/// dependency's registrations already in place.
///
/// # Errors
///
/// Returns `Err` on a dependency cycle, or a `use plugin X;` naming a plugin
/// not present in this module.
fn order_by_dependencies(plugins: Vec<ScriptPlugin>) -> Result<Vec<ScriptPlugin>, String> {
    let mut by_name: HashMap<String, ScriptPlugin> = plugins
        .into_iter()
        .map(|p| (p.plugin_name().to_string(), p))
        .collect();

    // Deterministic visit order: sort names so the output doesn't depend on
    // HashMap iteration order.
    let mut names: Vec<String> = by_name.keys().cloned().collect();
    names.sort();

    let mut ordered = Vec::with_capacity(by_name.len());
    let mut placed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut on_stack: std::collections::HashSet<String> = std::collections::HashSet::new();

    for name in &names {
        visit_plugin(name, &by_name, &mut placed, &mut on_stack, &mut ordered)?;
    }

    // Move the plugins out in the computed order.
    Ok(ordered
        .into_iter()
        .map(|name| by_name.remove(&name).expect("visited name exists"))
        .collect())
}

/// Depth-first post-order visit: place a plugin's dependencies before itself.
fn visit_plugin(
    name: &str,
    by_name: &HashMap<String, ScriptPlugin>,
    placed: &mut std::collections::HashSet<String>,
    on_stack: &mut std::collections::HashSet<String>,
    ordered: &mut Vec<String>,
) -> Result<(), String> {
    if placed.contains(name) {
        return Ok(());
    }
    if !on_stack.insert(name.to_string()) {
        return Err(format!("plugin dependency cycle involving `{name}`"));
    }
    let plugin = by_name
        .get(name)
        .ok_or_else(|| format!("`use plugin {name};` names an unknown plugin"))?;
    for dep in plugin.dependencies() {
        visit_plugin(dep, by_name, placed, on_stack, ordered)?;
    }
    on_stack.remove(name);
    placed.insert(name.to_string());
    ordered.push(name.to_string());
    Ok(())
}

/// An item paired with the `ModuleId` of the module it was declared in, so its
/// name resolves in the right scope.
struct ScopedItem<'a> {
    module: ModuleId,
    item: &'a Item,
}

/// Walk the module tree depth-first (root items first, then each child), pairing
/// every item with its declaring module's `ModuleId`.
fn flatten_with_modules<'a>(
    loaded: &'a LoadedModule,
    resolved: &ResolvedModule,
) -> Vec<ScopedItem<'a>> {
    let mut out = Vec::new();
    collect_scoped(
        loaded,
        bs_resolve::DefMap::root_module(),
        resolved,
        &mut out,
    );
    out
}

fn collect_scoped<'a>(
    loaded: &'a LoadedModule,
    module: ModuleId,
    resolved: &ResolvedModule,
    out: &mut Vec<ScopedItem<'a>>,
) {
    for item in &loaded.module.items {
        out.push(ScopedItem { module, item });
    }
    for (name, child) in &loaded.children {
        let child_module = child_module_id(resolved, module, name).unwrap_or(module);
        collect_scoped(child, child_module, resolved, out);
    }
}

/// The `ModuleId` of the sub-module named `name` inside `parent`.
fn child_module_id(resolved: &ResolvedModule, parent: ModuleId, name: &str) -> Option<ModuleId> {
    let id = resolved.def_map.lookup_in(Namespace::Type, name, parent)?;
    match resolved.def_map.get(id)?.kind {
        DefKind::Module { module_id } => Some(module_id),
        _ => None,
    }
}

/// Holds the module-wide compilation tables (function indices, vtables, intrinsic
/// imports) shared by every compiled body.
struct ModuleCompiler<'a> {
    resolved: &'a ResolvedModule,
    type_map: &'a TypeMap,
    items: &'a [ScopedItem<'a>],
    fn_table: HashMap<DefId, u32>,
    vtable_map: HashMap<(DefId, DefId), u16>,
    import_table: HashMap<(DefId, String), u16>,
    import_keys: Vec<(String, String)>,
}

impl<'a> ModuleCompiler<'a> {
    fn new(
        resolved: &'a ResolvedModule,
        type_map: &'a TypeMap,
        items: &'a [ScopedItem<'a>],
    ) -> Self {
        let fn_table = build_fn_table(items, resolved);
        let vtable_map = type_map
            .vtable_registry
            .keys()
            .enumerate()
            .map(|(i, key)| (*key, i as u16))
            .collect();
        let (import_table, import_keys) = build_import_table(resolved, type_map);
        Self {
            resolved,
            type_map,
            items,
            fn_table,
            vtable_map,
            import_table,
            import_keys,
        }
    }

    /// Compile a single system body (declared in `module`) into a chunk with
    /// the shared tables wired.
    fn compile_chunk(&self, decl: &bs_ast::system::SystemDecl, module: ModuleId) -> Chunk {
        let body = MirBuilder::build_system_in(decl, self.type_map, &self.resolved.def_map, module);
        compile_body(
            &body,
            &self.fn_table,
            Some(&self.resolved.def_map),
            Some(self.type_map),
            &self.vtable_map,
            &self.import_table,
        )
    }

    /// Compile every `system` across the module tree into a [`SystemArtifact`].
    fn compile_systems(&self) -> Vec<SystemArtifact> {
        let mut artifacts = Vec::new();
        for scoped in self.items {
            let ItemKind::System(decl) = &scoped.item.kind else {
                continue;
            };
            let Some(sys_id) = lookup_value(self.resolved, &decl.name.name, scoped.module) else {
                continue;
            };
            let Some(sig) = self.type_map.system_sigs.get(&sys_id) else {
                continue;
            };
            artifacts.push(SystemArtifact {
                name: decl.name.name.clone(),
                chunks: vec![self.compile_chunk(decl, scoped.module)],
                sig: sig.clone(),
                import_keys: self.import_keys.clone(),
            });
        }
        artifacts
    }
}

/// Assign each free function and impl method a chunk index (tree order), so
/// `compile_body` can lower direct calls to `Call(idx)`.
fn build_fn_table(items: &[ScopedItem], resolved: &ResolvedModule) -> HashMap<DefId, u32> {
    let mut fn_table = HashMap::new();
    let mut idx = 0u32;
    for scoped in items {
        match &scoped.item.kind {
            ItemKind::Fn(decl) => {
                if let Some(id) = lookup_value(resolved, &decl.name.name, scoped.module) {
                    fn_table.insert(id, idx);
                }
                idx += 1;
            }
            ItemKind::Impl(impl_decl) => {
                for m in &impl_decl.methods {
                    if let Some(id) = lookup_value(resolved, &m.name.name, scoped.module) {
                        fn_table.insert(id, idx);
                    }
                    idx += 1;
                }
            }
            _ => {}
        }
    }
    fn_table
}

/// The intrinsic import wiring: a `(type, method) → import index` map plus the
/// import keys in index order (the order the VM's import table expects).
type ImportTable = (HashMap<(DefId, String), u16>, Vec<(String, String)>);

/// Build the intrinsic import table: for each `(type, method)` the checker saw
/// that the intrinsic registry provides, assign an import index.
fn build_import_table(resolved: &ResolvedModule, type_map: &TypeMap) -> ImportTable {
    let registry = crate::intrinsics::registry_with_host_intrinsics();
    let mut import_table = HashMap::new();
    let mut import_keys = Vec::new();
    for (type_def_id, method_name) in type_map.method_sigs.keys() {
        let type_name = resolved
            .def_map
            .get(*type_def_id)
            .map(|d| d.name.to_string())
            .unwrap_or_default();
        if registry.lookup(&type_name, method_name).is_some() {
            let idx = import_keys.len() as u16;
            import_keys.push((type_name, method_name.clone()));
            import_table.insert((*type_def_id, method_name.clone()), idx);
        }
    }
    (import_table, import_keys)
}

/// Resolve a value-namespace name (function/system) to its `DefId`, within the
/// module it was declared in (no parent walk — a same-named item in a parent
/// module must not shadow the local one).
fn lookup_value(resolved: &ResolvedModule, name: &str, module: ModuleId) -> Option<DefId> {
    resolved.def_map.lookup_in(Namespace::Value, name, module)
}
