//! Host arena — stores Bevy reflect references for VM access.

#![allow(dead_code)]

use std::any::{Any, TypeId};

use bevy_ecs::entity::Entity;
use bevy_reflect::enums::{DynamicEnum, DynamicVariant};
use bevy_reflect::tuple::DynamicTuple;
use bevy_reflect::tuple_struct::DynamicTupleStruct;
use bevy_reflect::{PartialReflect, Reflect, ReflectMut, ReflectRef};

use bevy_reflect::structs::DynamicStruct;

use bs_vm::{EffectKind, LeafType, LinearMemory, MemFieldKind, MemLayout, PayloadSlot, StructKind};

/// A host value — the data that flows between the VM and the host.
#[derive(Debug, Clone)]
pub enum HostValue {
    F32(f32),
    F64(f64),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    Bool(bool),
    String(String),
    Entity(Entity),
    Unit,
    Host { idx: u32 },
}

enum HostEntry {
    Reflect(Box<dyn PartialReflect>),
    Free,
}

/// A re-addressable reference to a (possibly nested) leaf inside a reflect root.
///
/// It does **not** hold a Rust borrow — it holds the arena `root` slot plus a
/// `path` of field indices. Each access re-walks the path from the root, so a
/// borrow only lives for the duration of one access. See `spec/vm_design.md` §2.
#[derive(Clone)]
struct HostRef {
    root: u32,
    path: Vec<u16>,
}

/// A query iteration cursor: a list of rows plus the current position.
///
/// Each row is the set of arena slots for that entity's queried components,
/// in the query's field declaration order (excluding the entity id). This is
/// the mock data source standing in for World-backed archetype iteration —
/// the real cursor (built by the World bridge) will produce the same shape.
struct QueryCursor {
    rows: Vec<Vec<u32>>,
    /// Index of the *current* row: `None` before the first `next`, then the
    /// 0-based row index once iteration has started.
    pos: Option<usize>,
    /// Ref-table watermark captured at iteration start; each `next` truncates
    /// back to it so the previous row's `HostRef`s die (borrow scope = one row).
    watermark: u32,
}

pub struct HostArena {
    entries: Vec<HostEntry>,
    /// Ref table: a `HostRef` handle on the VM stack is a `u32` index here.
    /// Stack-disciplined — see [`HostArena::ref_mark`] / [`HostArena::ref_truncate`].
    refs: Vec<HostRef>,
    /// Active query cursors, indexed by the handle `QueryIter` pushes.
    cursors: Vec<QueryCursor>,
    /// Mock query data sources, keyed by `query_idx`: the rows each query
    /// yields. Stands in for World archetype iteration; the World bridge will
    /// replace `QueryIter`'s lookup with a real archetype scan.
    query_sources: std::collections::HashMap<u16, Vec<Vec<u32>>>,
    /// Per-query entity → row-slots map, for `query.get(entity)` random access.
    /// Keyed by `query_idx`; each entry maps a matched entity to its row's arena
    /// slots (same shape as a `query_sources` row).
    query_by_entity: std::collections::HashMap<u16, std::collections::HashMap<u64, Vec<u32>>>,
    /// Deferred `Commands` recorded during the run (spawn / entity / insert /
    /// despawn), applied after the body finishes. Indexed by `EntityCommands`
    /// handle (the index into this vec).
    pending_commands: Vec<PendingEntity>,
    /// Messages written by `writer.write(..)` during the run, flushed to the
    /// shared message buffer after the body finishes: `(message key, value)`.
    pending_messages: Vec<(u32, Box<dyn PartialReflect>)>,
    /// Loads an asset by `(asset type script key, path)`, returning the produced
    /// `Handle` as a reflect value. Injected per run by the runtime (it captures
    /// the World's `AssetServer` + a key→`TypeId` map); `None` when no asset
    /// support is wired, so `assets.load(..)` errors cleanly.
    asset_loader: Option<AssetLoader>,
    /// Reserves a fresh `Handle` for a freshly built asset by `(source type
    /// script key)`, returning it as a reflect value. Injected per run by the
    /// runtime (it captures each bound source type's handle reserver); `None`
    /// when no asset support is wired, so `assets.add(..)` errors.
    asset_reserver: Option<AssetReserver>,
    /// Polls a `ButtonInput<T>` resource: `(query method id, button-type key,
    /// button value) -> pressed?`. Injected per run by the runtime (it captures
    /// the World's input resources); `None` when no input support is wired, so a
    /// `ButtonInput` query errors cleanly.
    button_input_poll: Option<ButtonInputPoll>,
    /// Assets added this run, recorded for the runtime to insert into their
    /// collections after the body finishes: `(source type key, reserved handle,
    /// built source value)`.
    pending_asset_inserts: Vec<PendingAssetInsert>,
}

/// An asset built by `assets.add` during a run, to be inserted into its
/// collection at `apply_deferred` (when `&mut World` is available). Reserving
/// the handle mid-run lets the script use it immediately (e.g. to spawn), while
/// the value insert waits for mutable World access.
pub struct PendingAssetInsert {
    /// The source type's script key (`Assets::add`'s `key` — the value's type).
    pub source_key: u32,
    /// The handle reserved for this asset (a reflect `Handle<A>`).
    pub handle: Box<dyn PartialReflect>,
    /// The freshly built source value (a reflect struct, e.g. `Cuboid`).
    pub value: Box<dyn PartialReflect>,
}

/// Loads an asset synchronously: `(asset type script key, path) -> Handle`
/// reflect value. See [`HostArena::asset_loader`].
pub type AssetLoader =
    Box<dyn Fn(u32, &str) -> Result<Box<dyn PartialReflect>, String> + Send + Sync>;

/// Reserves a fresh `Handle` synchronously by `(source type script key)`,
/// returning the reserved handle as a reflect value. See
/// [`HostArena::asset_reserver`].
pub type AssetReserver = Box<dyn Fn(u32) -> Result<Box<dyn PartialReflect>, String> + Send + Sync>;

/// Polls a `ButtonInput<T>` resource: `(query method id, button-type key, button
/// value) -> pressed?`. See [`HostArena::button_input_poll`].
pub type ButtonInputPoll =
    Box<dyn Fn(u32, u32, &dyn PartialReflect) -> Result<bool, String> + Send + Sync>;

/// A queued `Commands` entity operation, built up by `spawn`/`entity` +
/// chained `insert`/`despawn`, and applied in `apply_deferred`.
pub struct PendingEntity {
    /// The entity to operate on: `None` = spawn a new one; `Some(bits)` = an
    /// existing entity (`Entity::to_bits`).
    pub existing: Option<u64>,
    /// Components to insert: `(component script-type key, value)`. The value is
    /// a `DynamicStruct` or `DynamicTupleStruct` per the component's shape.
    pub components: Vec<(u32, Box<dyn PartialReflect>)>,
    /// Whether the entity should be despawned.
    pub despawn: bool,
}

