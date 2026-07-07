//! `Ty` — the semantic type representation.
//!
//! A `Ty` is the type checker's representation of a type. It's resolved to
//! `DefId`s from the [`DefMap`], unlike [`TypeSpec`] which is raw syntax.

use std::collections::HashMap;

use bs_resolve::{DefId, DefMap, Namespace};

/// A semantic type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ty {
    /// A named type — `f32`, `Health`, `Entity`, `Vec3`, etc.
    ///
    /// For `Vec[T]`, `def_id` is `Vec` and `args` is `[T]`.
    /// For `Health(f32)`, `def_id` is `Health` and `args` is empty — the
    /// underlying `f32` is only visible via field access.
    Named { def_id: DefId, args: Vec<Ty> },
    /// A generic type parameter reference — `S` in `impl[S] Vec[S]`.
    /// During monomorphization (future), these get substituted with
    /// concrete types. For now they're treated as compatible with anything.
    Param(String),
    /// `Option<T>` — desugared from `?T`.
    Option(Box<Ty>),
    /// `()` — unit type.
    Unit,
    /// `!` — the never type. The type of expressions that never return a
    /// value (`return`, `break` without value, `loop {}`, `continue`).
    /// Can coerce to any type.
    Never,
    /// `&T` / `&mut T` — references. Used for both script-side borrows
    /// and Host-side references (the runtime representation differs, but
    /// the type is the same).
    Ref { inner: Box<Ty>, mutable: bool },
    /// `Handle<T>` — desugared from `~T`.
    Handle(Box<Ty>),
    /// `impl Iterator[i32]` — an existential interface type.
    /// `def_id` identifies the interface, `args` are the type arguments
    /// (e.g. `[i32]` for `Iterator[i32]`). A value of this type can call
    /// any method declared on the interface.
    Interface { def_id: DefId, args: Vec<Ty> },
    /// A tuple type `(T, U, V)`.
    Tuple(Vec<Ty>),
    /// `[T; N]` — a fixed-size array. `N` is a compile-time constant
    /// (evaluated from the source-level length expression during
    /// `typespec_to_ty`).
    Array { elem: Box<Ty>, len: u64 },
    /// A query iteration row — the structured object yielded by `for p in query`.
    ///
    /// Fields are named after the query's declared fields, in declaration
    /// order, with each field's access type (`&T` / `&mut T` / `Option<&T>` /
    /// `Entity`). Purely structural (no `DefId`); exists only inside system
    /// bodies. See spec §3.3.
    QueryRow(Vec<(String, Ty)>),
    /// Type error — used as a placeholder when type checking fails, to
    /// avoid cascading errors.
    Error,
}

impl Ty {
    /// Create a simple named type with no generic args.
    pub fn named(def_id: DefId) -> Self {
        Ty::Named {
            def_id,
            args: Vec::new(),
        }
    }

    /// The type's name, for diagnostics.
    pub fn display(&self, def_map: &DefMap) -> String {
        match self {
            Ty::Named { def_id, args } => {
                let name = def_map
                    .get(*def_id)
                    .map(|d| d.name.as_str())
                    .unwrap_or("<unknown>");
                if args.is_empty() {
                    name.to_string()
                } else {
                    let args_str = args
                        .iter()
                        .map(|t| t.display(def_map))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{name}[{args_str}]")
                }
            }
            Ty::Param(name) => name.clone(),
            Ty::Option(inner) => format!("?{}", inner.display(def_map)),
            Ty::Handle(inner) => format!("~{}", inner.display(def_map)),
            Ty::Unit => "()".to_string(),
            Ty::Ref { inner, mutable } => {
                if *mutable {
                    format!("&mut {}", inner.display(def_map))
                } else {
                    format!("&{}", inner.display(def_map))
                }
            }
            Ty::Tuple(elems) => {
                let elems_str = elems
                    .iter()
                    .map(|t| t.display(def_map))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({elems_str})")
            }
            Ty::Array { elem, len } => {
                format!("[{}; {len}]", elem.display(def_map))
            }
            Ty::QueryRow(fields) => {
                let fields_str = fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", t.display(def_map)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("query row {{ {fields_str} }}")
            }
            Ty::Error => "<type error>".to_string(),
            Ty::Never => "!".to_string(),
            Ty::Interface { def_id, args } => {
                let name = def_map
                    .get(*def_id)
                    .map(|d| d.name.as_str())
                    .unwrap_or("<unknown>");
                if args.is_empty() {
                    format!("impl {name}")
                } else {
                    let args_str = args
                        .iter()
                        .map(|t| t.display(def_map))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("impl {name}[{args_str}]")
                }
            }
        }
    }

