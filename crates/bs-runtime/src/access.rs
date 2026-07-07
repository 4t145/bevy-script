//! Translate a compiled system's access signature into Bevy's
//! [`FilteredAccessSet`] — the thing `System::initialize` returns, and what the
//! scheduler uses to detect conflicts and parallelize systems safely.
//!
//! This is why `SystemAccessSig` exists: the compiler statically determined
//! which components each query reads/writes and which it filters on, and which
//! resources the system touches. Here we hand that to Bevy so a script system
//! can be scheduled exactly like a native one.

use bevy_ecs::query::{FilteredAccess, FilteredAccessSet};
use bs_types::{ParamAccessKind, QueryAccess, SystemAccessSig};

use crate::world_bridge::ComponentRegistry;

/// Build the [`FilteredAccessSet`] for a system from its access signature.
///
/// Each query parameter becomes one [`FilteredAccess`] (component reads/writes
/// plus `With`/`Without` filters); each resource parameter adds a resource
/// read/write. Types are mapped to `ComponentId`s via `registry`.
///
/// # Errors
///
/// Returns `Err` if a component or resource type in the signature isn't
/// registered in `registry`.
pub fn build_access_set(
    sig: &SystemAccessSig,
    registry: &ComponentRegistry,
) -> Result<FilteredAccessSet, String> {
    let mut set = FilteredAccessSet::new();

    for param in &sig.params {
        match &param.kind {
            ParamAccessKind::Query(access) => {
                set.add(build_query_access(access, registry)?);
            }
            ParamAccessKind::Resource { ty, mutable } => {
                let cid = registry.component_id_of(*ty)?;
                if *mutable {
                    set.add_resource_write(cid);
                } else {
                    set.add_resource_read(cid);
                }
            }
            // Writer/reader/local/non-send/generic don't contribute component or
            // resource access yet (message/local access is a later step).
            ParamAccessKind::Writer { .. }
            | ParamAccessKind::Reader { .. }
            | ParamAccessKind::Local { .. }
            | ParamAccessKind::NonSend { .. }
            | ParamAccessKind::Generic { .. } => {}
        }
    }
    Ok(set)
}

/// Build a single query's [`FilteredAccess`]: component reads/writes from its
/// fields, plus `With`/`Without` filter constraints.
fn build_query_access(
    access: &QueryAccess,
    registry: &ComponentRegistry,
) -> Result<FilteredAccess, String> {
    let mut fa = FilteredAccess::default();

    for field in &access.fields {
        if field.is_entity {
            continue;
        }
        let cid = registry.component_id_of(field.component)?;
        if field.mutable {
            fa.add_write(cid);
        } else {
            fa.add_read(cid);
        }
        // A non-optional queried component implies `With<T>`.
        if !field.optional {
            fa.and_with(cid);
        }
    }
    for &with in &access.with {
        fa.and_with(registry.component_id_of(with)?);
    }
    for &without in &access.without {
        fa.and_without(registry.component_id_of(without)?);
    }
    Ok(fa)
}

/// Whether two access sets can run in parallel (no read/write or write/write
/// conflict on the same component or resource, accounting for filters).
pub fn are_compatible(a: &FilteredAccessSet, b: &FilteredAccessSet) -> bool {
    a.is_compatible(b)
}
