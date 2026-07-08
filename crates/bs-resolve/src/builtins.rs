//! Built-in definitions — types and constructors that BevyScript implicitly
//! provides, independent of user source code.
//!
//! Builtins are injected into the resolver's [`DefMap`] before user code is
//! collected. This module provides a [`Builtins`] builder so that:
//!
//! - The core prelude (`Option`/`Some`/`None`) is always registered.
//! - A future standard library crate can register additional types (e.g.
//!   `String`, `Vec`, `Map`, `Duration`).
//! - The Bevy host adapter can register Bevy-specific types (e.g. `Entity`,
//!   `Commands`, `Query`, `Handle`).
//!
//! `?T` syntax sugar desugars to `Option<T>` at the type-checking pass; the
//! resolver only needs `Option`/`Some`/`None` to be in the symbol table so
//! that `match` patterns on `?` values resolve correctly.

use bs_ast::span::Span;

use crate::def::{CtorKind, CtorOf, Def, DefId, DefKind, DefMap, StructKind};

/// A set of builtin definitions to inject into the resolver's `DefMap`.
///
/// Construct via [`Builtins::new()`] (core prelude) and extend with
/// [`Builtins::add_type`] / [`Builtins::add_enum`] / etc.
#[derive(Debug, Default)]
pub struct Builtins {
    defs: Vec<Def>,
}

/// The shape of an enum variant — determines what constructor is synthesized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantShape {
    /// `Foo(a, b)` — tuple variant, gets a `CtorKind::Fn` constructor.
    Tuple,
    /// `Foo` — unit variant, gets a `CtorKind::Const` constructor.
    Unit,
    /// `Foo { x: T }` — named-field variant, no constructor (use
    /// `Foo { x: ... }` struct-literal syntax).
    Named,
}

impl Builtins {
    /// Create the core prelude — `Option` enum, primitive types, and
    /// Bevy math types.
    ///
    /// `?T` is syntactic sugar for `Option<T>`; the type checker desugars it
    /// before name resolution needs the variant constructors.
    pub fn new() -> Self {
        let mut builtins = Self::default();

        // Option / Some / None
        builtins.add_enum("Option", |_enum_id, add| {
            add.add("Some", VariantShape::Tuple);
            add.add("None", VariantShape::Unit);
        });

        // Primitive types — registered so resolver doesn't report "unresolved name"
        // when users write `x: f32` or `x: i32`.
        for name in [
            "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize", "f32", "f64",
            "bool", "char", "String",
        ] {
            builtins.add_type(name, DefKind::Struct(StructKind::Value));
        }

        // Collection types (generic — type args validated by resolve_type_spec).
        builtins.add_type("Vec", DefKind::Struct(StructKind::Value));
        builtins.add_type("Map", DefKind::Struct(StructKind::Value));

        // Bevy first-class types
        builtins.add_type("Entity", DefKind::Struct(StructKind::Value));
        // `Handle[A]` — an opaque asset handle (generic over the asset type).
        // Backed by a real `bevy_asset::Handle<A>` on native components; the
        // script only holds/passes it, never inspecting its contents.
        builtins.add_type("Handle", DefKind::Struct(StructKind::Value));
        // `SmolStr` — an opaque foreign string newtype (e.g. `KeyboardInput.text`).
        // Treated like `Handle`: the script holds it as a whole reflect value but
        // can't yet read its characters (a `.as_str()`-style accessor is future).
        builtins.add_type("SmolStr", DefKind::Struct(StructKind::Value));
        // `AssetServer` — a token system param (like `Commands`); the script only
        // calls `.load(path)` on it, which returns a `Handle[A]`.
        builtins.add_type("AssetServer", DefKind::Struct(StructKind::Value));
        // `Assets[A]` — a token system param over an asset collection; the script
        // calls `.add(value)` on it to insert a freshly built asset and get back
        // a `Handle[A]`. Like `AssetServer`, its value is never inspected.
        builtins.add_type("Assets", DefKind::Struct(StructKind::Value));
        // `ButtonInput[T]` — a token system param over Bevy's `Res<ButtonInput<T>>`
        // input state; the script polls it with `.pressed(t)` / `.just_pressed(t)`
        // / `.just_released(t)` (each returns `bool`). Value never inspected.
        builtins.add_type("ButtonInput", DefKind::Struct(StructKind::Value));
        builtins.add_type("Commands", DefKind::Struct(StructKind::Value));
        // `Commands::spawn`/`entity` return an `EntityCommands` handle for
        // chaining `.insert(..)` / `.despawn()`.
        builtins.add_type("EntityCommands", DefKind::Struct(StructKind::Value));

        // Bevy math types (Vec2/Vec3/Vec4/Quat/Mat2/Mat3/Mat4) are declared with
        // their real glam fields in std/math.bs, not as builtins.

        // Range types are declared in std/ops.bs, not as builtins.

        // Result enum
        builtins.add_enum("Result", |_enum_id, add| {
            add.add("Ok", VariantShape::Tuple);
            add.add("Err", VariantShape::Tuple);
        });

        builtins
    }

