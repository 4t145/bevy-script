//! Parallel-safe query/resource driving through `UnsafeWorldCell`.
//!
//! Unlike [`world_bridge`](crate::world_bridge)'s `&mut World` helpers (which
//! require exclusive access), these operate on the `UnsafeWorldCell` a
//! parallel system receives in `run_unsafe`. They respect the access declared
//! in `initialize`:
//!
//! - queried components are reached through a [`QueryState`] built from the
//!   query's `ComponentId`s (`ref_id`/`mut_id` + `with`/`without` filters), so
//!   the borrow checker of the ECS grants exactly the declared access;
//! - resources are read/written by id, which is only valid because the
//!   declared access covers them.
//!
//! Data still moves copy-in / copy-out: components are cloned into the arena,
//! the chunk runs, then mutations are applied back.

use bevy_ecs::component::ComponentId;
use bevy_ecs::query::QueryState;
use bevy_ecs::world::unsafe_world_cell::UnsafeWorldCell;
use bevy_ecs::world::{FilteredEntityMut, World};
use bs_resolve::DefId;
use bs_types::{ParamAccessKind, QueryAccess, SystemAccessSig};

use crate::dynamic::ScriptComponent;
use crate::host::HostArena;
use crate::world_bridge::{ComponentRegistry, Storage};

/// One query field's runtime access info (declaration order).
struct FieldPlan {
    /// The component id, or `None` for the `entity: Entity` field.
    component: Option<ComponentId>,
    /// How the component's bytes reach a reflect value (dynamic cell vs. native
    /// `ReflectFromPtr`). `None` for the `entity: Entity` field.
    storage: Option<Storage>,
    /// `&mut T` (write-back applies) vs `&T`.
    mutable: bool,
    /// `true` for the `entity: Entity` field — its slot holds the row's entity
    /// id as a reflect `Entity`, not a component.
    is_entity: bool,
}

/// A query cursor plan: a `QueryState` plus per-field access info.
pub struct QueryPlan {
    /// One `QueryState` matching this query's components + filters.
    state: QueryState<FilteredEntityMut<'static, 'static>>,
    /// Per-field access info, declaration order (= cursor slot index).
    fields: Vec<FieldPlan>,
    /// This query's ordinal among the system's query params (declaration
    /// order). Matches the `query_idx` the compiler emits in `QueryIter`, so it
    /// keys the cursor source the chunk looks up — independent of where the
    /// query sits among all params.
    query_idx: u16,
}

/// Build a [`QueryState`] for a query's access, granting data access to each
/// queried component and applying `With`/`Without` filters.
///
/// # Errors
///
/// Returns `Err` if a component in the access isn't registered.
pub fn build_query_plan(
    world: &mut World,
    access: &QueryAccess,
    registry: &ComponentRegistry,
    query_idx: u16,
) -> Result<QueryPlan, String> {
    use bevy_ecs::query::QueryBuilder;

    let mut fields = Vec::with_capacity(access.fields.len());

    let mut builder = QueryBuilder::<FilteredEntityMut>::new(world);
    for field in &access.fields {
        if field.is_entity {
            fields.push(FieldPlan {
                component: None,
                storage: None,
                mutable: false,
                is_entity: true,
            });
            continue;
        }
        let cid = registry.component_id_of(field.component)?;
        if field.mutable {
            builder.mut_id(cid);
        } else {
            builder.ref_id(cid);
        }
        fields.push(FieldPlan {
            component: Some(cid),
            storage: Some(registry.storage_of(field.component)?.clone()),
            mutable: field.mutable,
            is_entity: false,
        });
    }
    for &with in &access.with {
        builder.with_id(registry.component_id_of(with)?);
    }
    for &without in &access.without {
        builder.without_id(registry.component_id_of(without)?);
    }
    let state = builder.build();
    Ok(QueryPlan {
        state,
        fields,
        query_idx,
    })
}

