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

use bevy_app::{App, PreUpdate};
use bevy_asset::{Asset, AssetServer, Assets, Handle};
use bevy_ecs::component::{Component, ComponentId};
use bevy_ecs::message::{Message, MessageReader};
use bevy_ecs::resource::Resource;
use bevy_ecs::system::ResMut;
use bevy_ecs::world::World;
use bevy_reflect::{FromReflect, GetTypeRegistration, PartialReflect, Reflect};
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

/// Queries a snapshot of a `ButtonInput<T>` (cloned out of the World at run
/// start): rebuilds the button value from its reflect form, runs the query
/// selected by `method`, returns whether it's set. `None` if the reflect value
/// isn't a valid `T`. `'static` — holds the cloned input, no World borrow.
pub(crate) type ButtonPollFn = Arc<dyn Fn(u32, &dyn PartialReflect) -> Option<bool> + Send + Sync>;

/// Builds a [`ButtonPollFn`] by cloning the `ButtonInput<T>` resource out of the
/// `World` (read-only). `None` if the resource is absent. Cloning is cheap (a
/// few `HashSet`s) and gives the poller a `'static` snapshot — mirrors how the
/// asset reserver captures a cloned handle provider.
type MakePollFn = Arc<dyn Fn(&World) -> Option<ButtonPollFn> + Send + Sync>;

/// Maps a script button-type *name* (e.g. `"KeyCode"`) to a factory that
/// snapshots the World's `ButtonInput<T>` into a poller. The host declares
/// bindings once via [`bind_button`](Self::bind_button); a script
/// `input.pressed(KeyCode::Space)` resolves through here (the runtime maps the
/// `KeyCode` def id to its name).
#[derive(Resource, Default)]
pub struct NativeInputRegistry {
    makers: HashMap<String, MakePollFn>,
}

impl NativeInputRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the script button-type named `name` to the native Bevy button `B`
    /// (e.g. `KeyCode`), so `input.pressed(name::Variant)` polls the World's
    /// `ButtonInput<B>` resource.
    pub fn bind_button<B>(&mut self, name: impl Into<String>)
    where
        B: Copy + Eq + std::hash::Hash + Send + Sync + FromReflect + 'static,
    {
        use bevy_input::ButtonInput;
        use bs_mir::host_method as hm;
        self.makers.insert(
            name.into(),
            Arc::new(|world: &World| {
                // Snapshot the resource so the poller is `'static` (no World borrow).
                let input = world.get_resource::<ButtonInput<B>>()?.clone();
                Some(Arc::new(move |method: u32, button: &dyn PartialReflect| {
                    let b = B::from_reflect(button)?;
                    Some(match method {
                        hm::BUTTON_PRESSED => input.pressed(b),
                        hm::BUTTON_JUST_PRESSED => input.just_pressed(b),
                        hm::BUTTON_JUST_RELEASED => input.just_released(b),
                        _ => return None,
                    })
                }) as ButtonPollFn)
            }),
        );
    }

    /// Build the poller for button type `name` by snapshotting the World, if
    /// `name` is bound and its `ButtonInput<T>` resource is present.
    pub(crate) fn make_poller(&self, name: &str, world: &World) -> Option<ButtonPollFn> {
        (self.makers.get(name)?)(world)
    }
}

/// Installs the per-frame bridge that drains a native Bevy `Messages<M>` into the
/// script's [`ScriptMessages`](crate::message::ScriptMessages) buffer under the
/// message's script `DefId` key. Monomorphized over `M`, type-erased here.
type MessageBridgeFn = Arc<dyn Fn(&mut App, u32) + Send + Sync>;

/// Maps a script message-type *name* to the closure that bridges its native
/// Bevy `Messages<M>` into the script message buffer. The host declares bindings
/// once via [`bind_message`](Self::bind_message); a script's `register message X;`
/// (where `X` is bound here) then reads real Bevy events (`KeyboardInput`,
/// `MouseMotion`, …) through the normal `reader` mechanism.
#[derive(Resource, Default)]
pub struct NativeMessageRegistry {
    bridges: HashMap<String, MessageBridgeFn>,
}

impl NativeMessageRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the script message-type named `name` to the native Bevy message `M`
    /// (e.g. `MouseMotion`), so `register message <name>;` bridges real Bevy
    /// events into the script's `reader` buffer each frame.
    pub fn bind_message<M>(&mut self, name: impl Into<String>)
    where
        M: Message + Reflect,
    {
        self.bridges.insert(
            name.into(),
            Arc::new(|app: &mut App, key: u32| {
                // Drain `Messages<M>` in `PreUpdate` (after Bevy's input systems
                // populate them) into the script buffer under this message's key.
                app.add_systems(
                    PreUpdate,
                    move |mut reader: MessageReader<M>,
                          mut script: ResMut<crate::message::ScriptMessages>| {
                        for msg in reader.read() {
                            script.write(key, msg.to_dynamic());
                        }
                    },
                );
            }),
        );
    }

    /// Whether `name` has a native message binding.
    pub fn is_bound(&self, name: &str) -> bool {
        self.bridges.contains_key(name)
    }

    /// Install the bridge for the message `name` on `app` under `key` (the
    /// message's script `DefId` bits). No-op if `name` isn't bound.
    pub fn install(&self, name: &str, app: &mut App, key: u32) {
        if let Some(bridge) = self.bridges.get(name) {
            bridge(app, key);
        }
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
