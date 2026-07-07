//! Declarative binding of script type names to native Rust components.
//!
//! A script's `#[component] struct Transform { .. }` is normally a dynamic
//! (`DynamicStruct`-backed) component. To instead back it by a *real* Rust
//! component (e.g. `bevy_transform::Transform`) so the script reads/writes the
//! actual Bevy data, the host declares the binding once via
//! [`NativeTypeRegistry::bind`]. Then `register component Transform;` in a
//! script plugin resolves to the native type automatically — the script stays
//! agnostic (it only declares the struct + `register`), and whether a type is
//! dynamic or native is a host decision.

use std::collections::HashMap;
use std::sync::Arc;

use bevy_asset::{Asset, AssetServer, Assets, Handle};
use bevy_ecs::component::{Component, ComponentId};
use bevy_ecs::resource::Resource;
use bevy_ecs::world::World;
use bevy_reflect::{FromReflect, GetTypeRegistration, PartialReflect};
use bs_resolve::{DefId, DefMap};
use bs_types::TypeMap;

use crate::world_bridge::ComponentRegistry;

/// Loads an asset of a fixed (monomorphized) type from a path via the
/// `AssetServer`, returning the produced `Handle<A>` as a reflect value.
/// `Arc`-wrapped so the run-time asset hook can clone it out of the resource.
pub(crate) type AssetLoadFn =
    Arc<dyn Fn(&AssetServer, &str) -> Box<dyn PartialReflect> + Send + Sync>;

/// A reserver that produces a fresh (unpopulated) `Handle<A>` for asset type
/// `A`, closed over a cloned handle provider so it needs no `World` access.
/// Returns the handle as a reflect value (the script stores it opaquely).
pub(crate) type AssetReserveFn = Arc<dyn Fn() -> Box<dyn PartialReflect> + Send + Sync>;

/// Builds an [`AssetReserveFn`] for a bound source type by reading its target
/// `Assets<A>` collection from the `World` (read-only) and cloning its handle
/// provider. `None` if the collection isn't present.
type MakeReserveFn = Arc<dyn Fn(&World) -> Option<AssetReserveFn> + Send + Sync>;

/// Inserts a freshly built asset value into its `Assets<A>` collection under a
/// previously reserved handle: downcasts `handle` to `Handle<A>`, rebuilds the
/// source value from `value`, converts it into `A`, and inserts.
type AssetInsertFn = Arc<
    dyn Fn(&mut World, &dyn PartialReflect, &dyn PartialReflect) -> Result<(), String>
        + Send
        + Sync,
>;

/// The two closures backing `assets.add` for one bound source type: reserve a
/// handle now (during the run), insert the built value later (`apply_deferred`).
struct AssetAdder {
    make_reserve: MakeReserveFn,
    insert: AssetInsertFn,
}

/// Maps a script asset-type *name* to a loader that produces a typed `Handle<A>`
/// via the `AssetServer`. The host declares bindings once with
/// [`bind`](Self::bind); a script's `let h: Handle[Mesh] = assets.load("...")`
/// then resolves through here (the runtime maps the `Mesh` def id to its name).
///
/// It also maps a *source* type name (the value passed to `assets.add`, e.g.
/// `Cuboid`) to the closures that reserve + insert its produced asset (e.g. a
/// `Mesh`), registered via [`add_via`](Self::add_via).
#[derive(Resource, Default)]
pub struct NativeAssetRegistry {
    loaders: HashMap<String, AssetLoadFn>,
    adders: HashMap<String, AssetAdder>,
}

impl NativeAssetRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the script asset-type named `name` to the native asset `A`, so
    /// `assets.load(path)` producing a `Handle[<name>]` loads a real `A`.
    pub fn bind<A: Asset>(&mut self, name: impl Into<String>) {
        self.loaders.insert(
            name.into(),
            Arc::new(|server: &AssetServer, path: &str| {
                let handle: Handle<A> = server.load(path.to_string());
                Box::new(handle) as Box<dyn PartialReflect>
            }),
        );
    }

    /// Bind the script *source* type named `name` (e.g. `"Cuboid"`) to the asset
    /// `A` it converts into (e.g. `Mesh`), so `assets.add(Src { .. })` inserts a
    /// real `A` and returns a `Handle[A]`. `Src` and `A` may be the same type
    /// (an identity `add`, e.g. a material).
    pub fn add_via<Src, A>(&mut self, name: impl Into<String>)
    where
        Src: FromReflect + Into<A>,
        A: Asset,
    {
        self.adders.insert(
            name.into(),
            AssetAdder {
                make_reserve: Arc::new(|world: &World| {
                    let assets = world.get_resource::<Assets<A>>()?;
                    let provider = assets.get_handle_provider();
                    Some(Arc::new(move || {
                        let handle: Handle<A> = provider.reserve_handle().typed::<A>();
                        Box::new(handle) as Box<dyn PartialReflect>
                    }) as AssetReserveFn)
                }),
                insert: Arc::new(
                    |world: &mut World, handle: &dyn PartialReflect, value: &dyn PartialReflect| {
                        let handle = <Handle<A>>::from_reflect(handle)
                            .ok_or_else(|| "asset handle has the wrong type".to_string())?;
                        let src = Src::from_reflect(value)
                            .ok_or_else(|| "asset value has the wrong type".to_string())?;
                        let asset: A = src.into();
                        world
                            .resource_mut::<Assets<A>>()
                            .insert(handle.id(), asset)
                            .map_err(|e| format!("asset insert failed: {e}"))
                    },
                ),
            },
        );
    }

    /// The loader bound to `name`, if any (a cloneable `Arc`).
    pub(crate) fn loader(&self, name: &str) -> Option<AssetLoadFn> {
        self.loaders.get(name).cloned()
    }

    /// Build the handle reserver for the source type `name` from the `World`, if
    /// `name` is bound for `add` and its target collection is present.
    pub(crate) fn make_reserver(&self, name: &str, world: &World) -> Option<AssetReserveFn> {
        (self.adders.get(name)?.make_reserve)(world)
    }

    /// Insert a built asset `value` under a reserved `handle` for source type
    /// `name`.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `name` isn't bound for `add`, the handle/value types
    /// don't match, or the underlying insert fails.
    pub(crate) fn insert_added(
        &self,
        name: &str,
        world: &mut World,
        handle: &dyn PartialReflect,
        value: &dyn PartialReflect,
    ) -> Result<(), String> {
        let adder = self
            .adders
            .get(name)
            .ok_or_else(|| format!("no `add` binding for source type `{name}`"))?;
        (adder.insert)(world, handle, value)
    }
}

