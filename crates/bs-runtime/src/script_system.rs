//! `ScriptSystem` — a compiled BevyScript system wrapped as a Bevy [`System`].
//!
//! Holds the compiled chunk, the static access signature, and the component
//! registry. Its `System` impl:
//! - `initialize` builds the [`FilteredAccessSet`] (for the scheduler) and the
//!   per-query [`QueryPlan`]s,
//! - `run_unsafe` drives each parameter from the `UnsafeWorldCell` (copy-in),
//!   runs the VM chunk, and applies mutations back (copy-out),
//!
//! so `app.add_systems(Update, script_system)` schedules it like a native one.

use bevy_ecs::change_detection::{CheckChangeTicks, Tick};
use bevy_ecs::query::FilteredAccessSet;
use bevy_ecs::system::{RunSystemError, System, SystemStateFlags};
use bevy_ecs::world::unsafe_world_cell::UnsafeWorldCell;
use bevy_ecs::world::{DeferredWorld, World};
use bevy_utils::prelude::DebugName;
use bs_types::{ParamAccessKind, SystemAccessSig};
use bs_vm::{Chunk, IntrinsicRegistry, Vm};

use crate::access::build_access_set;
use crate::driver::{
    QueryPlan, apply_resource_from_arena, build_query_plan, extract_scalar_params, read_query_rows,
    write_query_rows,
};
use crate::host::HostArena;
use crate::world_bridge::ComponentRegistry;

/// A compiled script system, runnable by the Bevy scheduler.
pub struct ScriptSystem {
    name: String,
    /// The system's compiled chunk plus any callee chunks it references.
    chunks: Vec<Chunk>,
    sig: SystemAccessSig,
    registry: ComponentRegistry,
    intrinsics: IntrinsicRegistry,
    import_keys: Vec<(String, String)>,
    /// Built in `initialize`: one query plan per query parameter.
    query_plans: Vec<QueryPlan>,
    /// Deferred `Commands` collected during `run_unsafe`, applied in
    /// `apply_deferred` (spawn / entity+insert / despawn).
    pending_commands: Vec<crate::host::PendingEntity>,
    /// Messages written during `run_unsafe`, flushed to the shared buffer in
    /// `apply_deferred`: `(message key, value)`.
    pending_messages: Vec<(u32, Box<dyn bevy_reflect::PartialReflect>)>,
    /// Per-`reader` cursor: message key → last-seen sequence. Persists across
    /// frames (the `ScriptSystem` is owned by the schedule), so each reader only
    /// sees messages written since it last read — mirroring Bevy's cursor.
    reader_cursors: std::collections::HashMap<u32, usize>,
    /// Type def id → script name for every declared struct/enum, so run-time
    /// host methods can resolve their def-id key against the native registries:
    /// `assets.load`/`assets.add` (struct keys → `NativeAssetRegistry`) and
    /// `input.pressed` (enum keys → `NativeInputRegistry`).
    type_key_names: std::collections::HashMap<u32, String>,
    /// Assets added via `assets.add` during `run_unsafe`, inserted into their
    /// collections in `apply_deferred` (when `&mut World` is available).
    pending_asset_inserts: Vec<crate::host::PendingAssetInsert>,
    last_run: Tick,
}

impl ScriptSystem {
    /// Create a script system from a compiled chunk set and its signature.
    ///
    /// `chunks[0]` is the system's entry chunk. `import_keys` are the intrinsic
    /// `(type, method)` pairs the compiler assigned import indices to.
    pub fn new(
        name: impl Into<String>,
        chunks: Vec<Chunk>,
        sig: SystemAccessSig,
        registry: ComponentRegistry,
        intrinsics: IntrinsicRegistry,
        import_keys: Vec<(String, String)>,
    ) -> Self {
        Self {
            name: name.into(),
            chunks,
            sig,
            registry,
            intrinsics,
            import_keys,
            query_plans: Vec::new(),
            pending_commands: Vec::new(),
            pending_messages: Vec::new(),
            reader_cursors: std::collections::HashMap::new(),
            type_key_names: std::collections::HashMap::new(),
            pending_asset_inserts: Vec::new(),
            last_run: Tick::new(0),
        }
    }

    /// Record the type def id → name map used to resolve run-time host-method
    /// keys against the native registries (see [`ScriptSystem::type_key_names`]).
    pub fn set_type_key_names(&mut self, names: std::collections::HashMap<u32, String>) {
        self.type_key_names = names;
    }

