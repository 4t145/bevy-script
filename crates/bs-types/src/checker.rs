//! The type checker — walks the AST and assigns a [`Ty`] to every expression.
//!
//! ## Local scope
//!
//! Local variable types are tracked in a scope stack (similar to the
//! resolver). Each `let` binding adds a name→Ty mapping.
//!
//! ## Function signatures
//!
//! Function parameter types and return types are resolved from the AST's
//! `TypeSpec` annotations using [`typespec_to_ty`].
//!
//! ## Output
//!
//! The checker produces a [`TypeMap`] — a map from byte offset (span start)
//! to [`Ty`]. The compiler looks up types by span offset when generating
//! bytecode.

use std::collections::{HashMap, HashSet};

use bs_ast::expr::{BinaryOp, Expr, IfCond, UnaryOp};
use bs_ast::ident::Path;
use bs_ast::item::{FnDecl, ImplDecl, InterfaceDecl, Item, ItemKind, Module, StructBody};
use bs_ast::literal::{IntSuffix, Literal};

use bs_ast::span::Span;
use bs_ast::stmt::{Block, Stmt, StmtKind};

use bs_resolve::{DefId, DefMap, Namespace, ResolvedModule};

use crate::error::{TypeError, TypeResult};
use crate::ty::Ty;

/// Maps expression [`Span`] → [`Ty`]. The compiler uses this to look up
/// types during bytecode generation.
///
/// Keyed by the full `(start, end)` span, not just `start`, because nested
/// expressions can share the same start offset (e.g. `p` in `p.x` — both
/// the operand `p` and the full `p.x` expression start at the same byte).
#[derive(Debug, Default, Clone)]
pub struct TypeMap {
    pub types: HashMap<Span, Ty>,
    /// Function signatures: DefId → (param types, return type).
    pub fn_sigs: HashMap<DefId, FnSig>,
    /// Struct field types: DefId → Vec<(field_name, Ty)>.
    pub struct_fields: HashMap<DefId, Vec<(String, Ty)>>,
    /// Method signatures: (type_def_id, method_name) → MethodSig.
    pub method_sigs: HashMap<(DefId, String), MethodSig>,
    /// Interface method signatures: (interface_def_id, method_name) → MethodSig.
    /// Unlike `method_sigs`, these have `Ty::Param` placeholders for the
    /// interface's type parameters. When called via `impl Iterator[i32]`,
    /// the params are substituted with the concrete type args.
    pub interface_method_sigs: HashMap<(DefId, String), MethodSig>,
    /// Vtable registry: (interface_def_id, concrete_type_def_id) → method names.
    /// Method names are in interface declaration order.
    /// At MIR→VM time, each name resolves to a fn_idx via `method_sigs`.
    pub vtable_registry: HashMap<(DefId, DefId), Vec<String>>,
    /// Per-function variable types: fn_name → (var_name → Ty).
    /// 用于 MirBuilder 判定 Copy/Move。
    pub fn_var_types: HashMap<String, HashMap<String, Ty>>,
    /// Type DefIds declared `#[host]` — their data lives on the Rust side and
    /// is accessed via reflect, so field access compiles to host opcodes
    /// (`HostFieldIdx` / `HostReadLeaf`) rather than linear-memory loads.
    pub host_types: HashSet<DefId>,
    /// Enum variant layouts: enum DefId → variants in declaration order.
    /// Drives pattern-binding types and payload memory layout in codegen.
    pub enum_variants: HashMap<DefId, Vec<VariantInfo>>,
    /// System access signatures: system DefId → its parameter access list.
    /// Records what each system reads/writes (for scheduling) and which entry
    /// local slot each parameter binds to (for per-frame `SystemParam` filling).
    pub system_sigs: HashMap<DefId, SystemAccessSig>,
}

/// A system's access signature — the contract the host uses to fetch
/// `SystemParam`s and fill the system chunk's entry local slots before running
/// it each frame, and to detect scheduling conflicts.
#[derive(Debug, Clone, Default)]
pub struct SystemAccessSig {
    /// Parameters in declaration order. Each occupies one entry local slot.
    pub params: Vec<ParamAccess>,
}

/// One system parameter's access description + its entry local slot.
#[derive(Debug, Clone)]
pub struct ParamAccess {
    /// The entry local slot this parameter binds to (declaration order).
    pub slot: u16,
    /// The binding name used in the system body.
    pub binding: String,
    pub kind: ParamAccessKind,
}

/// What a system parameter accesses in the World.
#[derive(Debug, Clone)]
pub enum ParamAccessKind {
    /// `query name { fields } where filter` → `Query<D, F>`.
    Query(QueryAccess),
    /// `resource T` / `mut resource T` → `Res<T>` / `ResMut<T>`.
    Resource { ty: DefId, mutable: bool },
    /// `writer T` → `MessageWriter<T>`.
    Writer { ty: DefId },
    /// `reader T` → `MessageReader<T>`.
    Reader { ty: DefId },
    /// `local T` → `Local<T>`.
    Local { ty: DefId },
    /// `non_send T` / `mut non_send T` → `NonSend<T>` / `NonSendMut<T>`.
    NonSend { ty: DefId, mutable: bool },
    /// A `SystemParam` without a dedicated keyword — `Commands`,
    /// `RemovedComponents[T]`, etc. Resolved by type name at link time.
    Generic { ty: DefId },
}

/// One field of a query row, in declaration order.
///
/// The position of a `QueryFieldAccess` in [`QueryAccess::fields`] is the
/// field's **slot index** — the same index codegen emits as `QueryRowField { i }`
/// and the World driver must fill in the same order.
#[derive(Debug, Clone)]
pub struct QueryFieldAccess {
    /// Binding name used in the system body (`p.hp` → `hp`).
    pub binding: String,
    /// The component's type `DefId`. Meaningless when `is_entity` is true.
    pub component: DefId,
    /// `&mut T` (write) vs `&T` (read).
    pub mutable: bool,
    /// `?T` — `Option<&T>` / `Option<&mut T>`.
    pub optional: bool,
    /// `entity: Entity` — the entity id, not a component column.
    pub is_entity: bool,
}

/// A query's component access — the row fields (in declaration order, the
/// source of truth for slot indices) plus the filter component sets.
#[derive(Debug, Clone, Default)]
pub struct QueryAccess {
    /// Row fields in declaration order. Slot index = position here.
    pub fields: Vec<QueryFieldAccess>,
    /// `With<T>` filter components.
    pub with: Vec<DefId>,
    /// `Without<T>` filter components.
    pub without: Vec<DefId>,
    /// `Added<T>` filter components.
    pub added: Vec<DefId>,
    /// `Changed<T>` filter components.
    pub changed: Vec<DefId>,
}

impl QueryAccess {
    /// Component bindings read as `&T` (declaration order; excludes writes and
    /// the entity id). Convenience view for scheduling / diagnostics.
    pub fn reads(&self) -> impl Iterator<Item = (&str, DefId)> {
        self.fields
            .iter()
            .filter(|f| !f.is_entity && !f.mutable)
            .map(|f| (f.binding.as_str(), f.component))
    }

    /// Component bindings written as `&mut T` (declaration order).
    pub fn writes(&self) -> impl Iterator<Item = (&str, DefId)> {
        self.fields
            .iter()
            .filter(|f| !f.is_entity && f.mutable)
            .map(|f| (f.binding.as_str(), f.component))
    }

    /// The `entity: Entity` binding, if the query requests the entity id.
    pub fn entity_binding(&self) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.is_entity)
            .map(|f| f.binding.as_str())
    }
}

/// The payload shape of one enum variant.
#[derive(Debug, Clone)]
pub struct VariantInfo {
    pub name: String,
    /// Payload fields in declaration order. `field_name` is `None` for tuple
    /// variants (`Circle(f32)`) and `Some(name)` for named variants
    /// (`Line { x: f32 }`). Empty for unit variants.
    pub fields: Vec<VariantField>,
}

/// One field of an enum variant's payload.
#[derive(Debug, Clone)]
pub struct VariantField {
    pub field_name: Option<String>,
    pub ty: Ty,
}

/// A function signature.
#[derive(Debug, Clone)]
pub struct FnSig {
    pub params: Vec<Ty>,
    pub ret: Ty,
}

/// A method signature — associated with a type via `impl` block.
#[derive(Debug, Clone)]
pub struct MethodSig {
    pub name: String,
    pub has_receiver: bool,
    /// Whether the receiver is `&mut self` (true) or `&self`/`self` (false).
    pub receiver_mutable: bool,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub type_params: Vec<String>,
}

impl TypeMap {
    /// Get the type of an expression by its span.
    pub fn get(&self, span: Span) -> Option<&Ty> {
        self.types.get(&span)
    }

    /// Get a function's signature.
    pub fn fn_sig(&self, def_id: DefId) -> Option<&FnSig> {
        self.fn_sigs.get(&def_id)
    }

    /// Get a struct's fields.
    pub fn struct_fields(&self, def_id: DefId) -> Option<&[(String, Ty)]> {
        self.struct_fields.get(&def_id).map(|v| v.as_slice())
    }

    /// Whether a type DefId was declared `#[host]` (Rust-side, reflect-accessed).
    pub fn is_host_type(&self, def_id: DefId) -> bool {
        self.host_types.contains(&def_id)
    }

    /// Get a method's signature by (type_def_id, method_name).
    pub fn method_sig(&self, type_def_id: DefId, method_name: &str) -> Option<&MethodSig> {
        self.method_sigs
            .get(&(type_def_id, method_name.to_string()))
    }

    /// Get an interface method's signature by (interface_def_id, method_name).
    pub fn interface_method_sig(
        &self,
        interface_def_id: DefId,
        method_name: &str,
    ) -> Option<&MethodSig> {
        self.interface_method_sigs
            .get(&(interface_def_id, method_name.to_string()))
    }

    /// Get a function's variable types — (var_name → Ty) mapping.
    /// Used by MirBuilder to determine Copy/Move for each variable.
    pub fn fn_var_types(&self, fn_name: &str) -> Option<&HashMap<String, Ty>> {
        self.fn_var_types.get(fn_name)
    }
}

/// A local variable binding (name → type).
#[derive(Debug, Clone)]
struct LocalTy {
    name: String,
    ty: Ty,
}

/// A scope frame.
#[derive(Debug, Default)]
struct Scope {
    locals: Vec<LocalTy>,
}

impl Scope {
    fn resolve(&self, name: &str) -> Option<&Ty> {
        self.locals
            .iter()
            .rev()
            .find(|l| l.name == name)
            .map(|l| &l.ty)
    }
}

/// The type checker.
pub struct TypeChecker {
    def_map: DefMap,
    type_map: TypeMap,
    scopes: Vec<Scope>,
    errors: Vec<TypeError>,
    /// 当前正在检查的函数名 — 用于收集 var_types。
    current_fn: Option<String>,
    /// 收集当前 loop 体内的 `break expr` 值类型。
    /// 进入 loop 时压栈空 Vec，退出时弹栈并 join 所有类型。
    break_types: Vec<Vec<Ty>>,
    /// The target type DefId of the `impl` block currently being checked,
    /// if any. Used to resolve `Self` in method return types, param types,
    /// and field types.
    current_impl_target: Option<DefId>,
    /// Generic type parameter names active in the current context (e.g.
    /// `["S"]` while checking `impl[S] Vec[S]`).
    current_type_params: Vec<String>,
    /// Return type of the function currently being checked — the expected type
    /// for `return expr` and the function body's tail expression.
    current_ret_ty: Option<Ty>,
    /// The module whose scope names currently resolve against. Root for a
    /// single-file module; switched while walking a loaded sub-module tree so
    /// that a sub-module's own types/systems resolve by their local names.
    current_module: bs_resolve::ModuleId,
}