    /// Is this a primitive numeric type (i8..i64, u8..u64, f32, f64)?
    pub fn is_numeric(&self, def_map: &DefMap) -> bool {
        matches!(self, Ty::Named { def_id, .. } if is_numeric_type(def_map, *def_id))
    }

    /// Is this `Ty::Never`? — the type of diverging expressions.
    pub fn is_never(&self) -> bool {
        matches!(self, Ty::Never)
    }

    /// Is this type `Copy`?
    ///
    /// Copy types can be duplicated without moving — `let y = x` copies instead of moves.
    ///
    /// # Copy rules
    ///
    /// - `Unit` → Copy
    /// - `Ref` → Copy (references are lightweight pointers)
    /// - `Handle` → Copy (handles are integer IDs)
    /// - `Tuple` → Copy if all elements are Copy
    /// - `Named` → Copy if it's a primitive type (i32, f32, bool, char, Entity, Vec3, etc.)
    /// - `Option` → not Copy (owns the inner value)
    /// - `Error`/`Unknown` → Copy (conservative default to avoid cascading errors)
    /// - `Never` → Copy (can coerce to any type, including Copy types)
    pub fn is_copy(&self, def_map: &DefMap) -> bool {
        match self {
            Ty::Unit | Ty::Error | Ty::Never => true,
            Ty::Param(_) => true,
            Ty::Ref { .. } => true,
            Ty::Handle(_) => true,
            Ty::Option(_) => false,
            Ty::Tuple(elems) => elems.iter().all(|t| t.is_copy(def_map)),
            Ty::Array { elem, .. } => elem.is_copy(def_map),
            Ty::Named { def_id, .. } => is_copy_type(def_map, *def_id),
            Ty::Interface { .. } => false,
            // A row is a bundle of refs / Entity — Copy (it's a lightweight view).
            Ty::QueryRow(_) => true,
        }
    }

    /// Substitute type parameters with concrete types.
    ///
    /// Given a mapping from parameter names to actual types (e.g. `T → i32`),
    /// replace all `Ty::Param("T")` occurrences in this type with `i32`.
    /// Used when calling a generic method: the method signature has
    /// `Ty::Param` placeholders, and the receiver's type args provide
    /// the concrete substitutions.
    pub fn substitute_params(&self, substitutions: &HashMap<String, Ty>) -> Ty {
        match self {
            Ty::Param(name) => substitutions
                .get(name)
                .cloned()
                .unwrap_or_else(|| self.clone()),
            Ty::Named { def_id, args } => Ty::Named {
                def_id: *def_id,
                args: args
                    .iter()
                    .map(|a| a.substitute_params(substitutions))
                    .collect(),
            },
            Ty::Option(inner) => Ty::Option(Box::new(inner.substitute_params(substitutions))),
            Ty::Ref { inner, mutable } => Ty::Ref {
                inner: Box::new(inner.substitute_params(substitutions)),
                mutable: *mutable,
            },
            Ty::Handle(inner) => Ty::Handle(Box::new(inner.substitute_params(substitutions))),
            Ty::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|t| t.substitute_params(substitutions))
                    .collect(),
            ),
            Ty::Array { elem, len } => Ty::Array {
                elem: Box::new(elem.substitute_params(substitutions)),
                len: *len,
            },
            Ty::Unit | Ty::Error | Ty::Never => self.clone(),
            Ty::Interface { def_id, args } => Ty::Interface {
                def_id: *def_id,
                args: args
                    .iter()
                    .map(|a| a.substitute_params(substitutions))
                    .collect(),
            },
            Ty::QueryRow(fields) => Ty::QueryRow(
                fields
                    .iter()
                    .map(|(n, t)| (n.clone(), t.substitute_params(substitutions)))
                    .collect(),
            ),
        }
    }
}