impl HostArena {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            refs: Vec::new(),
            cursors: Vec::new(),
            query_sources: std::collections::HashMap::new(),
            query_by_entity: std::collections::HashMap::new(),
            pending_commands: Vec::new(),
            pending_messages: Vec::new(),
            asset_loader: None,
            asset_reserver: None,
            button_input_poll: None,
            pending_asset_inserts: Vec::new(),
        }
    }

    /// Install the asset-load hook for this run, so `assets.load(path)` can
    /// synchronously produce a `Handle` (see [`HostArena::asset_loader`]).
    pub fn set_asset_loader(&mut self, loader: AssetLoader) {
        self.asset_loader = Some(loader);
    }

    /// Install the button-input poll hook for this run, so `ButtonInput[T]`
    /// queries (`pressed`/`just_pressed`/`just_released`) can read the resource.
    pub fn set_button_input_poll(&mut self, poll: ButtonInputPoll) {
        self.button_input_poll = Some(poll);
    }

    /// Install the asset-reserve hook for this run, so `assets.add(value)` can
    /// synchronously reserve a `Handle` (see [`HostArena::asset_reserver`]).
    pub fn set_asset_reserver(&mut self, reserver: AssetReserver) {
        self.asset_reserver = Some(reserver);
    }

    /// Take the assets added during the run (draining them), for the runtime to
    /// insert into their collections after the body finishes.
    pub fn take_pending_asset_inserts(&mut self) -> Vec<PendingAssetInsert> {
        std::mem::take(&mut self.pending_asset_inserts)
    }

    /// Take the deferred `Commands` recorded during the run (draining them), for
    /// the caller to apply after the system body finishes.
    pub fn take_pending_commands(&mut self) -> Vec<PendingEntity> {
        std::mem::take(&mut self.pending_commands)
    }

    /// Take the messages written during the run (draining them), for the caller
    /// to flush into the shared buffer. Each is `(message key, value)`.
    pub fn take_pending_messages(&mut self) -> Vec<(u32, Box<dyn PartialReflect>)> {
        std::mem::take(&mut self.pending_messages)
    }

    /// Register a query's message rows for a `reader` param, so `for m in reader`
    /// iterates them (keyed by the reader's query-source ordinal).
    pub fn register_message_rows(&mut self, query_idx: u16, rows: Vec<Vec<u32>>) {
        self.query_sources.insert(query_idx, rows);
    }

    /// Register the rows a query yields (mock data source, keyed by `query_idx`).
    /// Each row lists the arena slots of that entity's queried components, in
    /// the query's field declaration order.
    pub fn register_query_source(&mut self, query_idx: u16, rows: Vec<Vec<u32>>) {
        self.query_sources.insert(query_idx, rows);
    }

    /// Register a query's entity → row-slots map for `query.get(entity)` random
    /// access. `entity_bits` is `Entity::to_bits`.
    pub fn register_query_entities(
        &mut self,
        query_idx: u16,
        map: std::collections::HashMap<u64, Vec<u32>>,
    ) {
        self.query_by_entity.insert(query_idx, map);
    }

    /// Current ref-table length. Exposed for tests asserting that query
    /// iteration keeps the ref table bounded (watermark truncation).
    pub fn refs_len(&self) -> usize {
        self.refs.len()
    }

    pub fn insert_reflect(&mut self, value: Box<dyn PartialReflect>) -> u32 {
        let idx = self.entries.len() as u32;
        self.entries.push(HostEntry::Reflect(value));
        idx
    }

    /// Downcast the reflect value at an arena slot to a concrete type.
    ///
    /// Returns `None` if the slot is out of range, free, or holds a different
    /// concrete type. Mainly for tests/host code that need to read a value back.
    pub fn reflect_downcast<T: Reflect>(&self, idx: u32) -> Option<&T> {
        match self.entries.get(idx as usize)? {
            HostEntry::Reflect(reflect) => reflect.try_downcast_ref::<T>(),
            HostEntry::Free => None,
        }
    }

    /// Clone the reflect value at an arena slot into an owned dynamic value.
    ///
    /// Used by the World bridge to apply a mutated arena component back into the
    /// World via `ReflectComponent::apply`. Returns `None` if the slot is out of
    /// range or free.
    pub fn reflect_dynamic(&self, idx: u32) -> Option<Box<dyn PartialReflect>> {
        match self.entries.get(idx as usize)? {
            HostEntry::Reflect(reflect) => Some(reflect.to_dynamic()),
            HostEntry::Free => None,
        }
    }

    /// Register a root `HostRef` (empty path) for an arena slot, returning its
    /// ref-table handle. This is the entry point that turns an arena slot into
    /// a stack-passable `HostRef`.
    pub fn make_root_ref(&mut self, arena_idx: u32) -> u32 {
        self.push_ref(HostRef {
            root: arena_idx,
            path: Vec::new(),
        })
    }

    /// Project a `HostRef` by one field index, returning a new ref-table handle
    /// for the child. The projection itself is not validated here; an invalid
    /// path surfaces as an error on the next leaf read/write (which walks it).
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is not a live ref-table handle.
    pub fn project(&mut self, ref_handle: u32, field: u16) -> Result<u32, String> {
        let parent = self
            .refs
            .get(ref_handle as usize)
            .ok_or_else(|| format!("invalid host ref handle {ref_handle}"))?;
        let mut path = parent.path.clone();
        path.push(field);
        let child = HostRef {
            root: parent.root,
            path,
        };
        Ok(self.push_ref(child))
    }

    /// Current ref-table length — a watermark to [`ref_truncate`](Self::ref_truncate) back to.
    pub fn ref_mark(&self) -> u32 {
        self.refs.len() as u32
    }

    /// Drop all ref-table entries registered since a [`ref_mark`](Self::ref_mark).
    ///
    /// Keeps the table bounded across loop iterations / scopes: `HostRef`
    /// handles are scope-local and must not outlive their scope.
    pub fn ref_truncate(&mut self, mark: u32) {
        self.refs.truncate(mark as usize);
    }

    fn push_ref(&mut self, r: HostRef) -> u32 {
        let handle = self.refs.len() as u32;
        self.refs.push(r);
        handle
    }

    // ===== Query iteration =====

    /// Open a cursor over query `query_idx`'s rows and return its handle.
    ///
    /// Rows come from the registered mock data source (see
    /// [`register_query_source`](Self::register_query_source)); the World bridge
    /// will build them from archetype matches instead. Backs
    /// [`Op::QueryIter`](bs_vm::op::Op::QueryIter).
    pub fn query_iter(&mut self, query_idx: u16) -> u32 {
        let rows = self
            .query_sources
            .get(&query_idx)
            .cloned()
            .unwrap_or_default();
        let handle = self.cursors.len() as u32;
        self.cursors.push(QueryCursor {
            rows,
            pos: None,
            watermark: self.refs.len() as u32,
        });
        handle
    }

    /// Advance a query cursor to the next row.
    ///
    /// Truncates the ref table back to the cursor's watermark first, so the
    /// previous row's `HostRef`s are dropped (borrow scope = one iteration).
    /// Returns `true` if a row is now current, `false` when exhausted. Backs
    /// [`Op::QueryNext`](bs_vm::op::Op::QueryNext).
    ///
    /// # Errors
    ///
    /// Returns `Err` if `cursor` is not a live cursor handle.
    pub fn query_next(&mut self, cursor: u32) -> Result<bool, String> {
        let c = self
            .cursors
            .get_mut(cursor as usize)
            .ok_or_else(|| format!("invalid query cursor {cursor}"))?;
        let watermark = c.watermark;
        let next = match c.pos {
            None => 0,
            Some(p) => p + 1,
        };
        c.pos = Some(next);
        let has_row = next < c.rows.len();
        // Drop the previous row's refs regardless of whether another follows.
        self.refs.truncate(watermark as usize);
        Ok(has_row)
    }

    /// Build a root `HostRef` for field `field` of a cursor's current row.
    /// Backs [`Op::QueryRowField`](bs_vm::op::Op::QueryRowField).
    ///
    /// # Errors
    ///
    /// Returns `Err` if `cursor` is invalid, iteration hasn't started, the row
    /// is exhausted, or `field` is out of range for the row.
    pub fn query_row_field(&mut self, cursor: u32, field: u16) -> Result<u32, String> {
        let c = self
            .cursors
            .get(cursor as usize)
            .ok_or_else(|| format!("invalid query cursor {cursor}"))?;
        let pos = c
            .pos
            .filter(|p| *p < c.rows.len())
            .ok_or_else(|| "query cursor has no current row".to_string())?;
        let arena_slot = *c.rows[pos]
            .get(field as usize)
            .ok_or_else(|| format!("query row field {field} out of range"))?;
        Ok(self.make_root_ref(arena_slot))
    }

    /// Random-access query `query_idx` by `entity` and build an `Option` value
    /// in `memory`: `Some(cursor)` (tag 0) with a one-row cursor positioned at
    /// that entity, or `None` (tag 1). Returns the `Option`'s base address.
    ///
    /// The `Option` layout matches the VM's enum: `[u32 tag][u64 payload]`, with
    /// the payload being the cursor handle for `Some`.
    ///
    /// # Errors
    ///
    /// Currently infallible (a missing query or entity yields `None`), but
    /// returns `Result` to match the host boundary.
    pub fn query_get(
        &mut self,
        memory: &mut LinearMemory,
        query_idx: u16,
        entity: u64,
    ) -> Result<u32, String> {
        const TAG_SIZE: u32 = 4;
        const PAYLOAD_SIZE: u32 = 8;
        const SOME_TAG: u32 = 0;
        const NONE_TAG: u32 = 1;

        let row = self
            .query_by_entity
            .get(&query_idx)
            .and_then(|m| m.get(&entity))
            .cloned();

        let addr = memory.alloc(TAG_SIZE + PAYLOAD_SIZE);
        match row {
            Some(slots) => {
                // A single-row cursor already positioned at row 0.
                let handle = self.cursors.len() as u32;
                self.cursors.push(QueryCursor {
                    rows: vec![slots],
                    pos: Some(0),
                    watermark: self.refs.len() as u32,
                });
                memory.store_u32(addr, SOME_TAG);
                memory.store_u64(addr + TAG_SIZE, handle as u64);
            }
            None => {
                memory.store_u32(addr, NONE_TAG);
                memory.store_u64(addr + TAG_SIZE, 0);
            }
        }
        Ok(addr)
    }

    /// Perform a structured deferred effect ([`Op::HostEffect`]): dispatch on
    /// `kind` to record a `Commands` op or a message write. Returns the effect's
    /// `u64` result — an `EntityCommands` handle for `Spawn`/`EntityRef`/
    /// `Insert`, or `0` (unit) for `Despawn`/`MsgWrite`.
    ///
    /// [`Op::HostEffect`]: bs_vm::op::Op::HostEffect
    ///
    /// # Errors
    ///
    /// Returns `Err` on a bad handle or a value that can't be read from memory.
    pub fn host_effect(
        &mut self,
        memory: &LinearMemory,
        kind: EffectKind,
        key: u32,
        args: &[u64],
        layout: &MemLayout,
    ) -> Result<u64, String> {
        match kind {
            EffectKind::Spawn => {
                let value = read_struct_from_memory(memory, &self.entries, args[0] as u32, layout)?;
                let handle = self.pending_commands.len() as u64;
                self.pending_commands.push(PendingEntity {
                    existing: None,
                    components: vec![(key, value)],
                    despawn: false,
                });
                Ok(handle)
            }
            EffectKind::EntityRef => {
                let handle = self.pending_commands.len() as u64;
                self.pending_commands.push(PendingEntity {
                    existing: Some(args[0]),
                    components: Vec::new(),
                    despawn: false,
                });
                Ok(handle)
            }
            EffectKind::Insert => {
                let handle = args[0] as usize;
                let value = read_struct_from_memory(memory, &self.entries, args[1] as u32, layout)?;
                let cmd = self
                    .pending_commands
                    .get_mut(handle)
                    .ok_or_else(|| format!("invalid EntityCommands handle {handle}"))?;
                cmd.components.push((key, value));
                Ok(handle as u64)
            }
            EffectKind::Despawn => {
                let handle = args[0] as usize;
                let cmd = self
                    .pending_commands
                    .get_mut(handle)
                    .ok_or_else(|| format!("invalid EntityCommands handle {handle}"))?;
                cmd.despawn = true;
                Ok(0)
            }
            EffectKind::MsgWrite => {
                let value = read_struct_from_memory(memory, &self.entries, args[0] as u32, layout)?;
                self.pending_messages.push((key, value));
                Ok(0)
            }
        }
    }

    /// Perform a synchronous value-returning host method. Backs
    /// [`Op::HostMethod`]. See [`bs_vm::HostAccess::host_method`].
    ///
    /// [`Op::HostMethod`]: bs_vm::op::Op::HostMethod
    ///
    /// # Errors
    ///
    /// Returns `Err` if asset support isn't wired for this run, or the load/add
    /// hook fails.
    pub fn host_method_impl(
        &mut self,
        memory: &LinearMemory,
        method: u32,
        key: u32,
        words: &[u64],
        arg_kinds: &[MemFieldKind],
    ) -> Result<u64, String> {
        use bs_mir::host_method as hm;
        match method {
            hm::ASSET_LOAD => {
                let path_val = self.decode_arg_value(memory, words, arg_kinds, 0)?;
                let path = path_val
                    .try_downcast_ref::<String>()
                    .ok_or_else(|| "assets.load path argument is not a string".to_string())?;
                let loader = self.asset_loader.as_ref().ok_or_else(|| {
                    "assets.load called but no asset support is wired".to_string()
                })?;
                let handle = loader(key, path)?;
                Ok(self.insert_reflect(handle) as u64)
            }
            hm::ASSET_ADD => {
                // Read the freshly built asset value, reserve a handle now (so the
                // script can use it immediately), and record the value for
                // insertion into its collection at `apply_deferred`.
                let value = self.decode_arg_value(memory, words, arg_kinds, 0)?;
                let reserver = self
                    .asset_reserver
                    .as_ref()
                    .ok_or_else(|| "assets.add called but no asset support is wired".to_string())?;
                let handle = reserver(key)?;
                let handle_for_slot = handle
                    .reflect_clone()
                    .map_err(|e| format!("failed to clone reserved asset handle: {e}"))?
                    .into_partial_reflect();
                self.pending_asset_inserts.push(PendingAssetInsert {
                    source_key: key,
                    handle,
                    value,
                });
                Ok(self.insert_reflect(handle_for_slot) as u64)
            }
            hm::BUTTON_PRESSED | hm::BUTTON_JUST_PRESSED | hm::BUTTON_JUST_RELEASED => {
                // Poll a `ButtonInput<T>` resource: decode the button value arg,
                // hand it (with the query kind + button-type key) to the hook that
                // captured the World's input resources this run.
                let button = self.decode_arg_value(memory, words, arg_kinds, 0)?;
                let poll = self.button_input_poll.as_ref().ok_or_else(|| {
                    "ButtonInput query called but no input support is wired".to_string()
                })?;
                let pressed = poll(method, key, button.as_ref())?;
                Ok(pressed as u64)
            }
            other => Err(format!("unknown host method id {other}")),
        }
    }

    /// Decode host-method argument `i` as a reflect value per its arg spec.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the arg is out of range or its value can't be read.
    fn decode_arg_value(
        &self,
        memory: &LinearMemory,
        words: &[u64],
        arg_kinds: &[MemFieldKind],
        i: usize,
    ) -> Result<Box<dyn PartialReflect>, String> {
        let (Some(word), Some(kind)) = (words.get(i), arg_kinds.get(i)) else {
            return Err(format!("host method argument {i} missing"));
        };
        read_value_by_kind(memory, &self.entries, *word, kind)
    }

    /// Resolve a ref-table handle to its `{root, path}`, returning the arena
    /// slot and the path to walk.
    fn resolve_ref(&self, ref_handle: u32) -> Result<&HostRef, String> {
        self.refs
            .get(ref_handle as usize)
            .ok_or_else(|| format!("invalid host ref handle {ref_handle}"))
    }

    /// Get a field from a reflect entry, returning a raw `u64`.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `idx` is out of range, the entry is not a reflect
    /// value, the field `name` does not exist, the value is neither a struct
    /// nor tuple struct, or the field's leaf type is unsupported.
    pub fn get_field_raw(&self, idx: u32, name: &str) -> Result<u64, String> {
        let entry = self
            .entries
            .get(idx as usize)
            .ok_or_else(|| format!("invalid host index {idx}"))?;
        let HostEntry::Reflect(reflect) = entry else {
            return Err(format!("host entry {idx} is not a reflect value"));
        };

        if let ReflectRef::Struct(s) = reflect.reflect_ref() {
            let field = s
                .field(name)
                .ok_or_else(|| format!("field `{name}` not found"))?;
            return reflect_to_raw(field);
        }

        if let ReflectRef::TupleStruct(ts) = reflect.reflect_ref() {
            let i: usize = name
                .parse()
                .map_err(|_| format!("invalid tuple index `{name}`"))?;
            let field = ts.field(i).ok_or_else(|| format!("field {i} not found"))?;
            return reflect_to_raw(field);
        }

        Err(format!(
            "host value does not support field access by name `{name}`"
        ))
    }

    /// Read the leaf a `HostRef` handle points at as the given [`LeafType`] —
    /// typed hot path. Walks the ref's path from its root, then a single
    /// downcast. Backs [`Op::HostReadLeaf`].
    ///
    /// [`Op::HostReadLeaf`]: bs_vm::op::Op::HostReadLeaf
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, its root slot is out of range
    /// or not a reflect value, the path can't be walked, or the leaf's concrete
    /// type does not match `ty`.
    pub fn read_leaf_raw(&self, ref_handle: u32, ty: LeafType) -> Result<u64, String> {
        let r = self.resolve_ref(ref_handle)?;
        let root = self.reflect_at(r.root)?;
        let leaf = walk(root, &r.path)?;
        read_leaf(partial_as_any(leaf)?, ty)
    }

    /// Clone the opaque reflect value a `HostRef` points at (e.g. an asset
    /// `Handle`) into a fresh arena slot, returning the slot handle. Backs
    /// [`Op::HostReadOpaque`].
    ///
    /// [`Op::HostReadOpaque`]: bs_vm::op::Op::HostReadOpaque
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid or its path can't be walked.
    pub fn read_opaque_value(&mut self, ref_handle: u32) -> Result<u32, String> {
        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at(r.root)?;
        let node = walk(root, &r.path)?;
        let cloned = node.to_dynamic();
        Ok(self.insert_reflect(cloned))
    }

    /// Clone the opaque value in arena slot `value_slot` into the reflect field
    /// a `HostRef` points at. Backs [`Op::HostWriteOpaque`].
    ///
    /// [`Op::HostWriteOpaque`]: bs_vm::op::Op::HostWriteOpaque
    ///
    /// # Errors
    ///
    /// Returns `Err` if either handle is invalid, the path can't be walked, or
    /// the reflect apply fails (type mismatch).
    pub fn write_opaque_value(&mut self, ref_handle: u32, value_slot: u32) -> Result<(), String> {
        let value = self.reflect_at(value_slot)?.to_dynamic();
        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at_mut(r.root)?;
        let node = walk_mut(root, &r.path)?;
        node.try_apply(value.as_ref())
            .map_err(|e| format!("apply opaque value: {e:?}"))
    }

    /// Write a raw `u64` into the leaf a `HostRef` handle points at as the given
    /// [`LeafType`] — typed hot path. Backs [`Op::HostWriteLeaf`].
    ///
    /// [`Op::HostWriteLeaf`]: bs_vm::op::Op::HostWriteLeaf
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, its root slot is out of range
    /// or not a reflect value, the path can't be walked, the leaf's concrete
    /// type does not match `ty`, or the value does not encode a valid value
    /// (e.g. an out-of-range `char`).
    pub fn write_leaf_raw(
        &mut self,
        ref_handle: u32,
        ty: LeafType,
        value: u64,
    ) -> Result<(), String> {
        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at_mut(r.root)?;
        let leaf = walk_mut(root, &r.path)?;
        write_leaf(partial_as_any_mut(leaf)?, ty, value)
    }

    /// Read the current variant index of the enum a `HostRef` points at.
    /// Backs [`Op::HostVariant`].
    ///
    /// [`Op::HostVariant`]: bs_vm::op::Op::HostVariant
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, the path can't be walked, or
    /// the target is not an enum.
    pub fn variant_raw(&self, ref_handle: u32) -> Result<u32, String> {
        let r = self.resolve_ref(ref_handle)?;
        let root = self.reflect_at(r.root)?;
        let node = walk(root, &r.path)?;
        let ReflectRef::Enum(e) = node.reflect_ref() else {
            return Err("host value is not an enum".to_string());
        };
        // A typed enum tracks its variant index directly. A script enum's index
        // is encoded in its variant name (see `set_unit_variant`); its stored
        // index is unreliable after a `try_apply`-driven switch, so decode the
        // name, falling back to the tracked index (fresh, un-switched values).
        if node.get_represented_type_info().is_some() {
            return Ok(e.variant_index() as u32);
        }
        match e.variant_name().parse::<u32>() {
            Ok(idx) => Ok(idx),
            Err(_) => Ok(e.variant_index() as u32),
        }
    }

    /// Overwrite the enum a `HostRef` points at with a unit variant.
    /// Backs [`Op::HostSetVariant`].
    ///
    /// [`Op::HostSetVariant`]: bs_vm::op::Op::HostSetVariant
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, the path can't be walked, the
    /// target is not an enum, the variant index is out of range, or applying
    /// the new variant fails.
    pub fn set_unit_variant(&mut self, ref_handle: u32, variant: u32) -> Result<(), String> {
        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at_mut(r.root)?;
        let node = walk_mut(root, &r.path)?;

        // A typed (`#[host]`) enum carries static type info: resolve the variant
        // name from it and `try_apply` a matching dynamic enum.
        if let Some(info) = node.get_represented_type_info() {
            let enum_info = info
                .as_enum()
                .map_err(|_| "host value is not an enum".to_string())?;
            let variant_name = enum_info
                .variant_at(variant as usize)
                .ok_or_else(|| format!("variant index {variant} out of range"))?
                .name();
            let dynamic =
                DynamicEnum::new_with_index(variant as usize, variant_name, DynamicVariant::Unit);
            return node
                .try_apply(&dynamic)
                .map_err(|e| format!("failed to set variant: {e:?}"));
        }

        // A script-defined enum field is stored as a `DynamicEnum` with no
        // represented type, and no concrete Rust type reachable through the
        // reflect traits (`DynamicEnum` only implements `PartialReflect`, so it
        // can't be downcast). We can only switch it via `try_apply`, which
        // matches/switches variants **by name** and does not preserve a variant
        // index. So we encode the variant index in the variant *name* (its
        // decimal string) and decode it on read (see `variant_raw`).
        let dynamic = DynamicEnum::new(variant.to_string(), DynamicVariant::Unit);
        node.try_apply(&dynamic)
            .map_err(|e| format!("failed to set variant: {e:?}"))
    }

    /// Overwrite the enum a `HostRef` points at with `variant` carrying the
    /// given tuple payload. Backs [`Op::HostSetVariantPayload`].
    ///
    /// [`Op::HostSetVariantPayload`]: bs_vm::op::Op::HostSetVariantPayload
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, the path can't be walked, the
    /// target is not an enum, the variant index is out of range, or applying the
    /// new variant fails.
    pub fn set_variant_payload(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        variant: u32,
        slots: &[PayloadSlot],
        words: &[u64],
    ) -> Result<(), String> {
        let mut tuple = DynamicTuple::default();
        for (slot, &word) in slots.iter().zip(words) {
            match slot {
                PayloadSlot::Leaf(ty) => tuple.insert_boxed(leaf_to_boxed_reflect(*ty, word)?),
                PayloadSlot::Struct(layout) => {
                    // The word is the nested struct's linear-memory address.
                    let nested =
                        read_struct_from_memory(memory, &self.entries, word as u32, layout)?;
                    tuple.insert_boxed(nested);
                }
                PayloadSlot::Enum(layout) => {
                    // The word is the nested enum's linear-memory address.
                    let nested = read_enum_from_memory(memory, &self.entries, word as u32, layout)?;
                    tuple.insert_boxed(nested);
                }
            }
        }

        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at_mut(r.root)?;
        let node = walk_mut(root, &r.path)?;

        // Typed (`#[host]`) enum: resolve the real variant from type info. A
        // struct (named-field) variant needs a `DynamicVariant::Struct` with the
        // real field names; a tuple variant uses the positional `DynamicVariant::
        // Tuple` built above.
        if let Some(info) = node.get_represented_type_info() {
            use bevy_reflect::enums::VariantInfo;

            let enum_info = info
                .as_enum()
                .map_err(|_| "host value is not an enum".to_string())?;
            let variant_info = enum_info
                .variant_at(variant as usize)
                .ok_or_else(|| format!("variant index {variant} out of range"))?;
            let variant_name = variant_info.name();
            let dynamic = match variant_info {
                VariantInfo::Struct(sv) => {
                    // Reassemble the positional payload into named fields, using
                    // the variant's declared field names (same order).
                    let mut fields = DynamicStruct::default();
                    for (i, field) in tuple.into_iter().enumerate() {
                        let name = sv
                            .field_at(i)
                            .ok_or_else(|| format!("struct variant field {i} out of range"))?
                            .name();
                        fields.insert_boxed(name, field);
                    }
                    DynamicEnum::new_with_index(
                        variant as usize,
                        variant_name,
                        DynamicVariant::Struct(fields),
                    )
                }
                _ => DynamicEnum::new_with_index(
                    variant as usize,
                    variant_name,
                    DynamicVariant::Tuple(tuple),
                ),
            };
            return node
                .try_apply(&dynamic)
                .map_err(|e| format!("failed to set variant: {e:?}"));
        }

        // Script enum: encode the variant index in the variant name (see
        // `set_unit_variant`), attaching the tuple payload.
        let dynamic = DynamicEnum::new(variant.to_string(), DynamicVariant::Tuple(tuple));
        node.try_apply(&dynamic)
            .map_err(|e| format!("failed to set variant: {e:?}"))
    }

    /// Overwrite the struct a `HostRef` points at by reading a script struct
    /// from linear `memory` at `addr`, per `layout`. Backs
    /// [`Op::HostWriteStruct`].
    ///
    /// [`Op::HostWriteStruct`]: bs_vm::op::Op::HostWriteStruct
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, the path can't be walked, a
    /// leaf value is invalid, or applying the rebuilt struct fails.
    pub fn write_struct_from_memory(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        addr: u32,
        layout: &MemLayout,
    ) -> Result<(), String> {
        let dynamic = read_struct_from_memory(memory, &self.entries, addr, layout)?;
        let r = self.resolve_ref(ref_handle)?.clone();
        let root = self.reflect_at_mut(r.root)?;
        let node = walk_mut(root, &r.path)?;
        node.try_apply(dynamic.as_ref())
            .map_err(|e| format!("failed to apply struct: {e:?}"))
    }

    /// Serialize the reflect struct a `HostRef` points at into freshly allocated
    /// linear `memory` per `layout`, returning its base address. Backs
    /// [`Op::HostReadStruct`].
    ///
    /// [`Op::HostReadStruct`]: bs_vm::op::Op::HostReadStruct
    ///
    /// # Errors
    ///
    /// Returns `Err` if `ref_handle` is invalid, the path can't be walked, or a
    /// field isn't the expected leaf/struct.
    pub fn read_struct_into_memory(
        &self,
        memory: &mut LinearMemory,
        ref_handle: u32,
        layout: &MemLayout,
    ) -> Result<u32, String> {
        let r = self.resolve_ref(ref_handle)?;
        let root = self.reflect_at(r.root)?;
        let node = walk(root, &r.path)?;
        write_struct_to_memory(memory, node, layout)
    }

    /// Borrow the reflect value at an arena slot.
    fn reflect_at(&self, idx: u32) -> Result<&dyn PartialReflect, String> {
        let entry = self
            .entries
            .get(idx as usize)
            .ok_or_else(|| format!("invalid host index {idx}"))?;
        match entry {
            HostEntry::Reflect(reflect) => Ok(reflect.as_ref()),
            HostEntry::Free => Err(format!("host entry {idx} is not a reflect value")),
        }
    }

    /// Mutably borrow the reflect value at an arena slot.
    fn reflect_at_mut(&mut self, idx: u32) -> Result<&mut dyn PartialReflect, String> {
        let entry = self
            .entries
            .get_mut(idx as usize)
            .ok_or_else(|| format!("invalid host index {idx}"))?;
        match entry {
            HostEntry::Reflect(reflect) => Ok(reflect.as_mut()),
            HostEntry::Free => Err(format!("host entry {idx} is not a reflect value")),
        }
    }

    /// Set a field on a reflect entry from a raw `u64`.
    pub fn set_field_raw(&mut self, idx: u32, name: &str, value: u64) -> Result<(), String> {
        let entry = self.entries.get_mut(idx as usize);
        let Some(HostEntry::Reflect(reflect)) = entry else {
            return Err("invalid host index".to_string());
        };

        if let ReflectMut::Struct(s) = reflect.reflect_mut() {
            let field = s
                .field_mut(name)
                .ok_or_else(|| format!("field `{name}` not found"))?;
            return raw_to_reflect(value, field);
        }

        if let ReflectMut::TupleStruct(ts) = reflect.reflect_mut() {
            let i: usize = name
                .parse()
                .map_err(|_| format!("invalid tuple index `{name}`"))?;
            let field = ts
                .field_mut(i)
                .ok_or_else(|| format!("field {i} not found"))?;
            return raw_to_reflect(value, field);
        }

        Err(format!(
            "host value does not support field access by name `{name}`"
        ))
    }
}