impl TypeChecker {
    /// Run type checking on a module.
    ///
    /// Takes the resolver's output ([`ResolvedModule`]) for name→DefId
    /// mappings. Returns a [`TypeMap`] with types for every expression.
    pub fn check(module: &Module, resolved: &ResolvedModule) -> TypeResult<TypeMap> {
        let mut checker = TypeChecker {
            def_map: resolved.def_map.clone(),
            type_map: TypeMap::default(),
            scopes: vec![Scope::default()],
            errors: Vec::new(),
            current_fn: None,
            break_types: Vec::new(),
            current_impl_target: None,
            current_type_params: Vec::new(),
            current_ret_ty: None,
            current_module: bs_resolve::DefMap::root_module(),
        };

        // First pass: collect function signatures and struct fields.
        checker.collect_signatures(module);

        // Second pass: check function bodies.
        checker.check_module(module);

        if checker.errors.is_empty() {
            Ok(checker.type_map)
        } else {
            Err(checker.errors)
        }
    }

    /// Run type checking on a module, with the standard library's
    /// signatures pre-collected.
    ///
    /// This loads the std lib's `impl` blocks (e.g. `impl f32 { #[intrinsic]
    /// fn sqrt(&self) -> f32; }`) into `method_sigs` before checking user
    /// code, so that `x.sqrt()` resolves to the correct return type.
    ///
    /// The `resolved` must have been produced by [`Resolver::resolve_with_std`]
    /// (or `resolve_loaded_with_std`) so that the std types are in the
    /// `DefMap`.
    pub fn check_with_std(module: &Module, resolved: &ResolvedModule) -> TypeResult<TypeMap> {
        let std_loaded = bs_resolve::load_std();
        let mut checker = TypeChecker {
            def_map: resolved.def_map.clone(),
            type_map: TypeMap::default(),
            scopes: vec![Scope::default()],
            errors: Vec::new(),
            current_fn: None,
            break_types: Vec::new(),
            current_impl_target: None,
            current_type_params: Vec::new(),
            current_ret_ty: None,
            current_module: bs_resolve::DefMap::root_module(),
        };

        // Collect signatures from std lib first (all modules in the tree).
        checker.collect_loaded_signatures(&std_loaded);
        // Then collect user module signatures.
        checker.collect_signatures(module);

        // Check user module bodies only (std lib has bodyless intrinsics).
        checker.check_module(module);

        if checker.errors.is_empty() {
            Ok(checker.type_map)
        } else {
            Err(checker.errors)
        }
    }

    /// Run type checking on a loaded module tree, with std lib preloaded.
    ///
    /// This is the full-featured entry point for multi-module type checking.
    /// The `resolved` must have been produced by
    /// [`Resolver::resolve_loaded_with_std`].
    pub fn check_loaded_with_std(
        loaded: &bs_resolve::LoadedModule,
        resolved: &ResolvedModule,
    ) -> TypeResult<TypeMap> {
        let std_loaded = bs_resolve::load_std();
        let mut checker = TypeChecker {
            def_map: resolved.def_map.clone(),
            type_map: TypeMap::default(),
            scopes: vec![Scope::default()],
            errors: Vec::new(),
            current_fn: None,
            break_types: Vec::new(),
            current_impl_target: None,
            current_type_params: Vec::new(),
            current_ret_ty: None,
            current_module: bs_resolve::DefMap::root_module(),
        };

        // Collect signatures from std lib first.
        checker.collect_loaded_signatures(&std_loaded);
        // Then collect user module tree signatures.
        checker.collect_loaded_signatures(loaded);

        // Check user module bodies (std is bodyless).
        checker.check_loaded(loaded);

        if checker.errors.is_empty() {
            Ok(checker.type_map)
        } else {
            Err(checker.errors)
        }
    }

    /// Record a type error and return `Ty::Error` as a placeholder.
    ///
    /// This allows type checking to continue after an error (to collect
    /// as many errors as possible in a single pass) while still
    /// propagating the error downstream.
    fn err(&mut self, error: TypeError) -> Ty {
        self.errors.push(error);
        Ty::Error
    }