    /// Load each `reader` param's buffered messages into the arena as query
    /// rows, so `for m in reader` iterates them. Reader ordinals continue the
    /// query-source numbering after the query params (declaration order).
    ///
    /// # Safety
    ///
    /// `world` must grant read access to the shared message buffer.
    unsafe fn load_reader_rows(&mut self, world: UnsafeWorldCell<'_>, host: &mut HostArena) {
        use bs_types::ParamAccessKind;

        // SAFETY: the message buffer is a plain resource; the caller guarantees
        // access. We only read it.
        let messages = unsafe { world.get_resource::<crate::message::ScriptMessages>() };
        let Some(messages) = messages else {
            return;
        };

        let mut query_idx = 0u16;
        for param in &self.sig.params {
            match &param.kind {
                ParamAccessKind::Query(_) => query_idx += 1,
                ParamAccessKind::Reader { ty } => {
                    // Read only messages written since this reader's cursor, then
                    // advance the cursor past all current messages (Bevy's
                    // read-new-only semantics). Each message becomes a row of
                    // one arena slot per field, so `m.field` → `QueryRowField`.
                    let key = ty.0;
                    let cursor = self.reader_cursors.get(&key).copied().unwrap_or(0);
                    let mut rows: Vec<Vec<u32>> = Vec::new();
                    for msg in messages.read_since(key, cursor) {
                        let slots = crate::message::message_field_slots(msg, host);
                        rows.push(slots);
                    }
                    self.reader_cursors.insert(key, messages.count(key));
                    host.register_message_rows(query_idx, rows);
                    query_idx += 1;
                }
                _ => {}
            }
        }
    }

    /// Build and install the arena's synchronous host-method hooks from the
    /// World's native registries, keyed by each type's def id (the key codegen
    /// emits): asset load/add (`NativeAssetRegistry`) and button-input polling
    /// (`NativeInputRegistry`). Each hook is only installed if its registry and
    /// backing resources are present; a module using neither installs nothing.
    ///
    /// # Safety
    ///
    /// `world` must grant read access to the native registries and their backing
    /// resources (`AssetServer`, `ButtonInput<T>`).
    unsafe fn install_host_method_hooks(&self, world: UnsafeWorldCell<'_>, host: &mut HostArena) {
        if self.type_key_names.is_empty() {
            return;
        }
        // SAFETY: caller guarantees access; each helper only reads the World.
        unsafe {
            self.install_asset_hooks(world, host);
            self.install_button_poll_hook(world, host);
        }
    }

    /// Install the `assets.load` loader and `assets.add` reserver hooks, if the
    /// World has an `AssetServer` + `NativeAssetRegistry`. Loaders/reservers are
    /// keyed by their source type's def id.
    ///
    /// # Safety
    ///
    /// `world` must grant read access to the `AssetServer` + `NativeAssetRegistry`.
    unsafe fn install_asset_hooks(&self, world: UnsafeWorldCell<'_>, host: &mut HostArena) {
        // SAFETY: caller guarantees access; we only read these resources.
        let (Some(server), Some(assets)) = (unsafe {
            (
                world.get_resource::<bevy_asset::AssetServer>(),
                world.get_resource::<crate::native::NativeAssetRegistry>(),
            )
        }) else {
            return;
        };
        // Map each asset type's def id to its cloned loader.
        let mut loaders: std::collections::HashMap<u32, crate::native::AssetLoadFn> =
            std::collections::HashMap::new();
        for (key, name) in &self.type_key_names {
            if let Some(loader) = assets.loader(name) {
                loaders.insert(*key, loader);
            }
        }
        let server = server.clone();
        host.set_asset_loader(Box::new(move |key, path| {
            let loader = loaders
                .get(&key)
                .ok_or_else(|| format!("no asset loader bound for key {key}"))?;
            Ok(loader(&server, path))
        }));

        // Build a handle reserver per source type bound for `add` (its target
        // collection must exist in the World). `assets.add` reserves through here.
        // SAFETY: caller guarantees access; `make_reserver` only reads the World.
        let world_ref = unsafe { world.world() };
        let mut reservers: std::collections::HashMap<u32, crate::native::AssetReserveFn> =
            std::collections::HashMap::new();
        for (key, name) in &self.type_key_names {
            if let Some(reserver) = assets.make_reserver(name, world_ref) {
                reservers.insert(*key, reserver);
            }
        }
        if !reservers.is_empty() {
            host.set_asset_reserver(Box::new(move |key| {
                let reserver = reservers
                    .get(&key)
                    .ok_or_else(|| format!("no asset `add` binding for key {key}"))?;
                Ok(reserver())
            }));
        }
    }