impl Default for HostArena {
    fn default() -> Self {
        Self::new()
    }
}

/// `HostArena` is the reflect-backed host used by the Bevy integration; it
/// implements the VM's [`HostAccess`] callback boundary by forwarding to its
/// inherent methods.
impl bs_vm::HostAccess for HostArena {
    fn get_field_raw(&self, handle: u32, name: &str) -> Result<u64, String> {
        HostArena::get_field_raw(self, handle, name)
    }
    fn set_field_raw(&mut self, handle: u32, name: &str, value: u64) -> Result<(), String> {
        HostArena::set_field_raw(self, handle, name, value)
    }
    fn project(&mut self, ref_handle: u32, field: u16) -> Result<u32, String> {
        HostArena::project(self, ref_handle, field)
    }
    fn read_leaf_raw(&self, ref_handle: u32, ty: LeafType) -> Result<u64, String> {
        HostArena::read_leaf_raw(self, ref_handle, ty)
    }
    fn write_leaf_raw(&mut self, ref_handle: u32, ty: LeafType, value: u64) -> Result<(), String> {
        HostArena::write_leaf_raw(self, ref_handle, ty, value)
    }
    fn write_struct_from_memory(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        addr: u32,
        layout: &MemLayout,
    ) -> Result<(), String> {
        HostArena::write_struct_from_memory(self, memory, ref_handle, addr, layout)
    }
    fn read_struct_into_memory(
        &self,
        memory: &mut LinearMemory,
        ref_handle: u32,
        layout: &MemLayout,
    ) -> Result<u32, String> {
        HostArena::read_struct_into_memory(self, memory, ref_handle, layout)
    }
    fn read_opaque(&mut self, ref_handle: u32) -> Result<u32, String> {
        HostArena::read_opaque_value(self, ref_handle)
    }
    fn write_opaque(&mut self, ref_handle: u32, value_slot: u32) -> Result<(), String> {
        HostArena::write_opaque_value(self, ref_handle, value_slot)
    }
    fn variant_raw(&self, ref_handle: u32) -> Result<u32, String> {
        HostArena::variant_raw(self, ref_handle)
    }
    fn set_unit_variant(&mut self, ref_handle: u32, variant: u32) -> Result<(), String> {
        HostArena::set_unit_variant(self, ref_handle, variant)
    }
    fn set_variant_payload(
        &mut self,
        memory: &LinearMemory,
        ref_handle: u32,
        variant: u32,
        slots: &[PayloadSlot],
        words: &[u64],
    ) -> Result<(), String> {
        HostArena::set_variant_payload(self, memory, ref_handle, variant, slots, words)
    }
    fn query_iter(&mut self, query_idx: u16) -> u32 {
        HostArena::query_iter(self, query_idx)
    }
    fn query_next(&mut self, cursor: u32) -> Result<bool, String> {
        HostArena::query_next(self, cursor)
    }
    fn query_row_field(&mut self, cursor: u32, field: u16) -> Result<u32, String> {
        HostArena::query_row_field(self, cursor, field)
    }
    fn query_get(
        &mut self,
        memory: &mut LinearMemory,
        query_idx: u16,
        entity: u64,
    ) -> Result<u32, String> {
        HostArena::query_get(self, memory, query_idx, entity)
    }
    fn host_effect(
        &mut self,
        memory: &LinearMemory,
        kind: EffectKind,
        key: u32,
        args: &[u64],
        layout: &MemLayout,
    ) -> Result<u64, String> {
        HostArena::host_effect(self, memory, kind, key, args, layout)
    }
    fn host_method(
        &mut self,
        memory: &LinearMemory,
        method: u32,
        key: u32,
        words: &[u64],
        arg_kinds: &[MemFieldKind],
    ) -> Result<u64, String> {
        HostArena::host_method_impl(self, memory, method, key, words, arg_kinds)
    }
}