/// Read pass: iterate the query over `cell`, cloning each row's queried
/// components into `host`, and register the cursor source. Returns the arena
/// slot per row/field (declaration order) for the later write-back pass.
///
/// # Safety
///
/// `cell` must grant the access declared for this system (the query's
/// components + filters), with no conflicting concurrent access.
pub unsafe fn read_query_rows(
    plan: &mut QueryPlan,
    cell: UnsafeWorldCell<'_>,
    host: &mut HostArena,
) -> Result<Vec<Vec<Option<u32>>>, String> {
    // SAFETY: caller guarantees `cell` matches the declared access.
    let mut query = unsafe { plan.state.query_unchecked(cell) };
    let mut rows: Vec<Vec<Option<u32>>> = Vec::new();
    // Entity → flattened row slots, for `query.get(entity)` random access.
    let mut by_entity: std::collections::HashMap<u64, Vec<u32>> = std::collections::HashMap::new();
    for row in query.iter_mut() {
        let entity = row.id();
        let mut slots = Vec::with_capacity(plan.fields.len());
        for field in &plan.fields {
            if field.is_entity {
                // The entity field's slot holds the row's id as a reflect
                // `Entity`, so `p.entity` reads it like any leaf.
                let slot = host.insert_reflect(Box::new(entity));
                slots.push(Some(slot));
                continue;
            }
            let Some(cid) = field.component else {
                slots.push(None);
                continue;
            };
            let ptr = row
                .get_by_id(cid)
                .ok_or_else(|| "row missing queried component".to_string())?;
            let owned = match field.storage.as_ref() {
                // Script component: the stored value is a `ScriptComponent`
                // cell (the descriptor's layout).
                Some(Storage::Dynamic) | None => {
                    // SAFETY: this component id was registered with the
                    // `ScriptComponent` descriptor, so `ptr` is one.
                    let cell = unsafe { ptr.deref::<ScriptComponent>() };
                    cell.0.to_dynamic()
                }
                // Native component: reach its real value via `ReflectFromPtr`.
                Some(Storage::Typed(from_ptr)) => {
                    // SAFETY: `from_ptr` was built for the exact type registered
                    // under this component id, and `ptr` points at that value.
                    let reflected = unsafe { from_ptr.as_reflect(ptr) };
                    reflected.to_dynamic()
                }
            };
            slots.push(Some(host.insert_reflect(owned)));
        }
        by_entity.insert(entity.to_bits(), slots.iter().flatten().copied().collect());
        rows.push(slots);
    }
    host.register_query_entities(plan.query_idx, by_entity);
    // Register cursor rows keyed by this query's ordinal (= the compiler's
    // `query_idx`). Every field has a slot (components + the entity id), so the
    // cursor's slot index matches the compiler's field declaration index.
    let cursor_rows: Vec<Vec<u32>> = rows
        .iter()
        .map(|r| r.iter().flatten().copied().collect())
        .collect();
    host.register_query_source(plan.query_idx, cursor_rows);
    Ok(rows)
}

/// Write pass: apply mutated arena components back to their entities.
///
/// # Safety
///
/// Same contract as [`read_query_rows`]; called after the chunk ran.
pub unsafe fn write_query_rows(
    plan: &mut QueryPlan,
    cell: UnsafeWorldCell<'_>,
    host: &HostArena,
    rows: &[Vec<Option<u32>>],
) -> Result<(), String> {
    // SAFETY: caller guarantees `cell` matches the declared access.
    let mut query = unsafe { plan.state.query_unchecked(cell) };
    for (mut row, slots) in query.iter_mut().zip(rows) {
        for (i, field) in plan.fields.iter().enumerate() {
            if !field.mutable {
                continue;
            }
            let (Some(cid), Some(slot)) = (field.component, slots[i]) else {
                continue;
            };
            let dynamic = host
                .reflect_dynamic(slot)
                .ok_or_else(|| "arena slot not readable".to_string())?;
            let mut untyped = row
                .get_mut_by_id(cid)
                .ok_or_else(|| "row missing writable component".to_string())?;
            let ptr = untyped.as_mut();
            match field.storage.as_ref() {
                Some(Storage::Dynamic) | None => {
                    // SAFETY: the component is stored as a `ScriptComponent`
                    // cell; `&mut untyped` guarantees exclusive access.
                    let cell = unsafe { ptr.deref_mut::<ScriptComponent>() };
                    cell.0
                        .try_apply(dynamic.as_ref())
                        .map_err(|e| format!("apply component: {e:?}"))?;
                }
                Some(Storage::Typed(from_ptr)) => {
                    // SAFETY: `from_ptr` matches the type at this id; `&mut
                    // untyped` guarantees exclusive access.
                    let reflected = unsafe { from_ptr.as_reflect_mut(ptr) };
                    reflected
                        .try_apply(dynamic.as_ref())
                        .map_err(|e| format!("apply component: {e:?}"))?;
                }
            }
        }
    }
    Ok(())
}