    /// Add a simple type (no constructors) — e.g. `Entity`, `String`.
    pub fn add_type(&mut self, name: &str, kind: DefKind) -> DefId {
        self.alloc(kind, name, Span::zero())
    }

    /// Add an enum with variants. The closure receives the enum's `DefId`
    /// and an `AddVariant` helper to register each variant.
    pub fn add_enum<F>(&mut self, name: &str, f: F) -> DefId
    where
        F: FnOnce(DefId, &mut AddVariant),
    {
        let enum_id = self.alloc(DefKind::Enum, name, Span::zero());
        let mut adder = AddVariant {
            builtins: self,
            enum_id,
            next_idx: 0,
        };
        f(enum_id, &mut adder);
        enum_id
    }

    /// Add a tuple/unit struct constructor — e.g. for `component Position(f32)`
    /// the host might pre-register the constructor.
    pub fn add_ctor(
        &mut self,
        of: CtorOf,
        kind: CtorKind,
        name: &str,
        variant_id: Option<DefId>,
    ) -> DefId {
        self.alloc(
            DefKind::Ctor {
                of,
                kind,
                variant_id,
            },
            name,
            Span::zero(),
        )
    }

    /// Allocate a `Def` with a placeholder id (assigned on injection).
    fn alloc(&mut self, kind: DefKind, name: &str, span: Span) -> DefId {
        let id = DefId(self.defs.len() as u32);
        self.defs.push(Def {
            id,
            kind,
            name: name.to_owned(),
            span,
        });
        id
    }

    /// Inject all builtins into a `DefMap`. Called by `Resolver::new()`.
    pub fn inject(&self, def_map: &mut DefMap) {
        for def in &self.defs {
            def_map.insert(def.clone());
        }
    }
}

/// Helper passed to the `add_enum` closure to register variants.
pub struct AddVariant<'a> {
    builtins: &'a mut Builtins,
    enum_id: DefId,
    next_idx: u32,
}

impl AddVariant<'_> {
    /// Register a variant and return its `DefId`.
    pub fn add(&mut self, name: &str, shape: VariantShape) -> DefId {
        let variant_idx = self.next_idx;
        self.next_idx += 1;
        let variant_id = self.builtins.alloc(
            DefKind::EnumVariant {
                enum_id: self.enum_id,
                variant_idx,
            },
            name,
            Span::zero(),
        );
        // Synthesize constructor for tuple/unit variants.
        let ctor_kind = match shape {
            VariantShape::Tuple => Some(CtorKind::Fn),
            VariantShape::Unit => Some(CtorKind::Const),
            VariantShape::Named => None,
        };
        if let Some(kind) = ctor_kind {
            self.builtins
                .add_ctor(CtorOf::Variant, kind, name, Some(variant_id));
        }
        variant_id
    }
}