/// Write a VM string (`[u32 len][bytes...]`) into freshly allocated linear
/// memory, returning its base address. Inverse of [`read_vm_string`].
fn write_vm_string(memory: &mut LinearMemory, s: &str) -> u32 {
    let bytes = s.as_bytes();
    let addr = memory.alloc(4 + bytes.len() as u32);
    memory.store_u32(addr, bytes.len() as u32);
    for (i, &b) in bytes.iter().enumerate() {
        memory.store_u8(addr + 4 + i as u32, b);
    }
    addr
}

/// Read a VM string (`[u32 len][bytes...]`) at `addr` from linear memory.
fn read_vm_string(memory: &LinearMemory, addr: u32) -> String {
    let len = memory.load_u32(addr);
    let mut bytes = Vec::with_capacity(len as usize);
    for i in 0..len {
        bytes.push(memory.load_u8(addr + 4 + i));
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Walk a path of field indices from a reflect node down to a (leaf or nested)
/// node. Each step dispatches on the current node's [`ReflectRef`] kind, so a
/// path segment is type-agnostic — it's just `field_at(idx)` on whatever
/// aggregate is there. No borrow is held across steps beyond the reborrow chain.
///
/// # Errors
///
/// Returns `Err` if a step lands on a non-aggregate, an out-of-range index, or
/// an unsupported aggregate kind.
fn walk<'a>(
    mut node: &'a dyn PartialReflect,
    path: &[u16],
) -> Result<&'a dyn PartialReflect, String> {
    for &idx in path {
        node = project_ref(node, idx)?;
    }
    Ok(node)
}