/// Check if a DefId refers to a Copy type (primitive or known Copy type).
fn is_copy_type(def_map: &DefMap, id: DefId) -> bool {
    let Some(def) = def_map.get(id) else {
        return true; // unknown → conservative Copy
    };
    matches!(
        def.name.as_str(),
        "i8" | "i16"
            | "i32"
            | "i64"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "char"
            | "Entity"
            | "Vec2"
            | "Vec3"
            | "Vec4"
            | "Quat"
            | "Mat2"
            | "Mat3"
            | "Mat4"
    )
}

/// A compact runtime type id — assigned during type checking.
///
/// This is the id that gets embedded into bytecode and carried by runtime
/// `Value`s. It's an index into the type table built by the type checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TyId(pub u32);

/// Convert a [`bs_ast::r#type::TypeSpec`] to a [`Ty`] by resolving names
/// against the [`DefMap`].
pub fn typespec_to_ty(spec: &bs_ast::r#type::TypeSpec, def_map: &DefMap) -> Ty {
    typespec_to_ty_with_self(spec, def_map, None)
}

/// Like [`typespec_to_ty`] but with an optional `Self` type.
///
/// When `self_def_id` is `Some(id)`, the name `Self` (a single-segment path
/// `Self`) resolves to `Ty::Named { def_id: id }`. This is used inside
/// `impl` blocks where `Self` refers to the impl's target type.
pub fn typespec_to_ty_with_self(
    spec: &bs_ast::r#type::TypeSpec,
    def_map: &DefMap,
    self_def_id: Option<DefId>,
) -> Ty {
    typespec_to_ty_with_self_and_params(spec, def_map, self_def_id, &[])
}

/// Like [`typespec_to_ty_with_self`] but also resolves generic type
/// parameters. When a single-segment path matches a name in `type_params`,
/// it becomes `Ty::Param(name)` instead of `Ty::Error`.
pub fn typespec_to_ty_with_self_and_params(
    spec: &bs_ast::r#type::TypeSpec,
    def_map: &DefMap,
    self_def_id: Option<DefId>,
    type_params: &[String],
) -> Ty {
    typespec_to_ty_in(
        spec,
        def_map,
        DefMap::root_module(),
        self_def_id,
        type_params,
    )
}

/// Like [`typespec_to_ty_with_self_and_params`] but resolves names starting from
/// `start_module` (with parent-walk on the first path segment), so a type
/// reference inside a sub-module resolves against that module's scope.
pub fn typespec_to_ty_in(
    spec: &bs_ast::r#type::TypeSpec,
    def_map: &DefMap,
    start_module: bs_resolve::ModuleId,
    self_def_id: Option<DefId>,
    type_params: &[String],
) -> Ty {
    let mut ty = type_base_to_ty_in(&spec.base, def_map, start_module, self_def_id, type_params);
    // Apply modifiers in reverse order (rightmost is innermost).
    for modifier in spec.modifiers.iter().rev() {
        ty = match modifier {
            bs_ast::r#type::TypePrefix::Option => Ty::Option(Box::new(ty)),
            bs_ast::r#type::TypePrefix::Handle => Ty::Handle(Box::new(ty)),
            bs_ast::r#type::TypePrefix::Ref => Ty::Ref {
                inner: Box::new(ty),
                mutable: false,
            },
            bs_ast::r#type::TypePrefix::RefMut => Ty::Ref {
                inner: Box::new(ty),
                mutable: true,
            },
        };
    }
    ty
}

pub fn type_base_to_ty(base: &bs_ast::r#type::TypeBase, def_map: &DefMap) -> Ty {
    type_base_to_ty_with_self(base, def_map, None)
}

pub fn type_base_to_ty_with_self(
    base: &bs_ast::r#type::TypeBase,
    def_map: &DefMap,
    self_def_id: Option<DefId>,
) -> Ty {
    type_base_to_ty_with_self_and_params(base, def_map, self_def_id, &[])
}