    /// Join two branch types, reporting a mismatch error if they differ.
    ///
    /// `Never` coerces to any type; `Error` propagates silently (already
    /// reported). Identical types join cleanly. Mismatched types produce
    /// a `BranchTypeMismatch` error and return `Ty::Error`.
    fn join_types(&mut self, a: Ty, b: Ty, span: Span) -> Ty {
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) => Ty::Error,
            (Ty::Never, _) | (_, Ty::Never) => {
                if a.is_never() {
                    b
                } else {
                    a
                }
            }
            _ if a == b => a,
            _ => {
                let left = a.display(&self.def_map);
                let right = b.display(&self.def_map);
                self.err(TypeError::BranchTypeMismatch { left, right, span })
            }
        }
    }

    // ===== Pass 1: Collect signatures =====

    fn collect_signatures(&mut self, module: &Module) {
        for item in &module.items {
            self.collect_item(item);
        }
    }

    /// Collect signatures from all modules in a loaded module tree.
    ///
    /// This recursively walks the std lib (or a user multi-module tree)
    /// and collects `fn` signatures, struct fields, and `impl` method
    /// signatures into `type_map`.
    fn collect_loaded_signatures(&mut self, loaded: &bs_resolve::LoadedModule) {
        for item in &loaded.module.items {
            self.collect_item(item);
        }
        for (name, child) in &loaded.children {
            self.in_child_module(name, |c| c.collect_loaded_signatures(child));
        }
    }

    /// Check function bodies in all modules of a loaded tree.
    fn check_loaded(&mut self, loaded: &bs_resolve::LoadedModule) {
        self.check_module(&loaded.module);
        for (name, child) in &loaded.children {
            self.in_child_module(name, |c| c.check_loaded(child));
        }
    }

    /// Run `f` with `current_module` switched to the sub-module named `name`
    /// (looked up in the current module), restoring it afterward. If the child
    /// module can't be resolved, `f` runs in the current module unchanged.
    fn in_child_module(&mut self, name: &str, f: impl FnOnce(&mut Self)) {
        let child = match self
            .def_map
            .lookup_in(Namespace::Type, name, self.current_module)
            .and_then(|id| self.def_map.get(id))
            .map(|d| &d.kind)
        {
            Some(bs_resolve::DefKind::Module { module_id }) => Some(*module_id),
            _ => None,
        };
        let Some(child) = child else {
            f(self);
            return;
        };
        let prev = std::mem::replace(&mut self.current_module, child);
        f(self);
        self.current_module = prev;
    }

    /// Look up a single name in the current module, walking up to parents (so a
    /// sub-module still sees root-level types like `Option`). Equivalent to the
    /// old root-only `lookup` when checking a single-file module.
    fn lookup_name(&self, ns: Namespace, name: &str) -> Option<DefId> {
        self.def_map
            .lookup_in_with_parent_walk(ns, name, self.current_module)
    }

    /// Resolve a path starting from the current module (module-aware, with
    /// parent-walk on the first segment).
    fn resolve_path_here(&self, ns: Namespace, path: &Path) -> Option<bs_resolve::PathResolution> {
        self.def_map
            .resolve_path_from(ns, path, self.current_module)
    }

    /// Convert a `TypeSpec` to a [`Ty`], resolving names from the current module.
    fn typespec_here(&self, spec: &bs_ast::r#type::TypeSpec) -> Ty {
        crate::ty::typespec_to_ty_in(spec, &self.def_map, self.current_module, None, &[])
    }

    /// Like [`Self::typespec_here`] but with a `Self` type and generic params in
    /// scope (for `impl` blocks).
    fn typespec_here_with(
        &self,
        spec: &bs_ast::r#type::TypeSpec,
        self_def_id: Option<DefId>,
        type_params: &[String],
    ) -> Ty {
        crate::ty::typespec_to_ty_in(
            spec,
            &self.def_map,
            self.current_module,
            self_def_id,
            type_params,
        )
    }

    fn collect_item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Fn(d) => self.collect_fn(d),
            ItemKind::Struct(d) => {
                self.collect_struct_fields(&d.name.name, &d.body, &d.type_params, item.span);
                self.record_host_type(&d.name.name, &item.attrs);
            }
            ItemKind::Enum(d) => {
                self.collect_enum_variants(d);
                self.record_host_type(&d.name.name, &item.attrs);
            }
            ItemKind::Impl(d) => self.collect_impl(d),
            ItemKind::Interface(d) => self.collect_interface(d),
            ItemKind::System(d) => self.collect_system_sig(d),
            _ => {}
        }
    }

    /// Build a system's [`SystemAccessSig`] from its parameter list and record
    /// it in `type_map.system_sigs`.
    fn collect_system_sig(&mut self, d: &bs_ast::system::SystemDecl) {
        let Some(sys_id) = self.lookup_name(Namespace::Value, &d.name.name) else {
            return;
        };
        let mut params = Vec::with_capacity(d.params.len());
        for (slot, param) in d.params.iter().enumerate() {
            let (binding, kind) = self.param_access(&param.kind);
            params.push(ParamAccess {
                slot: slot as u16,
                binding,
                kind,
            });
        }
        self.type_map
            .system_sigs
            .insert(sys_id, SystemAccessSig { params });
    }

    /// Resolve one system parameter into its binding name + access kind.
    fn param_access(&self, kind: &bs_ast::system::ParamKind) -> (String, ParamAccessKind) {
        use bs_ast::system::ParamKind;
        match kind {
            ParamKind::Query(q) => (
                q.name.name.clone(),
                ParamAccessKind::Query(self.query_access(q)),
            ),
            ParamKind::Resource { name, ty, mutable } => (
                name.name.clone(),
                ParamAccessKind::Resource {
                    ty: self.type_def_id(ty),
                    mutable: *mutable,
                },
            ),
            ParamKind::Writer { name, ty } => (
                name.name.clone(),
                ParamAccessKind::Writer {
                    ty: self.type_def_id(ty),
                },
            ),
            ParamKind::Reader { name, ty } => (
                name.name.clone(),
                ParamAccessKind::Reader {
                    ty: self.type_def_id(ty),
                },
            ),
            ParamKind::Local { name, ty } => (
                name.name.clone(),
                ParamAccessKind::Local {
                    ty: self.type_def_id(ty),
                },
            ),
            ParamKind::NonSend { name, ty, mutable } => (
                name.name.clone(),
                ParamAccessKind::NonSend {
                    ty: self.type_def_id(ty),
                    mutable: *mutable,
                },
            ),
            ParamKind::Generic { name, ty } => (
                name.name.clone(),
                ParamAccessKind::Generic {
                    ty: self.type_def_id(ty),
                },
            ),
        }
    }

    /// Build a [`QueryAccess`] from a query parameter: classify each field as
    /// read/write/optional/entity, and lower the filter into with/without/
    /// added/changed component sets.
    fn query_access(&self, q: &bs_ast::system::QueryParam) -> QueryAccess {
        use bs_ast::r#type::TypePrefix;

        let mut access = QueryAccess::default();
        for field in &q.fields {
            let binding = field.name.name.clone();
            // `entity: Entity` requests the entity id, not a component column.
            if self.type_base_name(&field.ty) == Some("Entity") {
                access.fields.push(QueryFieldAccess {
                    binding,
                    component: DefId(0),
                    mutable: false,
                    optional: false,
                    is_entity: true,
                });
                continue;
            }
            access.fields.push(QueryFieldAccess {
                binding,
                component: self.type_def_id(&field.ty),
                mutable: field.ty.modifiers.contains(&TypePrefix::RefMut),
                optional: field.ty.modifiers.contains(&TypePrefix::Option),
                is_entity: false,
            });
        }
        if let Some(filter) = &q.filter {
            self.lower_filter(&filter.root, false, &mut access);
        }
        access
    }

    /// Lower a filter node into the query's with/without/added/changed sets.
    /// `negated` tracks whether we're under an odd number of `!`.
    fn lower_filter(
        &self,
        node: &bs_ast::system::FilterNode,
        negated: bool,
        access: &mut QueryAccess,
    ) {
        use bs_ast::system::FilterNode;
        match node {
            FilterNode::Or(a, b) | FilterNode::And(a, b) => {
                self.lower_filter(a, negated, access);
                self.lower_filter(b, negated, access);
            }
            FilterNode::Not(inner) => self.lower_filter(inner, !negated, access),
            FilterNode::Added(inner) => {
                if let Some(id) = self.path_def_id(inner) {
                    access.added.push(id);
                }
            }
            FilterNode::Changed(inner) => {
                if let Some(id) = self.path_def_id(inner) {
                    access.changed.push(id);
                }
            }
            FilterNode::Path(path) => {
                if let Some(bs_resolve::PathResolution::Resolved(id)) =
                    self.resolve_path_here(Namespace::Type, path)
                {
                    if negated {
                        access.without.push(id);
                    } else {
                        access.with.push(id);
                    }
                }
            }
        }
    }

    /// Resolve the DefId of a filter node that wraps a single path.
    fn path_def_id(&self, node: &bs_ast::system::FilterNode) -> Option<DefId> {
        use bs_ast::system::FilterNode;
        let FilterNode::Path(path) = node else {
            return None;
        };
        match self.resolve_path_here(Namespace::Type, path)? {
            bs_resolve::PathResolution::Resolved(id) => Some(id),
        }
    }

    /// The base type name of a `TypeSpec`, if it is a simple path.
    fn type_base_name<'t>(&self, ty: &'t bs_ast::r#type::TypeSpec) -> Option<&'t str> {
        match &ty.base {
            bs_ast::r#type::TypeBase::Path { path, .. } => {
                Some(path.segments.last()?.name.as_str())
            }
            _ => None,
        }
    }

    /// Resolve a `TypeSpec`'s base path to a type DefId (0 if unresolved).
    fn type_def_id(&self, ty: &bs_ast::r#type::TypeSpec) -> DefId {
        match &ty.base {
            bs_ast::r#type::TypeBase::Path { path, .. } => self
                .resolve_path_here(Namespace::Type, path)
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => id,
                })
                .unwrap_or(DefId(0)),
            _ => DefId(0),
        }
    }

    /// Record a type's DefId in `host_types` if it carries `#[host]`.
    fn record_host_type(&mut self, name: &str, attrs: &[bs_ast::item::Attr]) {
        let is_host = attrs.iter().any(|a| a.name == "host");
        if is_host && let Some(def_id) = self.lookup_name(Namespace::Type, name) {
            self.type_map.host_types.insert(def_id);
        }
    }

    fn collect_fn(&mut self, d: &FnDecl) {
        let def_id = self
            .def_map
            .lookup(Namespace::Value, &d.name.name)
            .unwrap_or(DefId(0));
        let params: Vec<Ty> = d.params.iter().map(|p| self.typespec_here(&p.ty)).collect();
        let ret = d
            .ret
            .as_ref()
            .map(|t| self.typespec_here(t))
            .unwrap_or(Ty::Unit);
        self.type_map.fn_sigs.insert(def_id, FnSig { params, ret });
    }

    fn collect_struct_fields(
        &mut self,
        name: &str,
        body: &StructBody,
        type_params: &[bs_ast::item::TypeParam],
        _span: Span,
    ) {
        let def_id = match self.lookup_name(Namespace::Type, name) {
            Some(id) => id,
            None => return,
        };
        let param_names: Vec<String> = type_params.iter().map(|tp| tp.name.name.clone()).collect();
        let field_tys: Vec<(String, Ty)> = match body {
            StructBody::Named { fields } => fields
                .iter()
                .map(|f| {
                    (
                        f.name.name.clone(),
                        self.typespec_here_with(&f.ty, None, &param_names),
                    )
                })
                .collect(),
            // Tuple struct (`ClearColor(Color)`): index fields by position name
            // "0", "1", … — matching how tuple-index projections resolve them.
            StructBody::Tuple { fields } => fields
                .iter()
                .enumerate()
                .map(|(i, ty)| {
                    (
                        i.to_string(),
                        self.typespec_here_with(ty, None, &param_names),
                    )
                })
                .collect(),
            StructBody::Unit => return,
        };
        self.type_map.struct_fields.insert(def_id, field_tys);
    }

    /// Collect an enum's variant layouts into `type_map.enum_variants`.
    fn collect_enum_variants(&mut self, d: &bs_ast::item::EnumDecl) {
        use bs_ast::item::VariantData;

        let Some(enum_id) = self.lookup_name(Namespace::Type, &d.name.name) else {
            return;
        };
        let param_names: Vec<String> = d
            .type_params
            .iter()
            .map(|tp| tp.name.name.clone())
            .collect();

        let variants = d
            .variants
            .iter()
            .map(|v| {
                let fields = match &v.data {
                    None => Vec::new(),
                    Some(VariantData::Tuple(tys)) => tys
                        .iter()
                        .map(|t| VariantField {
                            field_name: None,
                            ty: self.typespec_here_with(t, None, &param_names),
                        })
                        .collect(),
                    Some(VariantData::Named(field_decls)) => field_decls
                        .iter()
                        .map(|f| VariantField {
                            field_name: Some(f.name.name.clone()),
                            ty: self.typespec_here_with(&f.ty, None, &param_names),
                        })
                        .collect(),
                };
                VariantInfo {
                    name: v.name.name.clone(),
                    fields,
                }
            })
            .collect();
        self.type_map.enum_variants.insert(enum_id, variants);
    }

    fn collect_interface(&mut self, d: &InterfaceDecl) {
        let Some(def_id) = self.lookup_name(Namespace::Type, &d.name.name) else {
            return;
        };

        // Interface type params become Ty::Param placeholders in method sigs.
        let type_params: Vec<String> = d
            .type_params
            .iter()
            .map(|tp| tp.name.name.clone())
            .collect();

        // Set current_impl_target so `Self` in method signatures resolves
        // to this interface's DefId — same as impl blocks.
        self.current_impl_target = Some(def_id);

        for method in &d.methods {
            let self_id = self.current_impl_target;
            let params: Vec<Ty> = method
                .params
                .iter()
                .map(|p| self.typespec_here_with(&p.ty, self_id, &type_params))
                .collect();
            let ret = method
                .ret
                .as_ref()
                .map(|t| self.typespec_here_with(t, self_id, &type_params))
                .unwrap_or(Ty::Unit);
            let sig = MethodSig {
                name: method.name.name.clone(),
                has_receiver: method.receiver.is_some(),
                receiver_mutable: matches!(
                    method.receiver,
                    Some(bs_ast::item::MethodReceiver::RefMut)
                ),
                params,
                ret,
                type_params: type_params.clone(),
            };
            self.type_map
                .interface_method_sigs
                .insert((def_id, method.name.name.clone()), sig);
        }

        self.current_impl_target = None;
    }
    fn collect_impl(&mut self, d: &ImplDecl) {
        // Resolve the target type's DefId from the TypeBase.
        // For `impl Vec`, target is `Path { path: Vec, args: [] }`.
        // For `impl[S] Vec[S]`, target is `Path { path: Vec, args: [S] }`.
        let target_def_id = d.target.path().and_then(|path| {
            self.def_map
                .resolve_path(Namespace::Type, path)
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => id,
                })
        });

        let Some(target_def_id) = target_def_id else {
            return;
        };

        // Set current_impl_target so `Self` in method signatures resolves.
        self.current_impl_target = Some(target_def_id);

        // Push type params so `S` in method signatures resolves to Ty::Param.
        let saved_params = self.current_type_params.clone();
        for tp in &d.type_params {
            self.current_type_params.push(tp.name.name.clone());
        }
        let type_params = self.current_type_params.clone();

        for method in &d.methods {
            let self_id = self.current_impl_target;
            let params: Vec<Ty> = method
                .params
                .iter()
                .map(|p| self.typespec_here_with(&p.ty, self_id, &type_params))
                .collect();
            let ret = method
                .ret
                .as_ref()
                .map(|t| self.typespec_here_with(t, self_id, &type_params))
                .unwrap_or(Ty::Unit);
            let sig = MethodSig {
                name: method.name.name.clone(),
                has_receiver: method.receiver.is_some(),
                receiver_mutable: matches!(
                    method.receiver,
                    Some(bs_ast::item::MethodReceiver::RefMut)
                ),
                params,
                ret,
                type_params: type_params.clone(),
            };
            self.type_map
                .method_sigs
                .insert((target_def_id, method.name.name.clone()), sig);
        }

        // Register vtables: for each interface whose methods are a subset
        // of this impl's methods, create a vtable entry.
        // An interface matches if all its method names exist in this impl.
        let impl_method_names: Vec<String> =
            d.methods.iter().map(|m| m.name.name.clone()).collect();
        // Collect all unique interface DefIds.
        let iface_ids: Vec<DefId> = self
            .type_map
            .interface_method_sigs
            .keys()
            .map(|(id, _)| *id)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for iface_def_id in iface_ids {
            // Collect all method names for this interface.
            let iface_methods: Vec<String> = self
                .type_map
                .interface_method_sigs
                .keys()
                .filter(|(id, _)| *id == iface_def_id)
                .map(|(_, name)| name.clone())
                .collect();

            // Check if all interface methods are implemented by this impl.
            if iface_methods
                .iter()
                .all(|name| impl_method_names.contains(name))
            {
                // Register vtable.
                self.type_map
                    .vtable_registry
                    .entry((iface_def_id, target_def_id))
                    .or_insert_with(|| iface_methods.clone());
            }
        }

        self.current_impl_target = None;
        self.current_type_params = saved_params;
    }

    // ===== Pass 2: Check bodies =====

    fn check_module(&mut self, module: &Module) {
        for item in &module.items {
            match &item.kind {
                ItemKind::Fn(d) => self.check_fn(d),
                ItemKind::Impl(d) => self.check_impl(d),
                ItemKind::System(d) => self.check_system(d),
                _ => {}
            }
        }
    }

    /// Type-check a system: bind each parameter into the body scope with its
    /// resolved type, then check the body.
    ///
    /// Resource/local/non-send bind to `&T` / `&mut T` / `T`; writer/reader and
    /// generic params bind to their declared type. Query bindings bind to the
    /// query parameter type itself (structured per-row field typing during
    /// iteration is a follow-up).
    fn check_system(&mut self, d: &bs_ast::system::SystemDecl) {
        use bs_ast::system::ParamKind;

        self.push_scope();
        self.current_fn = Some(d.name.name.clone());
        for param in &d.params {
            match &param.kind {
                ParamKind::Query(q) => {
                    // The binding is iterated (`for p in q`); bind it to the
                    // component type of its first non-entity field as a
                    // best-effort placeholder until structured row types exist.
                    let ty = self.query_binding_ty(q);
                    self.define_local(&q.name.name, ty);
                }
                ParamKind::Resource { name, ty, mutable } => {
                    let inner = self.typespec_here(ty);
                    self.define_local(&name.name, ref_ty(inner, *mutable));
                }
                ParamKind::NonSend { name, ty, mutable } => {
                    let inner = self.typespec_here(ty);
                    self.define_local(&name.name, ref_ty(inner, *mutable));
                }
                // A `reader T` binding is iterated (`for m in reader`), yielding
                // message rows — model it as a `QueryRow` of the message's fields
                // (each read-only) so iteration and `m.field` reuse the query-row
                // machinery.
                ParamKind::Reader { name, ty } => {
                    let row = self.message_row_ty(ty);
                    self.define_local(&name.name, row);
                }
                ParamKind::Writer { name, ty }
                | ParamKind::Local { name, ty }
                | ParamKind::Generic { name, ty } => {
                    let inner = self.typespec_here(ty);
                    self.define_local(&name.name, inner);
                }
            }
        }
        self.check_block(&d.body);
        self.current_fn = None;
        self.pop_scope();
    }

    /// The row type for a `reader T` binding: a `QueryRow` of the message
    /// struct's fields, each by value (messages are read as owned values).
    /// `for m in reader` yields this; `m.field` resolves against it.
    fn message_row_ty(&self, ty: &bs_ast::r#type::TypeSpec) -> Ty {
        let msg_def = self.type_def_id(ty);
        let fields = self
            .type_map
            .struct_fields
            .get(&msg_def)
            .cloned()
            .unwrap_or_default();
        Ty::QueryRow(fields)
    }

    /// A `Named` type for a builtin by name (e.g. `EntityCommands`). Falls back
    /// to `Ty::Error` if the builtin isn't registered (shouldn't happen).
    fn named_builtin(&self, name: &str) -> Ty {
        match self.lookup_name(Namespace::Type, name) {
            Some(def_id) => Ty::named(def_id),
            None => Ty::Error,
        }
    }

    /// The structured-row type for a query binding: each declared field mapped
    /// to its access type — `&T` / `&mut T` for components, `Option<&T>` for
    /// `?T`, and `Entity` for the entity id (see spec §3.3).
    ///
    /// `for p in query` yields a value of this type; `p.field` resolves against
    /// it. The binding is bound to the row type, and iterating it yields the
    /// same row shape (see `infer_iter_element`).
    fn query_binding_ty(&self, q: &bs_ast::system::QueryParam) -> Ty {
        use bs_ast::r#type::TypePrefix;

        let fields = q
            .fields
            .iter()
            .map(|field| {
                let name = field.name.name.clone();
                // `entity: Entity` is the entity id, passed by value.
                if self.type_base_name(&field.ty) == Some("Entity") {
                    return (name, self.typespec_here(&field.ty));
                }
                // Component field: strip prefixes to the base component type,
                // then wrap per the field's access modifiers.
                let component = Ty::named(self.type_def_id(&field.ty));
                let mutable = field.ty.modifiers.contains(&TypePrefix::RefMut);
                let field_ty = if field.ty.modifiers.contains(&TypePrefix::Option) {
                    Ty::Option(Box::new(ref_ty(component, mutable)))
                } else {
                    ref_ty(component, mutable)
                };
                (name, field_ty)
            })
            .collect();
        Ty::QueryRow(fields)
    }

    fn check_impl(&mut self, d: &ImplDecl) {
        // Resolve the target type's DefId from the TypeBase.
        let target_def_id = d.target.path().and_then(|path| {
            self.def_map
                .resolve_path(Namespace::Type, path)
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => id,
                })
        });
        self.current_impl_target = target_def_id;

        // Push type params for method body checking.
        let saved_params = self.current_type_params.clone();
        for tp in &d.type_params {
            self.current_type_params.push(tp.name.name.clone());
        }
        let type_params = self.current_type_params.clone();

        for method in &d.methods {
            if let Some(body) = &method.body {
                self.push_scope();
                self.current_fn = Some(method.name.name.clone());
                // `self` parameter (if receiver present).
                if method.receiver.is_some() {
                    let self_ty = Ty::named(target_def_id.unwrap_or(DefId(0)));
                    self.define_local("self", self_ty);
                }
                // Other parameters.
                let self_id = self.current_impl_target;
                for param in &method.params {
                    let ty = self.typespec_here_with(&param.ty, self_id, &type_params);
                    self.define_local(&param.name.name, ty);
                }
                self.check_block(body);
                self.pop_scope();
                self.current_fn = None;
            }
        }

        self.current_impl_target = None;
        self.current_type_params = saved_params;
    }

    fn check_fn(&mut self, d: &FnDecl) {
        self.push_scope();
        self.current_fn = Some(d.name.name.clone());
        // Parameters.
        for param in &d.params {
            let ty = self.typespec_here(&param.ty);
            self.define_local(&param.name.name, ty);
        }
        let ret_ty = d.ret.as_ref().map(|spec| self.typespec_here(spec));
        self.current_ret_ty = ret_ty.clone();
        // The body's tail expression is a return position — propagate ret type.
        self.check_block_expected(&d.body, ret_ty.as_ref());
        self.current_ret_ty = None;
        self.pop_scope();
        self.current_fn = None;
    }

    // ===== Scope =====

    fn push_scope(&mut self) {
        self.scopes.push(Scope::default());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn define_local(&mut self, name: &str, ty: Ty) {
        self.scopes.last_mut().expect("scope").locals.push(LocalTy {
            name: name.to_owned(),
            ty: ty.clone(),
        });
        // 记录到 fn_var_types — 供 MirBuilder 使用
        if let Some(fn_name) = &self.current_fn {
            self.type_map
                .fn_var_types
                .entry(fn_name.clone())
                .or_default()
                .insert(name.to_owned(), ty);
        }
    }

    fn resolve_local(&self, name: &str) -> Option<&Ty> {
        for scope in self.scopes.iter().rev() {
            if let Some(ty) = scope.resolve(name) {
                return Some(ty);
            }
        }
        None
    }

    // ===== Block & statements =====

    /// Check a block and return its value type.
    ///
    /// - If the block has a tail expression, its type is the block's type.
    /// - If the block ends with a diverging statement (`return`/`break`/`continue`),
    ///   the block's type is `Never`.
    /// - Otherwise, the block's type is `Unit`.
    ///
    /// Even after a diverging statement, we still check subsequent statements
    /// to ensure all expressions get their types recorded in the TypeMap.
    fn check_block(&mut self, block: &Block) -> Ty {
        self.check_block_expected(block, None)
    }

    /// Like [`check_block`], but propagates an expected type into the block's
    /// tail expression (bidirectional checking).
    fn check_block_expected(&mut self, block: &Block, expected: Option<&Ty>) -> Ty {
        self.push_scope();
        let mut diverges = false;
        for stmt in &block.stmts {
            let stmt_ty = self.check_stmt(stmt);
            if stmt_ty.is_never() && !diverges {
                diverges = true;
                // Continue checking remaining statements so their types
                // are recorded, even though they're unreachable.
            }
        }
        let block_ty = if diverges {
            Ty::Never
        } else if let Some(tail) = &block.tail {
            self.check_expr_expected(tail, expected)
        } else {
            Ty::Unit
        };
        self.pop_scope();
        block_ty
    }

    /// Check a statement and return its type.
    ///
    /// Most statements have type `Unit`. Diverging statements
    /// (`return`, `break`, `continue`) have type `Never`.
    /// `break expr` contributes `expr`'s type to the enclosing loop.
    fn check_stmt(&mut self, stmt: &Stmt) -> Ty {
        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                // `let x: T = value` propagates T into the value expression so
                // untyped numeric literals adopt it.
                let annotated = ty.as_ref().map(|spec| self.typespec_here(spec));
                let val_ty = self.check_expr_expected(value, annotated.as_ref());
                let local_ty = annotated.unwrap_or(val_ty);
                self.bind_pattern(pattern, &local_ty);
                Ty::Unit
            }
            StmtKind::For {
                pattern,
                iterable,
                body,
            } => {
                let iter_ty = self.check_expr(iterable);
                let elem_ty = self.infer_iter_element(&iter_ty, stmt.span);
                self.push_scope();
                match &pattern.base {
                    bs_ast::pattern::PatternBase::Path(path) if path.segments.len() == 1 => {
                        self.define_local(&path.segments[0].name, elem_ty);
                    }
                    _ => {}
                }
                self.check_block(body);
                self.pop_scope();
                Ty::Unit
            }
            StmtKind::While { cond, body } => {
                self.check_expr(cond);
                self.check_block(body);
                Ty::Unit
            }
            StmtKind::Return(expr) => {
                if let Some(e) = expr {
                    let ret = self.current_ret_ty.clone();
                    self.check_expr_expected(e, ret.as_ref());
                }
                Ty::Never
            }
            StmtKind::Break(expr) => {
                let break_ty = match expr {
                    Some(e) => self.check_expr(e),
                    None => Ty::Unit,
                };
                if let Some(loop_breaks) = self.break_types.last_mut() {
                    loop_breaks.push(break_ty);
                }
                Ty::Never
            }
            StmtKind::Expr(e) | StmtKind::Tail(e) => self.check_expr(e),
            StmtKind::Continue => Ty::Never,
        }
    }

    /// Introduce the bindings of a pattern into the current scope, given the
    /// type of the value being matched.
    ///
    /// Handles: single-segment path bindings (`x`), unit variant paths
    /// (`Faction::Player` — binds nothing), tuple/named constructor patterns
    /// (`Shape::Circle(r)`, `Line { x, y }`), and tuple patterns (`(a, b)`).
    fn bind_pattern(&mut self, pattern: &bs_ast::pattern::Pattern, scrutinee_ty: &Ty) {
        use bs_ast::pattern::PatternBase;

        match &pattern.base {
            PatternBase::Wildcard(_) | PatternBase::Literal(_) => {}
            PatternBase::Path(path) => {
                // Single-segment path that isn't a known variant → binding.
                if path.segments.len() == 1
                    && self
                        .def_map
                        .resolve_path(Namespace::Value, path)
                        .and_then(|r| {
                            let bs_resolve::PathResolution::Resolved(id) = r;
                            self.def_map.get(id)
                        })
                        .is_none_or(|d| !matches!(d.kind, bs_resolve::DefKind::Ctor { .. }))
                {
                    self.define_local(&path.segments[0].name, scrutinee_ty.clone());
                }
                // Otherwise it's a unit variant reference — binds nothing.
            }
            PatternBase::Constructor { path, args, .. } => {
                // `Some(x)` against an `Option(inner)` scrutinee binds `x` to the
                // concrete `inner` — the variant's declared payload is generic
                // (`T`), so take the type from the scrutinee instead.
                if let Ty::Option(inner) = scrutinee_ty
                    && path.segments.last().is_some_and(|s| s.name == "Some")
                    && let Some(arg) = args.first()
                {
                    self.bind_pattern(arg, inner);
                    return;
                }
                let fields = self.variant_fields_for_path(path);
                for (i, arg) in args.iter().enumerate() {
                    let field_ty = fields.get(i).cloned().unwrap_or(Ty::Error);
                    self.bind_pattern(arg, &field_ty);
                }
            }
            PatternBase::Struct { path, fields, .. } => {
                // Named fields → (name, ty). Try enum named-variant first, then
                // a plain struct type.
                let named: Vec<(String, Ty)> = if let Some(vi) = self.variant_info_for_path(path) {
                    vi.fields
                        .iter()
                        .filter_map(|f| f.field_name.clone().map(|n| (n, f.ty.clone())))
                        .collect()
                } else {
                    self.def_map
                        .resolve_path(Namespace::Type, path)
                        .and_then(|r| {
                            let bs_resolve::PathResolution::Resolved(id) = r;
                            self.type_map.struct_fields.get(&id).cloned()
                        })
                        .unwrap_or_default()
                };
                for fp in fields {
                    let field_ty = named
                        .iter()
                        .find_map(|(n, ty)| (*n == fp.name.name).then(|| ty.clone()))
                        .unwrap_or(Ty::Error);
                    if let Some(sub) = &fp.sub {
                        self.bind_pattern(sub, &field_ty);
                    } else {
                        self.define_local(&fp.name.name, field_ty);
                    }
                }
            }
            PatternBase::Tuple { elems, .. } => {
                let elem_tys: Vec<Ty> = match scrutinee_ty {
                    Ty::Tuple(tys) => tys.clone(),
                    _ => Vec::new(),
                };
                for (i, elem) in elems.iter().enumerate() {
                    let elem_ty = elem_tys.get(i).cloned().unwrap_or(Ty::Error);
                    self.bind_pattern(elem, &elem_ty);
                }
            }
        }
    }

    /// Resolve a constructor/struct pattern path to its variant's payload field
    /// types (in declaration order). Empty if the path isn't an enum variant.
    fn variant_fields_for_path(&self, path: &Path) -> Vec<Ty> {
        self.variant_info_for_path(path)
            .map(|vi| vi.fields.iter().map(|f| f.ty.clone()).collect())
            .unwrap_or_default()
    }

    /// Resolve a variant path to its `EnumVariant` DefId.
    ///
    /// Tuple/unit variants resolve in the value namespace (as ctors that point
    /// back to the variant); named variants have no ctor and resolve in the
    /// type namespace directly to the `EnumVariant` def.
    fn variant_def_id_for_path(&self, path: &Path) -> Option<DefId> {
        for ns in [Namespace::Value, Namespace::Type] {
            let Some(bs_resolve::PathResolution::Resolved(id)) = self.resolve_path_here(ns, path)
            else {
                continue;
            };
            match &self.def_map.get(id)?.kind {
                bs_resolve::DefKind::Ctor {
                    variant_id: Some(vid),
                    ..
                } => return Some(*vid),
                bs_resolve::DefKind::EnumVariant { .. } => return Some(id),
                _ => {}
            }
        }
        None
    }

    /// Declared field types (name → type) for a struct-literal path — either a
    /// plain struct type or a named enum variant.
    fn struct_lit_field_types(&self, path: &Path) -> Vec<(String, Ty)> {
        // A brace literal only names a *named-field* variant (`Line { x, y }`);
        // a tuple variant uses call syntax. So only consult the variant when it
        // actually has named fields — otherwise a struct sharing the variant's
        // name (e.g. `struct Srgba` vs `Color::Srgba(Srgba)`) is the real target.
        if let Some(vi) = self.variant_info_for_path(path)
            && vi.fields.iter().any(|f| f.field_name.is_some())
        {
            return vi
                .fields
                .iter()
                .filter_map(|f| f.field_name.clone().map(|n| (n, f.ty.clone())))
                .collect();
        }
        self.resolve_path_here(Namespace::Type, path)
            .and_then(|r| {
                let bs_resolve::PathResolution::Resolved(id) = r;
                self.type_map.struct_fields.get(&id).cloned()
            })
            .unwrap_or_default()
    }

    /// Expected parameter types for a call to `path`, in order.
    ///
    /// Resolves to a free function's signature, an enum tuple-variant's field
    /// types, or a `Type::method` associated-function signature. Entries are
    /// `None` where the type can't be determined. `arg_count` sizes the result.
    fn callee_param_types(&self, path: &Path, arg_count: usize) -> Vec<Option<Ty>> {
        // Tuple-variant constructor → payload field types.
        if let Some(vi) = self.variant_info_for_path(path) {
            return (0..arg_count)
                .map(|i| vi.fields.get(i).map(|f| f.ty.clone()))
                .collect();
        }
        // Free function or associated function.
        let sig_params: Option<Vec<Ty>> = if path.segments.len() == 1 {
            self.def_map
                .lookup(Namespace::Value, &path.segments[0].name)
                .and_then(|id| self.type_map.fn_sigs.get(&id))
                .map(|s| s.params.clone())
        } else if path.segments.len() == 2 {
            let method = &path.segments[1].name;
            let type_name = &path.segments[0].name;
            let target = if type_name == "Self" {
                self.current_impl_target
            } else {
                self.lookup_name(Namespace::Type, type_name)
            };
            target
                .and_then(|id| self.type_map.method_sig(id, method))
                .map(|s| s.params.clone())
        } else {
            None
        };
        match sig_params {
            Some(params) => (0..arg_count).map(|i| params.get(i).cloned()).collect(),
            None => vec![None; arg_count],
        }
    }

    /// Look up the [`VariantInfo`] a variant path resolves to.
    fn variant_info_for_path(&self, path: &Path) -> Option<VariantInfo> {
        let variant_id = self.variant_def_id_for_path(path)?;
        let bs_resolve::DefKind::EnumVariant {
            enum_id,
            variant_idx,
        } = &self.def_map.get(variant_id)?.kind
        else {
            return None;
        };
        let variants = self.type_map.enum_variants.get(enum_id)?;
        variants.get(*variant_idx as usize).cloned()
    }

    /// If `path` resolves to an enum variant, return the owning enum's DefId.
    fn enum_id_for_variant_path(&self, path: &Path) -> Option<DefId> {
        let variant_id = self.variant_def_id_for_path(path)?;
        match &self.def_map.get(variant_id)?.kind {
            bs_resolve::DefKind::EnumVariant { enum_id, .. } => Some(*enum_id),
            _ => None,
        }
    }

    // ===== Expressions =====

    fn check_expr(&mut self, expr: &Expr) -> Ty {
        self.check_expr_expected(expr, None)
    }

    /// Type-check an expression against an optional *expected* type
    /// (bidirectional checking). The expected type is propagated into
    /// positions that can adopt it — chiefly untyped float/int literals, which
    /// default to the expected numeric type instead of `f64`/`i32`.
    fn check_expr_expected(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let ty = self.infer_expr(expr, expected);
        self.type_map.types.insert(expr_span(expr), ty.clone());
        ty
    }

    fn infer_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        match expr {
            Expr::Literal(lit) => self.infer_literal_expected(lit, expected),
            Expr::Binary {
                left, op, right, ..
            } => {
                // Arithmetic propagates the expected numeric type into both
                // operands; comparison does not (result is bool).
                let operand_expected = arith_operand_expected(op, expected);
                let lt = self.check_expr_expected(left, operand_expected);
                let rt = self.check_expr_expected(right, operand_expected.or(Some(&lt)));
                self.infer_binary(op, lt, rt, expr)
            }
            Expr::Unary { op, operand, .. } => {
                let ot = self.check_expr(operand);
                self.infer_unary(op, ot, expr)
            }
            Expr::Assign {
                target, op, value, ..
            } => {
                let tt = self.check_expr(target);
                // Propagate the target type into the value so untyped numeric
                // literals adopt it (e.g. `stats.damage = 3.5` → f32).
                let expected = peel_ref(&tt).clone();
                let vt = self.check_expr_expected(value, Some(&expected));
                // For compound assignment (+=, -=, etc.), verify the
                // binary operation is valid between target and value types.
                if !matches!(op, bs_ast::expr::AssignOp::Assign) {
                    let _compatible = self.types_compatible_dm(&vt, &tt);
                    // If incompatible, report error but continue.
                }
                tt
            }
            Expr::Cast {
                operand, target, ..
            } => {
                self.check_expr(operand);
                // The target type.
                crate::ty::type_base_to_ty(target, &self.def_map)
            }
            Expr::Paren(p) => match &**p {
                bs_ast::expr::ParenExpr::Unit(_) => Ty::Unit,
                bs_ast::expr::ParenExpr::Tuple { elems, .. } => {
                    let tys: Vec<Ty> = elems.iter().map(|e| self.check_expr(e)).collect();
                    Ty::Tuple(tys)
                }
                bs_ast::expr::ParenExpr::Group { inner, .. } => {
                    self.check_expr_expected(inner, expected)
                }
            },
            Expr::If(if_expr) => {
                let mut then_scoped = false;
                match &if_expr.cond {
                    IfCond::Bool(cond) => {
                        self.check_expr(cond);
                    }
                    IfCond::Let { value, pattern, .. } => {
                        let val_ty = self.check_expr(value);
                        // `if let Pattern = value` binds into the then-block scope.
                        self.push_scope();
                        self.bind_pattern(pattern, &val_ty);
                        then_scoped = true;
                    }
                }
                let then_ty = self.check_block_expected(&if_expr.then, expected);
                if then_scoped {
                    self.pop_scope();
                }
                let else_ty = match &if_expr.else_ {
                    Some(else_) => {
                        use bs_ast::expr::ElseBranch;
                        match &**else_ {
                            ElseBranch::Block(b) => self.check_block_expected(b, expected),
                            ElseBranch::If(inner) => {
                                self.check_expr_expected(&Expr::If(inner.clone()), expected)
                            }
                        }
                    }
                    None => Ty::Unit,
                };
                self.join_types(then_ty, else_ty, if_expr.span)
            }
            Expr::Block(block) => self.check_block_expected(block, expected),
            Expr::Loop(body) => {
                self.break_types.push(Vec::new());
                self.check_block(body);
                let breaks = self.break_types.pop().expect("break stack balanced");
                if breaks.is_empty() {
                    Ty::Never
                } else {
                    let span = body.span;
                    breaks
                        .into_iter()
                        .reduce(|a, b| self.join_types(a, b, span))
                        .unwrap_or(Ty::Never)
                }
            }
            Expr::Match(match_expr) => {
                let scrut_ty = self.check_expr(&match_expr.scrutinee);
                let mut arm_ty = Ty::Never;
                for arm in &match_expr.arms {
                    self.push_scope();
                    self.bind_pattern(&arm.pattern, &scrut_ty);
                    let body_ty = match &arm.body {
                        bs_ast::expr::MatchBody::Block(b) => self.check_block_expected(b, expected),
                        bs_ast::expr::MatchBody::Expr(e) => self.check_expr_expected(e, expected),
                    };
                    self.pop_scope();
                    arm_ty = self.join_types(arm_ty, body_ty, arm.span);
                }
                arm_ty
            }
            Expr::PathCall(pc) => {
                // Bare path (no args) — variable, function value, or constructor.
                if pc.args.is_none() && pc.path.segments.len() == 1 {
                    let name = &pc.path.segments[0].name;
                    if let Some(ty) = self.resolve_local(name) {
                        return ty.clone();
                    }
                    if let Some(def_id) = self.lookup_name(Namespace::Value, name)
                        && let Some(sig) = self.type_map.fn_sigs.get(&def_id)
                    {
                        return sig.ret.clone();
                    }
                    // Try unit constructor (e.g. `None`, unit variant, unit struct).
                    if let Some(def_id) = self.lookup_name(Namespace::Value, name)
                        && let Some(def) = self.def_map.get(def_id)
                        && let bs_resolve::DefKind::Ctor { of, variant_id, .. } = def.kind.clone()
                    {
                        return self.infer_ctor_return(&of, &variant_id, &pc.args, Some(name));
                    }
                    if let Some(def_id) = self.lookup_name(Namespace::Type, name) {
                        return Ty::named(def_id);
                    }
                    return self.err(TypeError::UndefinedVar {
                        name: name.clone(),
                        span: pc.span,
                    });
                }
                // Bare multi-segment path (no args) — e.g. a unit enum variant
                // `Faction::Player` or a qualified unit constructor.
                if pc.args.is_none() && pc.path.segments.len() > 1 {
                    if let Some(bs_resolve::PathResolution::Resolved(ctor_id)) =
                        self.resolve_path_here(Namespace::Value, &pc.path)
                        && let Some(def) = self.def_map.get(ctor_id)
                        && let bs_resolve::DefKind::Ctor { of, variant_id, .. } = def.kind.clone()
                    {
                        let ctor_name = pc.path.segments.last().map(|s| s.name.as_str());
                        return self.infer_ctor_return(&of, &variant_id, &pc.args, ctor_name);
                    }
                    return self.err(TypeError::UndefinedFn {
                        name: pc.path.render(),
                        span: pc.span,
                    });
                }
                // Function call with args — check each against its expected
                // parameter type so untyped numeric literals adopt it.
                if let Some(args) = &pc.args {
                    let param_tys = self.callee_param_types(&pc.path, args.len());
                    for (i, arg) in args.iter().enumerate() {
                        self.check_expr_expected(arg, param_tys.get(i).and_then(|t| t.as_ref()));
                    }
                }
                if pc.path.segments.len() == 1 {
                    let name = &pc.path.segments[0].name;

                    // Try function call first.
                    if let Some(def_id) = self.lookup_name(Namespace::Value, name)
                        && let Some(sig) = self.type_map.fn_sigs.get(&def_id)
                    {
                        return sig.ret.clone();
                    }

                    // Try constructor call (tuple struct or enum variant).
                    if let Some(def_id) = self.lookup_name(Namespace::Value, name)
                        && let Some(def) = self.def_map.get(def_id)
                        && let bs_resolve::DefKind::Ctor { of, variant_id, .. } = def.kind.clone()
                    {
                        return self.infer_ctor_return(&of, &variant_id, &pc.args, Some(name));
                    }

                    // Fallback: maybe it's a type name used as a value?
                    if let Some(def_id) = self.lookup_name(Namespace::Type, name) {
                        return Ty::named(def_id);
                    }
                    return self.err(TypeError::UndefinedFn {
                        name: name.clone(),
                        span: pc.span,
                    });
                }
                // Multi-segment path call. (Args already checked above.)
                if pc.args.is_some() {
                    // Check for `Self::method()` — associated function call.
                    if pc.path.segments.len() == 2
                        && pc.path.segments[0].name == "Self"
                        && let Some(target_id) = self.current_impl_target
                    {
                        let method_name = &pc.path.segments[1].name;
                        if let Some(sig) = self.type_map.method_sig(target_id, method_name) {
                            return sig.ret.clone();
                        }
                    }

                    // Check for `Type::method()` — associated function call
                    // via qualified path (e.g. `Point::new(1.0, 2.0)`).
                    if pc.path.segments.len() == 2 {
                        let type_name = &pc.path.segments[0].name;
                        let method_name = &pc.path.segments[1].name;
                        if let Some(type_def_id) = self.lookup_name(Namespace::Type, type_name)
                            && let Some(sig) = self.type_map.method_sig(type_def_id, method_name)
                        {
                            return sig.ret.clone();
                        }
                    }

                    // Try enum variant constructor (e.g. `Option::Some(42)`).
                    if let Some(bs_resolve::PathResolution::Resolved(ctor_id)) =
                        self.resolve_path_here(Namespace::Value, &pc.path)
                        && let Some(def) = self.def_map.get(ctor_id)
                        && let bs_resolve::DefKind::Ctor { of, variant_id, .. } = def.kind.clone()
                    {
                        let ctor_name = pc.path.segments.last().map(|s| s.name.as_str());
                        return self.infer_ctor_return(&of, &variant_id, &pc.args, ctor_name);
                    }
                }
                self.err(TypeError::UndefinedFn {
                    name: pc.path.render(),
                    span: pc.span,
                })
            }
            Expr::Range {
                start,
                end,
                inclusive,
                ..
            } => {
                // Determine the range type based on which bounds are present:
                //   a..b   → Range<a>
                //   a..=b  → RangeInclusive<a>
                //   a..    → RangeFrom<a>
                //   ..b    → RangeTo<a>
                //   ..=b   → RangeToInclusive<a>
                //   ..     → RangeFull (no type param)
                let start_ty = start.as_ref().map(|s| self.check_expr(s));
                let end_ty = end.as_ref().map(|e| self.check_expr(e));

                let range_name = match (start.is_some(), end.is_some(), *inclusive) {
                    (true, true, false) => "Range",
                    (true, true, true) => "RangeInclusive",
                    (true, false, _) => "RangeFrom",
                    (false, true, false) => "RangeTo",
                    (false, true, true) => "RangeToInclusive",
                    (false, false, _) => "RangeFull",
                };
                let range_id = self
                    .def_map
                    .lookup(Namespace::Type, range_name)
                    .unwrap_or(DefId(0));
                // Use start_ty if available, else end_ty, else no args.
                let elem_ty = start_ty.or(end_ty).unwrap_or(Ty::Error);
                let args = if range_name == "RangeFull" {
                    Vec::new()
                } else {
                    vec![elem_ty]
                };
                Ty::Named {
                    def_id: range_id,
                    args,
                }
            }
            Expr::CollectionLit(cl) => {
                for arg in &cl.args {
                    self.check_expr(arg);
                }
                match cl.kind {
                    bs_ast::expr::CollectionKind::Vec => {
                        // vec!(a, b, c) → Vec[elem_type]
                        // Element type is inferred from the first arg,
                        // or i32 if empty.
                        let elem_ty = cl
                            .args
                            .first()
                            .and_then(|a| {
                                let span = expr_span(a);
                                self.type_map.types.get(&span).cloned()
                            })
                            .unwrap_or_else(|| self.lookup_named_type("i32"));
                        let vec_def_id = self
                            .def_map
                            .lookup(Namespace::Type, "Vec")
                            .unwrap_or(DefId(0));
                        let ty = Ty::Named {
                            def_id: vec_def_id,
                            args: vec![elem_ty],
                        };
                        self.type_map.types.insert(cl.span, ty.clone());
                        ty
                    }
                    bs_ast::expr::CollectionKind::Map => self.err(TypeError::Unimplemented {
                        feature: "map!() macro".to_string(),
                        span: cl.span,
                    }),
                    bs_ast::expr::CollectionKind::Format => self.err(TypeError::Unimplemented {
                        feature: "format!() macro".to_string(),
                        span: cl.span,
                    }),
                }
            }
            Expr::StructLit(sl) => {
                // Check each field value against its declared type so untyped
                // numeric literals adopt it.
                let field_tys = self.struct_lit_field_types(&sl.path);
                for field in &sl.fields {
                    let expected = field_tys
                        .iter()
                        .find_map(|(n, t)| (*n == field.name.name).then_some(t));
                    self.check_expr_expected(&field.value, expected);
                }
                // A named enum variant literal `Shape::Line { x, y }` resolves
                // in the value namespace to the variant ctor; its type is the
                // owning enum.
                if sl.path.segments.len() > 1
                    && let Some(vi) = self.enum_id_for_variant_path(&sl.path)
                {
                    return Ty::named(vi);
                }
                self.check_path_type(&sl.path);
                match self.resolve_path_here(Namespace::Type, &sl.path) {
                    Some(bs_resolve::PathResolution::Resolved(id)) => Ty::named(id),
                    None => self.err(TypeError::UndefinedType {
                        name: sl.path.render(),
                        span: sl.span,
                    }),
                }
            }
            Expr::Postfix { operand, ops, .. } => {
                let mut current_ty = self.check_expr(operand);
                let postfix_span = expr_span(expr);
                let last_idx = ops.len().saturating_sub(1);
                for (op_idx, op) in ops.iter().enumerate() {
                    current_ty = match op {
                        bs_ast::expr::PostfixOp::Field(name) => {
                            self.infer_field_access(&current_ty, &name.name, name.span)
                        }
                        bs_ast::expr::PostfixOp::MethodCall { name, args, .. } => {
                            // Check each arg against the method's declared param
                            // type so an unsuffixed literal picks up the right
                            // type (e.g. `x.clamp(2.0, 40.0)` → the `2.0`/`40.0`
                            // are `f32`, not the default `f64`). Fall back to a
                            // bare check when the sig or a param is unknown.
                            let param_tys: Vec<Ty> = match peel_ref(&current_ty) {
                                Ty::Named { def_id, .. } => self
                                    .type_map
                                    .method_sig(*def_id, &name.name)
                                    .map(|s| s.params.clone())
                                    .unwrap_or_default(),
                                _ => Vec::new(),
                            };
                            let arg_tys: Vec<Ty> = args
                                .iter()
                                .enumerate()
                                .map(|(i, a)| self.check_expr_expected(a, param_tys.get(i)))
                                .collect();
                            // Only the final op sees the outer expected type
                            // (bidirectional): e.g. `let m: Handle[Mesh] =
                            // assets.load("x")` resolves the load's asset type.
                            let method_expected =
                                (op_idx == last_idx).then_some(expected).flatten();
                            self.infer_method_return(
                                &current_ty,
                                &name.name,
                                &arg_tys,
                                name.span,
                                method_expected,
                            )
                        }
                        bs_ast::expr::PostfixOp::Index(e) => {
                            self.check_expr(e);
                            match &current_ty {
                                Ty::Array { elem, .. } => *elem.clone(),
                                _ => self.err(TypeError::NotIndexable {
                                    ty: current_ty.display(&self.def_map),
                                    span: postfix_span,
                                }),
                            }
                        }
                        bs_ast::expr::PostfixOp::TupleIndex(idx) => match peel_ref(&current_ty) {
                            // A message/query row of a tuple struct records its
                            // fields under positional names "0", "1", … — so a
                            // tuple index resolves the row field of that name.
                            Ty::QueryRow(_) => {
                                self.infer_field_access(&current_ty, &idx.to_string(), postfix_span)
                            }
                            Ty::Tuple(elems) => match elems.get(*idx as usize) {
                                Some(ty) => ty.clone(),
                                None => self.err(TypeError::TupleIndexOutOfBounds {
                                    index: *idx,
                                    ty: current_ty.display(&self.def_map),
                                    span: postfix_span,
                                }),
                            },
                            // A tuple struct (`ClearColor(Color)`): its fields are
                            // recorded under positional names "0", "1", … .
                            Ty::Named { def_id, .. }
                                if self.type_map.struct_fields(*def_id).is_some() =>
                            {
                                let fields = self.type_map.struct_fields(*def_id).unwrap();
                                match fields.iter().find(|(n, _)| n == &idx.to_string()) {
                                    Some((_, ty)) => ty.clone(),
                                    None => self.err(TypeError::TupleIndexOutOfBounds {
                                        index: *idx,
                                        ty: current_ty.display(&self.def_map),
                                        span: postfix_span,
                                    }),
                                }
                            }
                            _ => self.err(TypeError::NotATuple {
                                ty: current_ty.display(&self.def_map),
                                span: postfix_span,
                            }),
                        },
                        bs_ast::expr::PostfixOp::Call(_) => current_ty,
                    };
                }
                current_ty
            }
            Expr::Self_(span) => match self.resolve_local("self") {
                Some(ty) => ty.clone(),
                None => self.err(TypeError::UndefinedVar {
                    name: "self".to_string(),
                    span: *span,
                }),
            },
        }
    }

    /// Infer a literal's type, letting an untyped numeric literal adopt an
    /// expected numeric type (bidirectional). Suffixed literals keep their
    /// explicit type; unsuffixed ones default to `i32` / `f64`.
    fn infer_literal_expected(&self, lit: &Literal, expected: Option<&Ty>) -> Ty {
        match lit {
            Literal::Int(i) => {
                let name = match i.suffix {
                    Some(IntSuffix::U8) => "u8",
                    Some(IntSuffix::U16) => "u16",
                    Some(IntSuffix::U32) => "u32",
                    Some(IntSuffix::U64) => "u64",
                    Some(IntSuffix::I8) => "i8",
                    Some(IntSuffix::I16) => "i16",
                    Some(IntSuffix::I32) => "i32",
                    Some(IntSuffix::I64) => "i64",
                    None => {
                        // Adopt the expected integer type, else default i32.
                        if let Some(name) = expected.and_then(|t| self.numeric_type_name(t))
                            && is_integer_type_name(name)
                        {
                            name
                        } else {
                            "i32"
                        }
                    }
                };
                self.lookup_named_type(name)
            }
            Literal::Float(f) => {
                let name = match f.suffix {
                    Some(bs_ast::literal::FloatSuffix::F32) => "f32",
                    Some(bs_ast::literal::FloatSuffix::F64) => "f64",
                    None => {
                        // Adopt the expected float type, else default f64.
                        if let Some(name) = expected.and_then(|t| self.numeric_type_name(t))
                            && is_float_type_name(name)
                        {
                            name
                        } else {
                            "f64"
                        }
                    }
                };
                self.lookup_named_type(name)
            }
            Literal::Bool { .. } => self.lookup_named_type("bool"),
            Literal::Str { .. } => self.lookup_named_type("String"),
            Literal::Char { .. } => self.lookup_named_type("char"),
            Literal::FStr { .. } => self.lookup_named_type("String"),
        }
    }

    /// The primitive type name of a numeric `Ty`, if it is one.
    fn numeric_type_name(&self, ty: &Ty) -> Option<&'static str> {
        let Ty::Named { def_id, .. } = ty else {
            return None;
        };
        let name = self.def_map.get(*def_id)?.name.as_str();
        NUMERIC_TYPE_NAMES.iter().copied().find(|n| *n == name)
    }

    fn lookup_named_type(&self, name: &str) -> Ty {
        self.def_map
            .lookup(Namespace::Type, name)
            .map(Ty::named)
            .unwrap_or(Ty::Error)
    }

    fn infer_binary(&mut self, op: &BinaryOp, lt: Ty, rt: Ty, expr: &Expr) -> Ty {
        // Comparison operators always return bool.
        match op {
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => return self.lookup_named_type("bool"),
            BinaryOp::And | BinaryOp::Or => return self.lookup_named_type("bool"),
            _ => {}
        }
        let dm = self.def_map.clone();
        if lt.is_numeric(&dm) && rt.is_numeric(&dm) {
            return lt;
        }
        self.err(TypeError::InvalidBinaryOp {
            op: format!("{op:?}"),
            left: lt.display(&self.def_map),
            right: rt.display(&self.def_map),
            span: expr_span(expr),
        })
    }

    fn infer_unary(&mut self, op: &UnaryOp, ot: Ty, expr: &Expr) -> Ty {
        match op {
            UnaryOp::Neg => ot,
            UnaryOp::Not => {
                if ot == self.lookup_named_type("bool") {
                    self.lookup_named_type("bool")
                } else {
                    self.err(TypeError::InvalidUnaryOp {
                        op: "Not".to_string(),
                        operand: ot.display(&self.def_map),
                        span: expr_span(expr),
                    })
                }
            }
            UnaryOp::Deref => {
                // `*expr` — strip the reference layer, yielding the inner type.
                match ot {
                    Ty::Ref { inner, .. } => *inner,
                    _ => ot,
                }
            }
            UnaryOp::Borrow => Ty::Ref {
                inner: Box::new(ot),
                mutable: false,
            },
            UnaryOp::BorrowMut => Ty::Ref {
                inner: Box::new(ot),
                mutable: true,
            },
        }
    }

    /// Determine the element type of an iterable in a `for` loop.
    ///
    /// Uses the duck-typed IntoIterator / Iterator protocol:
    /// 1. `iterable.into_iter()` → iterator type
    /// 2. `iterator.next()` → `Option[Item]`
    /// 3. Extract `Item` as the element type.
    ///
    /// Any type with an `into_iter` method returning something with a
    /// `next` method is iterable. No interface constraint is checked —
    /// this is pure duck typing.
    fn infer_iter_element(&mut self, iter_ty: &Ty, span: Span) -> Ty {
        // A query binding iterates into rows of its own shape.
        if let Ty::QueryRow(_) = iter_ty {
            return iter_ty.clone();
        }
        // Step 1: Call `into_iter` on the iterable to get the iterator type.
        let iterator_ty = self.infer_method_return(iter_ty, "into_iter", &[], span, None);

        // Step 2: Call `next` on the iterator to get Option[Item].
        let option_ty = self.infer_method_return(&iterator_ty, "next", &[], span, None);

        // Step 3: Extract the inner type from Option[Item].
        // Option can be represented two ways:
        // - `Ty::Option(inner)` — from `?T` sugar
        // - `Ty::Named { Option, args: [item] }` — from explicit `Option[T]`
        let option_def_id = self.lookup_name(Namespace::Type, "Option");
        match &option_ty {
            Ty::Option(inner) => (**inner).clone(),
            Ty::Error => Ty::Error,
            Ty::Named { def_id, args } if Some(*def_id) == option_def_id => {
                args.first().cloned().unwrap_or(Ty::Error)
            }
            _ => self.err(TypeError::Unimplemented {
                feature: format!(
                    "for-loop: `next()` on `{}` did not return Option",
                    iterator_ty.display(&self.def_map)
                ),
                span,
            }),
        }
    }

    /// Infer the type of a field access: `obj.field`.
    ///
    /// Looks up `obj`'s type in `struct_fields`, then finds `field`'s type.
    /// Transparently strips reference layers — `&T.field` yields the field
    /// type of `T`.
    fn infer_field_access(&mut self, obj_ty: &Ty, field_name: &str, span: Span) -> Ty {
        let inner = peel_ref(obj_ty);
        // Query rows resolve fields by their declared binding names.
        if let Ty::QueryRow(fields) = inner {
            return fields
                .iter()
                .find(|(n, _)| n == field_name)
                .map(|(_, ty)| ty.clone())
                .unwrap_or_else(|| {
                    self.err(TypeError::UnknownField {
                        field: field_name.to_string(),
                        ty: obj_ty.display(&self.def_map),
                        span,
                    })
                });
        }
        let Ty::Named { def_id, .. } = inner else {
            return self.err(TypeError::UnknownField {
                field: field_name.to_string(),
                ty: obj_ty.display(&self.def_map),
                span,
            });
        };
        let Some(fields) = self.type_map.struct_fields.get(def_id) else {
            return self.err(TypeError::UnknownField {
                field: field_name.to_string(),
                ty: obj_ty.display(&self.def_map),
                span,
            });
        };
        fields
            .iter()
            .find(|(name, _)| name == field_name)
            .map(|(_, ty)| ty.clone())
            .unwrap_or_else(|| {
                self.err(TypeError::UnknownField {
                    field: field_name.to_string(),
                    ty: obj_ty.display(&self.def_map),
                    span,
                })
            })
    }

    /// Infer the return type of a method call: `obj.method(args)`.
    ///
    /// Validates:
    /// - The method exists on the receiver's type (via `method_sigs`).
    /// - The argument count matches the signature.
    /// - Each argument type is compatible with the signature's param type.
    /// - The receiver kind is compatible (`&mut self` methods require a
    ///   mutable receiver — TODO: not yet enforced).
    ///
    /// Transparently strips reference layers from the receiver type.
    ///
    /// If the method comes from a generic `impl[T]`, substitutes `Ty::Param("T")`
    /// placeholders in params/ret with the receiver's concrete type args.
    fn infer_method_return(
        &mut self,
        obj_ty: &Ty,
        method_name: &str,
        arg_tys: &[Ty],
        span: Span,
        expected: Option<&Ty>,
    ) -> Ty {
        let inner = peel_ref(obj_ty);

        // `AssetServer::load(path)` returns `Handle[A]`. The asset type `A` is
        // fixed by the call's expected type (e.g. `let m: Handle[Mesh] =
        // assets.load("x")`) — bevy's turbofish/context inference, adapted to
        // our bidirectional checker.
        if let Ty::Named { def_id, .. } = inner
            && self.def_map.get(*def_id).map(|d| d.name.as_str()) == Some("AssetServer")
            && method_name == "load"
        {
            return match expected {
                Some(ty @ Ty::Named { def_id, .. })
                    if self.def_map.get(*def_id).map(|d| d.name.as_str()) == Some("Handle") =>
                {
                    ty.clone()
                }
                _ => self.err(TypeError::AssetLoadNeedsType { span }),
            };
        }

        // `Assets[A]::add(value)` inserts a freshly built asset and returns a
        // `Handle[A]`. The asset type `A` comes straight from the receiver's type
        // argument (`Assets[Mesh]` → `Handle[Mesh]`), so no annotation is needed.
        if let Ty::Named { def_id, args } = inner
            && self.def_map.get(*def_id).map(|d| d.name.as_str()) == Some("Assets")
            && method_name == "add"
        {
            let asset_ty = args.first().cloned().unwrap_or(Ty::Error);
            return match self.lookup_name(Namespace::Type, "Handle") {
                Some(handle_id) => Ty::Named {
                    def_id: handle_id,
                    args: vec![asset_ty],
                },
                None => Ty::Error,
            };
        }

        // `ButtonInput[T]::pressed(t)` / `just_pressed` / `just_released` poll the
        // input state and return `bool`. The argument `t` is a value of `T` (the
        // receiver's type arg, e.g. `KeyCode`) — validated as an ordinary arg.
        if let Ty::Named { def_id, .. } = inner
            && self.def_map.get(*def_id).map(|d| d.name.as_str()) == Some("ButtonInput")
            && matches!(method_name, "pressed" | "just_pressed" | "just_released")
        {
            return self.named_builtin("bool");
        }

        // Cross-entity random access: `query.get(entity)` / `get_mut(entity)`
        // mirror Bevy's `Query::get`/`get_mut`, returning the same row shape as
        // iterating the query, wrapped in `Option` (`None` if the entity doesn't
        // match). `get_mut` requires the query's fields to be `&mut` for the
        // write-back to take effect (the row shape is identical here).
        if let Ty::QueryRow(_) = inner
            && (method_name == "get" || method_name == "get_mut")
        {
            return Ty::Option(Box::new(inner.clone()));
        }

        // Deferred commands (Bevy's `Commands` / `EntityCommands`):
        // - `cmds.spawn(component)` / `cmds.entity(e)` → `EntityCommands`
        // - `ec.insert(component)` → `EntityCommands` (chainable)
        // - `ec.despawn()` → unit
        if let Ty::Named { def_id, .. } = inner {
            let name = self.def_map.get(*def_id).map(|d| d.name.as_str());
            match (name, method_name) {
                (Some("Commands"), "spawn") | (Some("Commands"), "entity") => {
                    return self.named_builtin("EntityCommands");
                }
                (Some("EntityCommands"), "insert") => {
                    return self.named_builtin("EntityCommands");
                }
                (Some("EntityCommands"), "despawn") => return Ty::Unit,
                _ => {}
            }
        }

        // Message send: `writer.write(msg)` on a `#[message]`-typed writer binding
        // (Bevy's `MessageWriter::write`). Returns unit.
        if let Ty::Named { def_id, .. } = inner
            && method_name == "write"
            && self.def_map.get(*def_id).is_some_and(|d| {
                matches!(
                    d.kind,
                    bs_resolve::DefKind::Struct(bs_resolve::StructKind::Message)
                )
            })
        {
            return Ty::Unit;
        }

        // Resolve the method signature and the receiver's type args,
        // depending on whether the receiver is a concrete type or an
        // `impl Interface` existential.
        let (sig, args, is_interface) = match inner {
            Ty::Named { def_id, args } => {
                let Some(sig) = self.type_map.method_sig(*def_id, method_name) else {
                    return self.err(TypeError::UnknownMethod {
                        method: method_name.to_string(),
                        ty: obj_ty.display(&self.def_map),
                        span,
                    });
                };
                (sig.clone(), args.clone(), false)
            }
            Ty::Interface { def_id, args } => {
                let Some(sig) = self.type_map.interface_method_sig(*def_id, method_name) else {
                    return self.err(TypeError::UnknownMethod {
                        method: method_name.to_string(),
                        ty: obj_ty.display(&self.def_map),
                        span,
                    });
                };
                (sig.clone(), args.clone(), true)
            }
            _ => {
                return self.err(TypeError::UnknownMethod {
                    method: method_name.to_string(),
                    ty: obj_ty.display(&self.def_map),
                    span,
                });
            }
        };

        // Build type parameter substitutions from the receiver's type args.
        // E.g. `Range[i32]` with impl `[T]` → { T → i32 }.
        let substitutions: HashMap<String, Ty> = sig
            .type_params
            .iter()
            .zip(args.iter())
            .map(|(name, ty)| (name.clone(), ty.clone()))
            .collect();

        // Substitute params for argument validation.
        let expected_params: Vec<Ty> = sig
            .params
            .iter()
            .map(|p| p.substitute_params(&substitutions))
            .collect();

        // Validate argument count. The signature's params exclude `self`.
        let expected = expected_params.len();
        let actual = arg_tys.len();
        if expected != actual {
            return self.err(TypeError::ArgCountMismatch {
                expected,
                actual,
                span,
            });
        }

        // Validate each argument type against the signature.
        for (actual_ty, expected_ty) in arg_tys.iter().zip(&expected_params) {
            if !self.types_compatible_dm(actual_ty, expected_ty) {
                return self.err(TypeError::Mismatch {
                    expected: expected_ty.display(&self.def_map),
                    actual: actual_ty.display(&self.def_map),
                    span,
                });
            }
        }

        // Validate receiver mutability: `&mut self` methods require a
        // mutable receiver. If the receiver is `&T` (immutable ref),
        // calling a `&mut self` method is an error.
        if sig.has_receiver && sig.receiver_mutable {
            // Check if the receiver is a mutable reference.
            // The receiver type is `obj_ty` (before peeling refs).
            // If it's `Ty::Ref { mutable: false }`, it's an immutable ref.
            if let Ty::Ref { mutable: false, .. } = obj_ty {
                return self.err(TypeError::Mismatch {
                    expected: "&mut".to_string(),
                    actual: "&".to_string(),
                    span,
                });
            }
        }

        let ret = sig.ret.substitute_params(&substitutions);

        // When the receiver is `impl Interface`, `Self` in the method
        // signature was resolved to `Ty::Named { def_id: interface_id }`
        // by typespec_to_ty. Convert it to `Ty::Interface` so subsequent
        // method calls on the return value go through interface dispatch.
        if is_interface
            && let Ty::Named { def_id, args } = &ret
            && let Ty::Interface {
                def_id: iface_id, ..
            } = inner
            && *def_id == *iface_id
        {
            return Ty::Interface {
                def_id: *def_id,
                args: args.clone(),
            };
        }

        ret
    }

    fn check_path_type(&mut self, _path: &Path) {
        // Resolve the path in type namespace to verify it exists.
    }

    /// Infer the return type of a constructor call.
    ///
    /// - `CtorOf::Struct` with `variant_id = None` → tuple struct constructor
    ///   (e.g. `Health(75.0)`). Returns `Ty::Named { struct_def_id }`.
    ///   The struct's DefId is found by looking up the ctor's name in the
    ///   type namespace.
    ///
    /// - `CtorOf::Variant` with `variant_id = Some(vid)` → enum variant
    ///   constructor (e.g. `Some(42)`). Returns `Ty::Named { enum_def_id,
    ///   args: [inferred] }` or `Ty::Option(inner)` for `Option` variants.
    ///   The type argument is inferred from the first constructor argument.
    fn infer_ctor_return(
        &mut self,
        of: &bs_resolve::CtorOf,
        variant_id: &Option<DefId>,
        args: &Option<Vec<Expr>>,
        ctor_name: Option<&str>,
    ) -> Ty {
        use bs_resolve::CtorOf;

        match of {
            CtorOf::Struct => {
                // Tuple struct constructor (e.g. `Mesh3d(handle)`) — the ctor
                // shares the struct's name, so resolve the struct's DefId in the
                // type namespace and return `Ty::Named { struct_def_id }`.
                match ctor_name.and_then(|n| self.lookup_name(Namespace::Type, n)) {
                    Some(struct_def_id) => Ty::named(struct_def_id),
                    None => Ty::Error,
                }
            }
            CtorOf::Variant => {
                let Some(vid) = variant_id else {
                    return Ty::Error;
                };
                let Some(variant_def) = self.def_map.get(*vid) else {
                    return Ty::Error;
                };
                let bs_resolve::DefKind::EnumVariant { enum_id, .. } = &variant_def.kind else {
                    return Ty::Error;
                };
                let enum_id = *enum_id;

                // Check if this is the Option enum.
                let is_option = self
                    .def_map
                    .get(enum_id)
                    .is_some_and(|d| d.name == "Option");

                if is_option {
                    // Option::Some(x) → Option<typeof(x)>
                    // Option::None → Option<?> (unknown type, use Error or
                    // a fresh type variable — for now, use a placeholder).
                    if variant_def.name == "Some" {
                        if let Some(arg_exprs) = args
                            && let Some(first_arg) = arg_exprs.first()
                        {
                            let arg_ty = self.check_expr(first_arg);
                            return Ty::Option(Box::new(arg_ty));
                        }
                        // `Some` without args — shouldn't happen for a tuple
                        // variant, but handle gracefully.
                        return Ty::Option(Box::new(Ty::Error));
                    }
                    // None → Option<Error>. The inner type is unknown
                    // without context. This is sound because `Ty::Error`
                    // is compatible with any type in `types_compatible`,
                    // so `let x: Option[i32] = None` type-checks.
                    // A full implementation would use bidirectional type
                    // checking to infer the inner type from context.
                    return Ty::Option(Box::new(Ty::Error));
                }

                // Non-Option enum variant — return the enum type.
                // For generic enums (if we had them), we'd infer type args
                // here. For now, non-generic.
                Ty::named(enum_id)
            }
        }
    }
}

