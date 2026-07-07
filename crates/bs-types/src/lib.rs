//! Type system — `Ty` representation + type checking pass.
//!
//! The type checker walks the AST and assigns a [`Ty`] to every expression,
//! statement, and binding. The results are stored in a [`TypeMap`], keyed
//! by byte offset of the AST node's span start.
//!
//! ## `Ty` vs `TypeSpec`
//!
//! [`bs_ast::r#type::TypeSpec`] is the *syntax-level* type representation —
//! what the user wrote. [`Ty`] is the *semantic* type representation —
//! resolved to `DefId`s from the [`DefMap`].
//!
//! `?T` in a `TypeSpec` becomes `Ty::Option(Box<Ty>)` here. `@T` becomes
//! `Ty::Handle(Box<Ty>)`. `Vec[f32]` becomes `Ty::Generic { def_id: VEC, args: [f32] }`.
//!
//! ## Newtype
//!
//! `struct Health(f32)` produces `Ty { def_id: HEALTH_ID, .. }`. The fact
//! that the underlying representation is `f32` is only relevant for field
//! access (`hp.value` → field `value` is `f32`). The value `Health(75.0)`
//! carries `type_id = HEALTH_ID`, not `F32_ID`.

pub mod checker;
pub mod error;
pub mod ty;

pub use checker::{
    ParamAccess, ParamAccessKind, QueryAccess, QueryFieldAccess, SystemAccessSig, TypeChecker,
    TypeMap,
};
pub use error::{TypeError, TypeResult};
pub use ty::{Ty, TyId};
