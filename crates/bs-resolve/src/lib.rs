//! Name resolution — binds [`Path`]/[`Ident`] references in the AST to their
//! declarations.
//!
//! # Namespaces
//!
//! BevyScript uses two namespaces (mirrors Rust, minus the macro namespace):
//!
//! - **Type namespace**: `value`, `component`, `resource`, `message`, `enum`,
//!   `trait`, enum variants (as type-path segments), `schedule label`,
//!   `system set`.
//! - **Value namespace**: `fn`, `system`, enum variant constructors, tuple/unit
//!   struct constructors, `let` bindings, `for`/`match`/`if let` bindings,
//!   function parameters, system parameter bindings, associated functions.
//!
//! A `component Foo(f32)` declaration produces:
//! - `Foo` in the type namespace (the type),
//! - `Foo` in the value namespace as a constructor (`CtorKind::Fn`).
//!
//! A `component Foo { x: f32 }` produces only the type namespace def — no
//! value-namespace constructor (use `Foo { x: ... }` struct-literal syntax).
//!
//! # Pattern disambiguation
//!
//! A bare `path` pattern (`match e { Foo => ... }`) is ambiguous: variant or
//! binding? Resolution tries the value namespace first:
//! 1. If it resolves to a unit constructor (`CtorKind::Const`) → unit pattern.
//! 2. If it resolves to a tuple constructor (`CtorKind::Fn`) → error (needs
//!    `Foo(...)` syntax).
//! 3. If no resolution → it's a new binding.
//!
//! Multi-segment paths (`Faction::Player`) must resolve to a variant — never
//! a binding.

pub mod builtins;
pub mod def;
pub mod error;
pub mod loader;
pub mod resolver;
pub mod scope;

pub use builtins::{Builtins, VariantShape};
pub use def::{
    CtorKind, CtorOf, Def, DefId, DefKind, DefMap, ModuleId, ModuleScope, Namespace,
    PathResolution, StructKind,
};
pub use error::{ResolveError, ResolveResult, SpannedError};
pub use loader::{LoadedModule, flatten, load, load_from_source, load_from_sources, load_std};
pub use resolver::{Resolution, ResolvedModule, Resolver};
pub use scope::{Local, LocalId, Scope, ScopeChain, ScopeId};