/// Strip all reference layers from a type, returning the innermost type.
///
/// `&T` → `T`, `&mut T` → `T`, `&&mut T` → `T`.
fn peel_ref(ty: &Ty) -> &Ty {
    match ty {
        Ty::Ref { inner, .. } => peel_ref(inner),
        _ => ty,
    }
}

/// Check if two types are compatible for argument passing.
///
/// - `Error` is compatible with anything (already reported, suppress cascade).
/// - `Never` is compatible with anything (diverging expression).
/// - `Param` (generic type variable) is compatible with anything — it will
///   be substituted during monomorphization.
/// - Identical types are compatible.
/// - Numeric types are interchangeable (f32 ↔ f64 ↔ i32 ↔ etc.) —
///   the VM widens/narrows at runtime. This avoids requiring type-annotated
///   literals everywhere.
/// - `Option<T>` ↔ `Option<U>` if T ↔ U.
/// - `Ref { inner: T, mutable: false }` ↔ `Ref { inner: T, mutable: true }`
///   — `&T` and `&mut T` are compatible for argument passing (borrow checker
///   handles mutability separately).
fn types_compatible(actual: &Ty, expected: &Ty) -> bool {
    match (actual, expected) {
        (Ty::Error, _) | (_, Ty::Error) => true,
        (Ty::Never, _) => true,
        (Ty::Param(_), _) | (_, Ty::Param(_)) => true,
        (a, b) if a == b => true,
        // Option compatibility.
        (Ty::Option(a), Ty::Option(b)) => types_compatible(a, b),
        // Ref compatibility (&T ↔ &mut T).
        (
            Ty::Ref {
                inner: a,
                mutable: _,
            },
            Ty::Ref {
                inner: b,
                mutable: _,
            },
        ) => types_compatible(a, b),
        _ => false,
    }
}