/// Mutable counterpart of [`walk`].
///
/// # Errors
///
/// Same conditions as [`walk`].
fn walk_mut<'a>(
    mut node: &'a mut dyn PartialReflect,
    path: &[u16],
) -> Result<&'a mut dyn PartialReflect, String> {
    for &idx in path {
        node = project_ref_mut(node, idx)?;
    }
    Ok(node)
}

/// One projection step: select field `idx` of an aggregate reflect node.
fn project_ref(node: &dyn PartialReflect, idx: u16) -> Result<&dyn PartialReflect, String> {
    let i = idx as usize;
    let field = match node.reflect_ref() {
        ReflectRef::Struct(s) => s.field_at(i),
        ReflectRef::TupleStruct(ts) => ts.field(i),
        ReflectRef::Tuple(t) => t.field(i),
        ReflectRef::Array(a) => a.get(i),
        ReflectRef::Enum(e) => e.field_at(i),
        _ => {
            return Err(format!(
                "cannot project field {i} of non-aggregate reflect node"
            ));
        }
    };
    field.ok_or_else(|| format!("field index {i} out of range"))
}

/// Mutable counterpart of [`project_ref`].
fn project_ref_mut(
    node: &mut dyn PartialReflect,
    idx: u16,
) -> Result<&mut dyn PartialReflect, String> {
    let i = idx as usize;
    let field = match node.reflect_mut() {
        ReflectMut::Struct(s) => s.field_at_mut(i),
        ReflectMut::TupleStruct(ts) => ts.field_mut(i),
        ReflectMut::Tuple(t) => t.field_mut(i),
        ReflectMut::Array(a) => a.get_mut(i),
        ReflectMut::Enum(e) => e.field_at_mut(i),
        _ => {
            return Err(format!(
                "cannot project field {i} of non-aggregate reflect node"
            ));
        }
    };
    field.ok_or_else(|| format!("field index {i} out of range"))
}