    /// Install the `input.pressed`/`just_pressed`/`just_released` poll hook, if
    /// the World has a `NativeInputRegistry`. Each bound button type's poller is
    /// built by snapshotting its `ButtonInput<T>` resource now (input state is
    /// read at run start; the snapshot makes the poller `'static`, no World
    /// borrow), keyed by the button type's def id.
    ///
    /// # Safety
    ///
    /// `world` must grant read access to the `NativeInputRegistry` + each bound
    /// `ButtonInput<T>` resource.
    unsafe fn install_button_poll_hook(&self, world: UnsafeWorldCell<'_>, host: &mut HostArena) {
        // SAFETY: caller guarantees access; `make_poller` only reads the World.
        let Some(inputs) = (unsafe { world.get_resource::<crate::native::NativeInputRegistry>() })
        else {
            return;
        };
        let world_ref = unsafe { world.world() };
        let mut pollers: std::collections::HashMap<u32, crate::native::ButtonPollFn> =
            std::collections::HashMap::new();
        for (key, name) in &self.type_key_names {
            if let Some(poller) = inputs.make_poller(name, world_ref) {
                pollers.insert(*key, poller);
            }
        }
        if !pollers.is_empty() {
            host.set_button_input_poll(Box::new(move |method, key, button| {
                let poller = pollers
                    .get(&key)
                    .ok_or_else(|| format!("no ButtonInput binding for key {key}"))?;
                poller(method, button).ok_or_else(|| {
                    "ButtonInput query: bad button value or unknown method".to_string()
                })
            }));
        }
    }

    /// Run the system body over the current arena state (params already filled).
    fn run_chunk(&self, host: HostArena, slot_values: &[u64]) -> HostArena {
        let mut vm = Vm::new(self.chunks.clone(), host);
        vm.set_imports(self.intrinsics.build_table(&self.import_keys));
        vm.push(0); // Local(0): return slot
        for v in slot_values {
            vm.push(*v);
        }
        vm.run().expect("script system chunk execution");
        vm.into_host()
    }
}

impl System for ScriptSystem {
    type In = ();
    type Out = ();

    fn name(&self) -> DebugName {
        DebugName::owned(self.name.clone())
    }

    fn flags(&self) -> SystemStateFlags {
        // Mutating a resource needs whole-world mutable access through the cell
        // (`get_resource_mut_by_id` asserts it), so such a system must run
        // exclusively. Query-only / read-resource systems run in parallel.
        let mutates_resource = self
            .sig
            .params
            .iter()
            .any(|p| matches!(&p.kind, ParamAccessKind::Resource { mutable: true, .. }));
        // A `Commands` param or a `writer` produces deferred effects applied in
        // `apply_deferred`; the DEFERRED flag makes the scheduler insert a sync
        // point so later systems (e.g. readers) see them.
        let has_deferred = self.sig.params.iter().any(|p| {
            matches!(
                &p.kind,
                ParamAccessKind::Writer { .. } | ParamAccessKind::Generic { .. }
            )
        });
        let mut flags = SystemStateFlags::empty();
        if mutates_resource {
            flags |= SystemStateFlags::EXCLUSIVE;
        }
        if has_deferred {
            flags |= SystemStateFlags::DEFERRED;
        }
        flags
    }