/// Extracted scalar (resource) params: the entry-slot values to push, and the
/// `(param index, DefId, arena slot)` of each mutable resource for write-back.
pub struct ScalarParams {
    /// One entry-slot value per system parameter, declaration order.
    pub slot_values: Vec<u64>,
    /// Mutable resources to write back: `(DefId, arena slot)`.
    pub resource_writes: Vec<(DefId, u32)>,
}

/// Extract non-query params (resources) into the arena.
///
/// # Safety
///
/// `cell` must grant the declared access for the resources touched.
pub unsafe fn extract_scalar_params(
    sig: &SystemAccessSig,
    cell: UnsafeWorldCell<'_>,
    registry: &ComponentRegistry,
    host: &mut HostArena,
) -> Result<ScalarParams, String> {
    let mut slot_values = Vec::with_capacity(sig.params.len());
    let mut resource_writes = Vec::new();
    for param in &sig.params {
        match &param.kind {
            ParamAccessKind::Query(_) => slot_values.push(0), // filled elsewhere
            ParamAccessKind::Resource { ty, mutable } => {
                let (component_id, storage) = registry
                    .resource_storage(*ty)
                    .ok_or_else(|| format!("resource {ty:?} not registered"))?;
                // SAFETY: declared access covers this resource.
                let ptr = unsafe { cell.get_resource_by_id(component_id) }
                    .ok_or_else(|| format!("resource {ty:?} absent"))?;
                let owned = match storage {
                    // Dynamic resource: a `ScriptComponent` cell.
                    Storage::Dynamic => {
                        // SAFETY: registered with the `ScriptComponent` descriptor.
                        let script = unsafe { ptr.deref::<ScriptComponent>() };
                        script.0.to_dynamic()
                    }
                    // Native resource: reach its real value via `ReflectFromPtr`.
                    Storage::Typed(from_ptr) => {
                        // SAFETY: `from_ptr` matches the type at this id.
                        let reflected = unsafe { from_ptr.as_reflect(ptr) };
                        reflected.to_dynamic()
                    }
                };
                let arena = host.insert_reflect(owned);
                slot_values.push(host.make_root_ref(arena) as u64);
                if *mutable {
                    resource_writes.push((*ty, arena));
                }
            }
            _ => slot_values.push(0),
        }
    }
    Ok(ScalarParams {
        slot_values,
        resource_writes,
    })
}

/// Write a mutated resource in the arena back to the World through the cell.
///
/// # Safety
///
/// `cell` must grant mutable access to the resource `ty`.
pub unsafe fn apply_resource_from_arena(
    cell: UnsafeWorldCell<'_>,
    ty: DefId,
    registry: &ComponentRegistry,
    host: &HostArena,
    arena_slot: u32,
) -> Result<(), String> {
    let (component_id, storage) = registry
        .resource_storage(ty)
        .ok_or_else(|| format!("resource {ty:?} not registered"))?;
    let dynamic = host
        .reflect_dynamic(arena_slot)
        .ok_or_else(|| format!("arena slot {arena_slot} not readable"))?;
    // SAFETY: declared access covers this resource mutably.
    let mut untyped = unsafe { cell.get_resource_mut_by_id(component_id) }
        .ok_or_else(|| format!("resource {ty:?} absent"))?;
    let ptr = untyped.as_mut();
    match storage {
        Storage::Dynamic => {
            // SAFETY: the resource is stored as a `ScriptComponent` cell; `&mut
            // untyped` guarantees exclusive access.
            let script = unsafe { ptr.deref_mut::<ScriptComponent>() };
            script
                .0
                .try_apply(dynamic.as_ref())
                .map_err(|e| format!("apply resource: {e:?}"))
        }
        Storage::Typed(from_ptr) => {
            // SAFETY: `from_ptr` matches the type at this id; `&mut untyped`
            // guarantees exclusive access.
            let reflected = unsafe { from_ptr.as_reflect_mut(ptr) };
            reflected
                .try_apply(dynamic.as_ref())
                .map_err(|e| format!("apply resource: {e:?}"))
        }
    }
}