/// Get `&dyn Any` from a `&dyn PartialReflect` leaf for downcasting.
fn partial_as_any(val: &dyn PartialReflect) -> Result<&dyn Any, String> {
    val.try_as_reflect()
        .map(Reflect::as_any)
        .ok_or_else(|| "reflect leaf is not a concrete type".to_string())
}

/// Mutable counterpart of [`partial_as_any`].
fn partial_as_any_mut(val: &mut dyn PartialReflect) -> Result<&mut dyn Any, String> {
    val.try_as_reflect_mut()
        .map(Reflect::as_any_mut)
        .ok_or_else(|| "reflect leaf is not a concrete type".to_string())
}

/// Identify a concrete reflect value's leaf type via its `TypeId`.
///
/// This is the typeless path: it compares `TypeId`s (cheap equality, no
/// downcast attempt) to recover the tag. The typed hot path skips this
/// entirely — the opcode already carries the leaf type.
fn leaf_type_of(any: &dyn Any) -> Option<LeafType> {
    let tid = any.type_id();
    let ty = if tid == TypeId::of::<i8>() {
        LeafType::I8
    } else if tid == TypeId::of::<i16>() {
        LeafType::I16
    } else if tid == TypeId::of::<i32>() {
        LeafType::I32
    } else if tid == TypeId::of::<i64>() {
        LeafType::I64
    } else if tid == TypeId::of::<isize>() {
        LeafType::Isize
    } else if tid == TypeId::of::<u8>() {
        LeafType::U8
    } else if tid == TypeId::of::<u16>() {
        LeafType::U16
    } else if tid == TypeId::of::<u32>() {
        LeafType::U32
    } else if tid == TypeId::of::<u64>() {
        LeafType::U64
    } else if tid == TypeId::of::<usize>() {
        LeafType::Usize
    } else if tid == TypeId::of::<f32>() {
        LeafType::F32
    } else if tid == TypeId::of::<f64>() {
        LeafType::F64
    } else if tid == TypeId::of::<bool>() {
        LeafType::Bool
    } else if tid == TypeId::of::<char>() {
        LeafType::Char
    } else if tid == TypeId::of::<Entity>() {
        LeafType::Entity
    } else {
        return None;
    };
    Some(ty)
}

/// Read a leaf `&dyn Any` of known [`LeafType`] as a raw `u64` — single downcast.
///
/// Signed integers are sign-extended through `i64`; unsigned zero-extended;
/// floats use their bit pattern; `Entity` uses `to_bits`.
///
/// # Errors
///
/// Returns `Err` if `any`'s concrete type does not match `ty`.
fn read_leaf(any: &dyn Any, ty: LeafType) -> Result<u64, String> {
    fn get<T: 'static>(any: &dyn Any) -> Result<&T, String> {
        any.downcast_ref::<T>()
            .ok_or_else(|| "reflect leaf type mismatch".to_string())
    }
    let raw = match ty {
        LeafType::I8 => *get::<i8>(any)? as i64 as u64,
        LeafType::I16 => *get::<i16>(any)? as i64 as u64,
        LeafType::I32 => *get::<i32>(any)? as i64 as u64,
        LeafType::I64 => *get::<i64>(any)? as u64,
        LeafType::Isize => *get::<isize>(any)? as i64 as u64,
        LeafType::U8 => *get::<u8>(any)? as u64,
        LeafType::U16 => *get::<u16>(any)? as u64,
        LeafType::U32 => *get::<u32>(any)? as u64,
        LeafType::U64 => *get::<u64>(any)?,
        LeafType::Usize => *get::<usize>(any)? as u64,
        LeafType::F32 => get::<f32>(any)?.to_bits() as u64,
        LeafType::F64 => get::<f64>(any)?.to_bits(),
        LeafType::Bool => *get::<bool>(any)? as u64,
        LeafType::Char => *get::<char>(any)? as u64,
        LeafType::Entity => get::<Entity>(any)?.to_bits(),
    };
    Ok(raw)
}

/// Write a raw `u64` into a leaf `&mut dyn Any` of known [`LeafType`] — single downcast.
///
/// Inverse of [`read_leaf`]: integers truncate from the low bits, floats
/// reinterpret the bit pattern, `Entity` uses `from_bits`.
///
/// # Errors
///
/// Returns `Err` if `any`'s concrete type does not match `ty`, or if the raw
/// value does not encode a valid value (e.g. an out-of-range `char`).
fn write_leaf(any: &mut dyn Any, ty: LeafType, value: u64) -> Result<(), String> {
    fn get<T: 'static>(any: &mut dyn Any) -> Result<&mut T, String> {
        any.downcast_mut::<T>()
            .ok_or_else(|| "reflect leaf type mismatch".to_string())
    }
    match ty {
        LeafType::I8 => *get::<i8>(any)? = value as i8,
        LeafType::I16 => *get::<i16>(any)? = value as i16,
        LeafType::I32 => *get::<i32>(any)? = value as i32,
        LeafType::I64 => *get::<i64>(any)? = value as i64,
        LeafType::Isize => *get::<isize>(any)? = value as isize,
        LeafType::U8 => *get::<u8>(any)? = value as u8,
        LeafType::U16 => *get::<u16>(any)? = value as u16,
        LeafType::U32 => *get::<u32>(any)? = value as u32,
        LeafType::U64 => *get::<u64>(any)? = value,
        LeafType::Usize => *get::<usize>(any)? = value as usize,
        LeafType::F32 => *get::<f32>(any)? = f32::from_bits(value as u32),
        LeafType::F64 => *get::<f64>(any)? = f64::from_bits(value),
        LeafType::Bool => *get::<bool>(any)? = value != 0,
        LeafType::Char => {
            *get::<char>(any)? = char::from_u32(value as u32)
                .ok_or_else(|| format!("raw value {value} is not a valid char"))?;
        }
        LeafType::Entity => *get::<Entity>(any)? = Entity::from_bits(value),
    }
    Ok(())
}