/// Wrap a type in `&T` or `&mut T`.
fn ref_ty(inner: Ty, mutable: bool) -> Ty {
    Ty::Ref {
        inner: Box::new(inner),
        mutable,
    }
}

/// All primitive numeric type names.
const NUMERIC_TYPE_NAMES: &[&str] = &[
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "isize", "f32", "f64",
];

fn is_float_type_name(name: &str) -> bool {
    matches!(name, "f32" | "f64")
}

fn is_integer_type_name(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize"
    )
}

/// The expected type to propagate into an arithmetic operator's operands.
///
/// Arithmetic (`+ - * / %`) preserves the numeric type, so the expected result
/// type flows into both operands. Comparison / logical operators produce
/// `bool` regardless of operand type, so no expected type propagates.
fn arith_operand_expected<'a>(op: &BinaryOp, expected: Option<&'a Ty>) -> Option<&'a Ty> {
    match op {
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => expected,
        _ => None,
    }
}

impl TypeChecker {
    /// Like [`types_compatible`] but with access to `DefMap` for numeric
    /// type name comparison.
    fn types_compatible_dm(&self, actual: &Ty, expected: &Ty) -> bool {
        if types_compatible(actual, expected) {
            return true;
        }
        // Numeric interchange: both are Named and both are numeric types.
        let dm = &self.def_map;
        if let (Ty::Named { def_id: a, .. }, Ty::Named { def_id: b, .. }) = (actual, expected)
            && let (Some(da), Some(db)) = (dm.get(*a), dm.get(*b))
        {
            let numeric_names = [
                "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize", "f32",
                "f64",
            ];
            if numeric_names.contains(&da.name.as_str())
                && numeric_names.contains(&db.name.as_str())
            {
                return true;
            }
        }
        false
    }
}

fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Literal(lit) => match lit {
            Literal::Int(i) => i.span,
            Literal::Float(f) => f.span,
            Literal::Bool { span, .. } => *span,
            Literal::Str { span, .. } => *span,
            Literal::FStr { span, .. } => *span,
            Literal::Char { span, .. } => *span,
        },
        Expr::Assign { span, .. }
        | Expr::Range { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Cast { span, .. }
        | Expr::Postfix { span, .. } => *span,
        Expr::If(if_expr) => if_expr.span,
        Expr::Match(m) => m.span,
        Expr::Block(b) => b.span,
        Expr::Loop(b) => b.span,
        Expr::PathCall(pc) => pc.span,
        Expr::Paren(p) => match &**p {
            bs_ast::expr::ParenExpr::Unit(s) => *s,
            bs_ast::expr::ParenExpr::Tuple { span, .. } => *span,
            bs_ast::expr::ParenExpr::Group { span, .. } => *span,
        },
        Expr::CollectionLit(cl) => cl.span,
        Expr::StructLit(sl) => sl.span,
        Expr::Self_(s) => *s,
    }
}