    unsafe fn run_unsafe(
        &mut self,
        _input: (),
        world: UnsafeWorldCell,
    ) -> Result<(), RunSystemError> {
        let mut host = HostArena::new();

        // 1. Extract scalar params (resources) into the arena.
        // SAFETY: the scheduler guarantees `world` grants this system's declared
        // access (built in `initialize`); we only touch declared resources.
        let scalars = unsafe {
            extract_scalar_params(&self.sig, world, &self.registry, &mut host)
                .expect("extract scalar params")
        };
        let slot_values = scalars.slot_values;

        // 2. Read each query's rows into the arena (registers cursor sources).
        let mut all_rows = Vec::with_capacity(self.query_plans.len());
        for plan in &mut self.query_plans {
            // SAFETY: same access guarantee; the plan's QueryState only touches
            // this system's declared components.
            let rows = unsafe { read_query_rows(plan, world, &mut host).expect("read query rows") };
            all_rows.push(rows);
        }

        // 2b. Load reader message rows into the arena. Query and reader bindings
        // share the query-source ordinal space (declaration order), so continue
        // numbering after the queries.
        // SAFETY: same access guarantee; we only read the shared message buffer.
        unsafe {
            self.load_reader_rows(world, &mut host);
        }

        // 2c. Install the synchronous host-method hooks (asset load/add, button
        // polling) from the World's native registries, so `assets.load(path)` /
        // `assets.add(v)` / `input.pressed(k)` resolve during the run.
        // SAFETY: same access guarantee; we only read the native registries and
        // their backing resources.
        unsafe {
            self.install_host_method_hooks(world, &mut host);
        }

        // 3. Run the chunk over the arena.
        host = self.run_chunk(host, &slot_values);

        // 3b. Collect deferred commands + written messages to apply after body.
        self.pending_commands = host.take_pending_commands();
        self.pending_messages = host.take_pending_messages();
        self.pending_asset_inserts = host.take_pending_asset_inserts();

        // 4. Apply query mutations back to the World.
        for (plan, rows) in self.query_plans.iter_mut().zip(&all_rows) {
            // SAFETY: same access guarantee.
            unsafe {
                write_query_rows(plan, world, &host, rows).expect("write query rows");
            }
        }

        // 5. Apply resource mutations back to the World.
        for (ty, arena_slot) in &scalars.resource_writes {
            // SAFETY: a mutable resource forces `flags() = EXCLUSIVE`, so this
            // system's cell grants whole-world mutable access here.
            unsafe {
                apply_resource_from_arena(world, *ty, &self.registry, &host, *arena_slot)
                    .expect("apply resource");
            }
        }

        Ok(())
    }

    fn apply_deferred(&mut self, world: &mut World) {
        // Insert assets built via `assets.add` this run into their collections,
        // under the handles reserved mid-run. Done first so a spawned entity's
        // handle already resolves to a populated asset.
        if !self.pending_asset_inserts.is_empty() {
            let inserts = std::mem::take(&mut self.pending_asset_inserts);
            let Some(registry) = world.remove_resource::<crate::NativeAssetRegistry>() else {
                tracing::warn!(system = %self.name, "assets.add used but no NativeAssetRegistry");
                return;
            };
            for insert in inserts {
                let Some(name) = self.type_key_names.get(&insert.source_key) else {
                    continue;
                };
                if let Err(e) = registry.insert_added(
                    name,
                    world,
                    insert.handle.as_ref(),
                    insert.value.as_ref(),
                ) {
                    tracing::warn!(system = %self.name, error = %e, "asset insert failed");
                }
            }
            world.insert_resource(registry);
        }

        // Apply deferred `Commands`: spawn new entities / insert onto existing /
        // despawn, in recorded order.
        for cmd in self.pending_commands.drain(..) {
            if let Err(e) = self.registry.apply_entity_command(world, cmd) {
                tracing::warn!(system = %self.name, error = %e, "deferred command failed");
            }
        }

        // Flush written messages into the shared buffer for readers to pick up
        // (delivered at this sync point, mirroring Bevy's message flow).
        if !self.pending_messages.is_empty() {
            let mut buffer =
                world.get_resource_or_insert_with(crate::message::ScriptMessages::default);
            for (key, value) in self.pending_messages.drain(..) {
                buffer.write(key, value);
            }
        }
    }

    fn queue_deferred(&mut self, _world: DeferredWorld) {}

    fn initialize(&mut self, world: &mut World) -> FilteredAccessSet {
        // Build one query plan per query parameter. The plan is keyed by the
        // query's ordinal among query params (not its param slot), matching the
        // `query_idx` the compiler emits in `QueryIter`.
        self.query_plans.clear();
        let mut query_idx = 0u16;
        for param in &self.sig.params {
            if let ParamAccessKind::Query(access) = &param.kind {
                let plan = build_query_plan(world, access, &self.registry, query_idx)
                    .expect("build query plan");
                self.query_plans.push(plan);
                query_idx += 1;
            }
        }
        build_access_set(&self.sig, &self.registry).expect("build access set")
    }

    fn check_change_tick(&mut self, check: CheckChangeTicks) {
        self.last_run.check_tick(check);
    }

    fn get_last_run(&self) -> Tick {
        self.last_run
    }

    fn set_last_run(&mut self, last_run: Tick) {
        self.last_run = last_run;
    }
}