/// Recursively rebuild a [`DynamicStruct`] from a script struct in linear
/// memory: read each field at its byte offset — a leaf directly, a nested
/// struct by following its stored address.
///
/// # Errors
///
/// Returns `Err` if a leaf word doesn't encode a valid value.
fn read_struct_from_memory(
    memory: &LinearMemory,
    entries: &[HostEntry],
    addr: u32,
    layout: &MemLayout,
) -> Result<Box<dyn PartialReflect>, String> {
    let values = read_fields_from_memory(memory, entries, addr, layout)?;

    // Assemble the matching dynamic reflect value so it applies onto the real
    // type: a tuple struct's `TypeInfo` rejects a `DynamicStruct` (and vice
    // versa), so build the shape the layout declares.
    match layout.kind {
        StructKind::Named => {
            let mut dynamic = DynamicStruct::default();
            for (name, value) in values {
                dynamic.insert_boxed(&name, value);
            }
            Ok(Box::new(dynamic))
        }
        StructKind::Tuple => {
            let mut dynamic = DynamicTupleStruct::default();
            for (_, value) in values {
                dynamic.insert_boxed(value);
            }
            Ok(Box::new(dynamic))
        }
    }
}

/// A struct field read from linear memory: `(name, value)`. Tuple-struct fields
/// carry positional names (`"0"`, `"1"`, …).
type StructField = (String, Box<dyn PartialReflect>);

/// Read each field of a struct in `memory` (per `layout`) into `(name, value)`
/// pairs in declaration order — the shared core of the struct readers.
///
/// # Errors
///
/// Returns `Err` if a leaf word is invalid or an opaque slot isn't a reflect
/// value.
fn read_fields_from_memory(
    memory: &LinearMemory,
    entries: &[HostEntry],
    addr: u32,
    layout: &MemLayout,
) -> Result<Vec<StructField>, String> {
    let mut values = Vec::with_capacity(layout.fields.len());
    for field in &layout.fields {
        let field_addr = addr + field.offset as u32;
        // Read the field's stack-word representation at its slot: a leaf's bytes
        // are in-place; a struct/enum/str/opaque slot holds an address/arena-slot.
        let word = match &field.kind {
            MemFieldKind::Leaf(ty) => load_leaf_word(memory, field_addr, *ty),
            MemFieldKind::Struct(_)
            | MemFieldKind::Enum(_)
            | MemFieldKind::Str
            | MemFieldKind::Opaque => memory.load_u32(field_addr) as u64,
        };
        let value = read_value_by_kind(memory, entries, word, &field.kind)?;
        values.push((field.name.clone(), value));
    }
    Ok(values)
}

/// Read a single value of kind `kind` from its **stack-word representation**
/// `word` into a reflect value. This is the general "decode one script value"
/// entry point shared by struct-field reads and host-method arguments:
/// - `Leaf`: `word` is the raw value bits.
/// - `Struct`/`Enum`: `word` is the value's linear-memory address.
/// - `Opaque`: `word` is a host arena slot.
///
/// # Errors
///
/// Returns `Err` if a leaf word is invalid or an opaque slot isn't a reflect
/// value.
fn read_value_by_kind(
    memory: &LinearMemory,
    entries: &[HostEntry],
    word: u64,
    kind: &MemFieldKind,
) -> Result<Box<dyn PartialReflect>, String> {
    match kind {
        MemFieldKind::Leaf(ty) => leaf_to_boxed_reflect(*ty, word),
        MemFieldKind::Struct(inner) => read_struct_from_memory(memory, entries, word as u32, inner),
        MemFieldKind::Enum(enum_layout) => {
            read_enum_from_memory(memory, entries, word as u32, enum_layout)
        }
        // The word addresses a VM string (`[u32 len][bytes]`); read it as a
        // reflect `String`.
        MemFieldKind::Str => Ok(Box::new(read_vm_string(memory, word as u32))),
        MemFieldKind::Opaque => read_opaque_slot(entries, word as u32),
    }
}

/// Clone the reflect value held at arena `slot` (an opaque handle stored in a
/// struct field). Used by [`read_struct_from_memory`] for [`MemFieldKind::Opaque`].
///
/// # Errors
///
/// Returns `Err` if `slot` is out of range or not a reflect value.
fn read_opaque_slot(entries: &[HostEntry], slot: u32) -> Result<Box<dyn PartialReflect>, String> {
    match entries.get(slot as usize) {
        Some(HostEntry::Reflect(reflect)) => Ok(reflect.to_dynamic()),
        _ => Err(format!(
            "opaque field arena slot {slot} is not a reflect value"
        )),
    }
}

/// Read an enum value at `addr` (`[u32 tag][payload]`) into a `DynamicEnum`,
/// per its [`EnumFieldLayout`]. The tag selects the variant; each payload slot
/// is read at `addr + 4 + i*8` (a leaf word, or a nested struct by address).
///
/// # Errors
///
/// Returns `Err` if the tag is out of range or a payload slot can't be read.
fn read_enum_from_memory(
    memory: &LinearMemory,
    entries: &[HostEntry],
    addr: u32,
    layout: &bs_vm::EnumFieldLayout,
) -> Result<Box<dyn PartialReflect>, String> {
    const ENUM_PAYLOAD_BASE: u32 = 4;
    const ENUM_SLOT_SIZE: u32 = 8;

    let tag = memory.load_u32(addr) as usize;
    let variant_name = layout
        .variants
        .get(tag)
        .ok_or_else(|| format!("enum tag {tag} out of range"))?;
    let slots = layout
        .payloads
        .get(tag)
        .ok_or_else(|| format!("enum tag {tag} has no payload layout"))?;

    let variant = if slots.is_empty() {
        DynamicEnum::new_with_index(tag, variant_name.clone(), DynamicVariant::Unit)
    } else {
        let mut tuple = DynamicTuple::default();
        for (i, slot) in slots.iter().enumerate() {
            let slot_addr = addr + ENUM_PAYLOAD_BASE + i as u32 * ENUM_SLOT_SIZE;
            match slot {
                PayloadSlot::Leaf(ty) => {
                    let word = load_leaf_word(memory, slot_addr, *ty);
                    tuple.insert_boxed(leaf_to_boxed_reflect(*ty, word)?);
                }
                PayloadSlot::Struct(inner) => {
                    // The slot word is the nested struct's address.
                    let inner_addr = memory.load_u32(slot_addr);
                    let nested = read_struct_from_memory(memory, entries, inner_addr, inner)?;
                    tuple.insert_boxed(nested);
                }
                PayloadSlot::Enum(inner) => {
                    // The slot word is the nested enum's address.
                    let inner_addr = memory.load_u32(slot_addr);
                    let nested = read_enum_from_memory(memory, entries, inner_addr, inner)?;
                    tuple.insert_boxed(nested);
                }
            }
        }
        DynamicEnum::new_with_index(tag, variant_name.clone(), DynamicVariant::Tuple(tuple))
    };
    Ok(Box::new(variant))
}