pub fn type_base_to_ty_with_self_and_params(
    base: &bs_ast::r#type::TypeBase,
    def_map: &DefMap,
    self_def_id: Option<DefId>,
    type_params: &[String],
) -> Ty {
    type_base_to_ty_in(
        base,
        def_map,
        DefMap::root_module(),
        self_def_id,
        type_params,
    )
}

/// Like [`type_base_to_ty_with_self_and_params`] but resolves names from
/// `start_module` (with parent-walk on the first path segment).
pub fn type_base_to_ty_in(
    base: &bs_ast::r#type::TypeBase,
    def_map: &DefMap,
    start_module: bs_resolve::ModuleId,
    self_def_id: Option<DefId>,
    type_params: &[String],
) -> Ty {
    use bs_ast::r#type::TypeBase;

    let recurse = |spec: &bs_ast::r#type::TypeSpec| {
        typespec_to_ty_in(spec, def_map, start_module, self_def_id, type_params)
    };

    match base {
        TypeBase::Path { path, args } => {
            // Check for `Self` — single-segment path named "Self".
            if path.segments.len() == 1 && path.segments[0].name == "Self" {
                if let Some(id) = self_def_id {
                    let ty_args: Vec<Ty> = args.iter().map(&recurse).collect();
                    return Ty::Named {
                        def_id: id,
                        args: ty_args,
                    };
                }
                // `Self` outside an impl context — can't resolve.
                return Ty::Error;
            }

            // Check for a type parameter reference.
            if path.segments.len() == 1 && type_params.contains(&path.segments[0].name) {
                return Ty::Param(path.segments[0].name.clone());
            }

            // Resolve the path in the type namespace, from the current module.
            let def_id = def_map
                .resolve_path_from(Namespace::Type, path, start_module)
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => id,
                });

            match def_id {
                Some(id) => {
                    let ty_args: Vec<Ty> = args.iter().map(&recurse).collect();
                    Ty::Named {
                        def_id: id,
                        args: ty_args,
                    }
                }
                None => Ty::Error,
            }
        }
        TypeBase::Unit(_) => Ty::Unit,
        TypeBase::Impl(inner, _) => {
            // `impl Iterator[i32]` → Ty::Interface { def_id, args }
            // The inner TypeBase is always a Path referencing an interface.
            if let TypeBase::Path { path, args } = inner.as_ref() {
                let def_id = def_map
                    .resolve_path_from(Namespace::Type, path, start_module)
                    .map(|r| match r {
                        bs_resolve::PathResolution::Resolved(id) => id,
                    });
                match def_id {
                    Some(id) => {
                        let ty_args: Vec<Ty> = args.iter().map(&recurse).collect();
                        Ty::Interface {
                            def_id: id,
                            args: ty_args,
                        }
                    }
                    None => Ty::Error,
                }
            } else {
                // Nested impl inside impl — not supported.
                Ty::Error
            }
        }
        TypeBase::Tuple { elems, .. } => Ty::Tuple(elems.iter().map(&recurse).collect()),
        TypeBase::Array { elem, len, .. } => {
            let elem_ty = recurse(elem.as_ref());
            match eval_const_len(len) {
                Some(n) => Ty::Array {
                    elem: Box::new(elem_ty),
                    len: n,
                },
                None => Ty::Error,
            }
        }
    }
}

/// Evaluate a compile-time constant length expression to a `u64`.
///
/// Only integer literals are supported for now. More complex const
/// expressions (e.g. `2 * 3`) will be added when const eval is implemented.
fn eval_const_len(expr: &bs_ast::expr::Expr) -> Option<u64> {
    use bs_ast::expr::Expr;
    use bs_ast::literal::Literal;
    match expr {
        Expr::Literal(Literal::Int(int_lit)) => {
            // The value is stored as u128; validate it fits in u64.
            int_lit.value.try_into().ok()
        }
        _ => None,
    }
}

/// Check if a DefId refers to a numeric primitive.
fn is_numeric_type(def_map: &DefMap, id: DefId) -> bool {
    let Some(def) = def_map.get(id) else {
        return false;
    };
    matches!(
        def.name.as_str(),
        "i8" | "i16"
            | "i32"
            | "i64"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "f32"
            | "f64"
    )
}