/// A type-erased native-component registration: given the script `DefId` and
/// the compile tables, register the bound Rust type `T` on the `ComponentRegistry`.
type RegisterFn = Box<
    dyn Fn(
            &mut ComponentRegistry,
            &mut World,
            DefId,
            &TypeMap,
            &DefMap,
        ) -> Result<ComponentId, String>
        + Send
        + Sync,
>;

/// A type-erased native-resource registration: register the bound Rust resource
/// `R` on the `ComponentRegistry` under the script `DefId`.
type RegisterResourceFn = Box<
    dyn Fn(&mut ComponentRegistry, &mut World, DefId) -> Result<ComponentId, String> + Send + Sync,
>;

/// Maps a script type *name* to a native-component registration closure.
///
/// Inserted into the `App` as a resource before adding script plugins; a
/// [`ScriptPlugin`](crate::ScriptPlugin) consults it when handling
/// `register component X;` and, if `X` is bound here, registers the native type
/// instead of a dynamic one.
#[derive(Resource, Default)]
pub struct NativeTypeRegistry {
    bindings: HashMap<String, RegisterFn>,
    resource_bindings: HashMap<String, RegisterResourceFn>,
}

impl NativeTypeRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the script type named `name` to the native Rust component `T`.
    /// A later `register component <name>;` registers `T` (reached via
    /// reflection) rather than a dynamic component.
    pub fn bind<T>(&mut self, name: impl Into<String>)
    where
        T: Component + GetTypeRegistration,
    {
        self.bindings.insert(
            name.into(),
            Box::new(|registry, world, def_id, type_map, def_map| {
                registry.register_typed_component::<T>(world, def_id, type_map, def_map)
            }),
        );
    }

    /// Bind the script type named `name` to the native Rust resource `R`, so a
    /// `register resource <name>;` registers `R` (reached via reflection) rather
    /// than a dynamic resource.
    pub fn bind_resource<R>(&mut self, name: impl Into<String>)
    where
        R: bevy_ecs::resource::Resource + GetTypeRegistration,
    {
        self.resource_bindings.insert(
            name.into(),
            Box::new(|registry, world, def_id| {
                registry.register_typed_resource::<R>(world, def_id)
            }),
        );
    }

    /// Whether `name` has a native component binding.
    pub fn is_bound(&self, name: &str) -> bool {
        self.bindings.contains_key(name)
    }

    /// Register the native resource bound to `name`, if any. `None` → fall back
    /// to a dynamic resource.
    ///
    /// # Errors
    ///
    /// `Some(Err(..))` if the bound resource type's registration fails.
    pub fn register_resource_binding(
        &self,
        name: &str,
        registry: &mut ComponentRegistry,
        world: &mut World,
        def_id: DefId,
    ) -> Option<Result<ComponentId, String>> {
        let f = self.resource_bindings.get(name)?;
        Some(f(registry, world, def_id))
    }

    /// Register the native type bound to `name` on `registry`, if any.
    ///
    /// Returns `None` if `name` is not bound (the caller falls back to dynamic
    /// registration).
    ///
    /// # Errors
    ///
    /// Returns `Some(Err(..))` if the bound type's registration fails (e.g. it
    /// lacks `ReflectFromPtr`).
    pub fn register(
        &self,
        name: &str,
        registry: &mut ComponentRegistry,
        world: &mut World,
        def_id: DefId,
        type_map: &TypeMap,
        def_map: &DefMap,
    ) -> Option<Result<ComponentId, String>> {
        let f = self.bindings.get(name)?;
        Some(f(registry, world, def_id, type_map, def_map))
    }
}