/// Recursively serialize a reflect struct `value` into linear `memory` per
/// `layout`: allocate `total_size` bytes, write each field at its offset — a
/// leaf directly, a nested struct by allocating it and storing its address.
/// Returns the base address.
///
/// # Errors
///
/// Returns `Err` if `value` (or a nested field) isn't a struct with the
/// expected fields, or a leaf isn't a concrete scalar.
fn write_struct_to_memory(
    memory: &mut LinearMemory,
    value: &dyn PartialReflect,
    layout: &MemLayout,
) -> Result<u32, String> {
    let ReflectRef::Struct(s) = value.reflect_ref() else {
        return Err("host value is not a struct".to_string());
    };
    let base = memory.alloc(layout.total_size as u32);
    for field in &layout.fields {
        let field_addr = base + field.offset as u32;
        let fv = s
            .field(&field.name)
            .ok_or_else(|| format!("struct field `{}` not found", field.name))?;
        match &field.kind {
            MemFieldKind::Leaf(ty) => {
                let word = reflect_to_raw(fv)?;
                store_leaf_word(memory, field_addr, *ty, word);
            }
            MemFieldKind::Struct(inner) => {
                // Allocate the nested struct and store its address in the slot.
                let inner_addr = write_struct_to_memory(memory, fv, inner)?;
                memory.store_u32(field_addr, inner_addr);
            }
            MemFieldKind::Enum(enum_layout) => {
                // Allocate the enum value and store its address in the slot.
                let enum_addr = write_enum_to_memory(memory, fv, enum_layout)?;
                memory.store_u32(field_addr, enum_addr);
            }
            MemFieldKind::Str => {
                // Serialize the reflect `String` into a VM string block and store
                // its address in the slot.
                let s = fv
                    .try_downcast_ref::<String>()
                    .ok_or_else(|| format!("field `{}` is not a String", field.name))?;
                let str_addr = write_vm_string(memory, s);
                memory.store_u32(field_addr, str_addr);
            }
            MemFieldKind::Opaque => {
                // Reading a whole struct with an opaque field back out to script
                // memory would need to park the handle in the arena and store its
                // slot — not wired (the script reads opaque fields individually
                // via `HostReadOpaque`, and spawn only goes the other direction).
                return Err(format!(
                    "reading opaque field `{}` out to script memory is not supported",
                    field.name
                ));
            }
        }
    }
    Ok(base)
}

/// Write a reflect enum value out to linear memory as `[u32 tag][payload]`,
/// per its [`EnumFieldLayout`]. The active variant's name selects the tag
/// (its index in `layout.variants`); each field is written into a payload
/// slot at `addr + 4 + i*8` (leaf word, or nested struct by address).
///
/// # Errors
///
/// Returns `Err` if the value isn't an enum, its variant isn't in the layout,
/// or a payload field can't be written.
fn write_enum_to_memory(
    memory: &mut LinearMemory,
    value: &dyn PartialReflect,
    layout: &bs_vm::EnumFieldLayout,
) -> Result<u32, String> {
    const ENUM_PAYLOAD_BASE: u32 = 4;
    const ENUM_SLOT_SIZE: u32 = 8;

    let ReflectRef::Enum(e) = value.reflect_ref() else {
        return Err("host value is not an enum".to_string());
    };
    let variant_name = e.variant_name();
    let tag = layout
        .variants
        .iter()
        .position(|v| v == variant_name)
        .ok_or_else(|| format!("enum variant `{variant_name}` not in layout"))?;
    let slots = &layout.payloads[tag];

    let payload_size = slots.len() as u32 * ENUM_SLOT_SIZE;
    let base = memory.alloc(ENUM_PAYLOAD_BASE + payload_size);
    memory.store_u32(base, tag as u32);

    for (i, slot) in slots.iter().enumerate() {
        let slot_addr = base + ENUM_PAYLOAD_BASE + i as u32 * ENUM_SLOT_SIZE;
        let fv = e
            .field_at(i)
            .ok_or_else(|| format!("enum variant `{variant_name}` missing field {i}"))?;
        match slot {
            PayloadSlot::Leaf(ty) => {
                let word = reflect_to_raw(fv)?;
                store_leaf_word(memory, slot_addr, *ty, word);
            }
            PayloadSlot::Struct(inner) => {
                let inner_addr = write_struct_to_memory(memory, fv, inner)?;
                memory.store_u32(slot_addr, inner_addr);
            }
            PayloadSlot::Enum(inner) => {
                let inner_addr = write_enum_to_memory(memory, fv, inner)?;
                memory.store_u32(slot_addr, inner_addr);
            }
        }
    }
    Ok(base)
}

/// Store a leaf's raw bits into linear memory at `addr`, writing its stored
/// width (matching the VM's [`ValType`](bs_vm::ValType) layout).
fn store_leaf_word(memory: &LinearMemory, addr: u32, ty: LeafType, word: u64) {
    match ty {
        LeafType::I8 | LeafType::U8 | LeafType::Bool => memory.store_u8(addr, word as u8),
        LeafType::I16 | LeafType::U16 => memory.store_u16(addr, word as u16),
        LeafType::I32 | LeafType::U32 | LeafType::F32 | LeafType::Char => {
            memory.store_u32(addr, word as u32)
        }
        LeafType::I64
        | LeafType::U64
        | LeafType::F64
        | LeafType::Usize
        | LeafType::Isize
        | LeafType::Entity => memory.store_u64(addr, word),
    }
}

/// Load a leaf's raw bits from linear memory at `addr`, reading its stored width
/// (matching the VM's [`ValType`](bs_vm::ValType) layout) and zero-extending to
/// a `u64`.
fn load_leaf_word(memory: &LinearMemory, addr: u32, ty: LeafType) -> u64 {
    match ty {
        LeafType::I8 | LeafType::U8 | LeafType::Bool => memory.load_u8(addr) as u64,
        LeafType::I16 | LeafType::U16 => memory.load_u16(addr) as u64,
        LeafType::I32 | LeafType::U32 | LeafType::F32 | LeafType::Char => {
            memory.load_u32(addr) as u64
        }
        LeafType::I64
        | LeafType::U64
        | LeafType::F64
        | LeafType::Usize
        | LeafType::Isize
        | LeafType::Entity => memory.load_u64(addr),
    }
}

/// Build a boxed concrete reflect value from a leaf type + raw `u64` word.
///
/// Used to materialize an enum variant's tuple payload from VM stack words.
///
/// # Errors
///
/// Returns `Err` if the raw word doesn't encode a valid value (e.g. an
/// out-of-range `char`).
fn leaf_to_boxed_reflect(ty: LeafType, value: u64) -> Result<Box<dyn PartialReflect>, String> {
    let boxed: Box<dyn PartialReflect> = match ty {
        LeafType::I8 => Box::new(value as i8),
        LeafType::I16 => Box::new(value as i16),
        LeafType::I32 => Box::new(value as i32),
        LeafType::I64 => Box::new(value as i64),
        LeafType::Isize => Box::new(value as isize),
        LeafType::U8 => Box::new(value as u8),
        LeafType::U16 => Box::new(value as u16),
        LeafType::U32 => Box::new(value as u32),
        LeafType::U64 => Box::new(value),
        LeafType::Usize => Box::new(value as usize),
        LeafType::F32 => Box::new(f32::from_bits(value as u32)),
        LeafType::F64 => Box::new(f64::from_bits(value)),
        LeafType::Bool => Box::new(value != 0),
        LeafType::Char => Box::new(
            char::from_u32(value as u32)
                .ok_or_else(|| format!("raw value {value} is not a valid char"))?,
        ),
        LeafType::Entity => Box::new(Entity::from_bits(value)),
    };
    Ok(boxed)
}

/// Convert a leaf `&dyn PartialReflect` to a raw `u64` (typeless path).
///
/// Recovers the leaf type from the value's `TypeId`, then does a single
/// downcast via [`read_leaf`].
///
/// # Errors
///
/// Returns `Err` if `val` is not a concrete `Reflect` type, or its concrete
/// type is not a supported leaf scalar.
fn reflect_to_raw(val: &dyn PartialReflect) -> Result<u64, String> {
    let reflect = val
        .try_as_reflect()
        .ok_or_else(|| "reflect value is not a concrete type".to_string())?;
    let any = reflect.as_any();
    let ty = leaf_type_of(any).ok_or_else(|| {
        format!(
            "unsupported leaf type for reflect read: {}",
            reflect.reflect_type_path()
        )
    })?;
    read_leaf(any, ty)
}

/// Write a raw `u64` value into a reflected leaf field (typeless path).
///
/// Recovers the leaf type from the field's `TypeId`, then does a single
/// downcast via [`write_leaf`].
///
/// # Errors
///
/// Returns `Err` if `target` is not a concrete `Reflect` type, its concrete
/// type is not a supported leaf scalar, or the raw value does not encode a
/// valid value (e.g. an out-of-range `char`).
fn raw_to_reflect(value: u64, target: &mut dyn PartialReflect) -> Result<(), String> {
    let reflect = target
        .try_as_reflect_mut()
        .ok_or_else(|| "reflect value is not a concrete type".to_string())?;
    let type_path = reflect.reflect_type_path().to_string();
    let any = reflect.as_any_mut();
    let ty = leaf_type_of(any)
        .ok_or_else(|| format!("unsupported leaf type for reflect write: {type_path}"))?;
    write_leaf(any, ty, value)
}
