//! End-to-end: compile a `system` body to a VM chunk and run it with its
//! World-backed parameter slots pre-filled by hand (standing in for the
//! not-yet-built World bridge).

use std::collections::HashMap;

use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Resolver};
use bs_runtime::HostArena;
use bs_types::TypeChecker;
use bs_vm::{Chunk, Vm};

/// Compile the single named system in `src` to a VM chunk.
fn compile_system(src: &str, name: &str) -> Chunk {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == name => Some(d),
            _ => None,
        })
        .expect("system not found");

    let fn_table: HashMap<DefId, u32> = HashMap::new();
    let vtable_map: HashMap<(DefId, DefId), u16> = HashMap::new();
    let import_table: HashMap<(DefId, String), u16> = HashMap::new();

    let body = MirBuilder::build_system(decl, &type_map, &resolved.def_map);
    compile_body(
        &body,
        &fn_table,
        Some(&resolved.def_map),
        Some(&type_map),
        &vtable_map,
        &import_table,
    )
}

#[derive(Reflect)]
struct Stats {
    kills: u32,
    damage: f32,
}

#[test]
fn system_writes_resource_field() {
    // A system with a single `resource mut` param, writing a field.
    let src = r#"
        #[resource] struct Stats { kills: u32, damage: f32 }

        system tally(
            resource mut stats: Stats,
        ) {
            stats.kills = 7;
            stats.damage = 3.5;
        }
    "#;
    let chunk = compile_system(src, "tally");

    // Host side: put the resource in the arena, make a root HostRef, and fill
    // the system's entry slots: Local(0) = return placeholder, Local(1) = the
    // `stats` param (its HostRef handle).
    let mut host = HostArena::new();
    let stats_idx = host.insert_reflect(Box::new(Stats {
        kills: 0,
        damage: 0.0,
    }));
    let stats_ref = host.make_root_ref(stats_idx);

    let mut vm = Vm::new(vec![chunk], host);
    vm.push(0); // Local(0): return slot
    vm.push(stats_ref as u64); // Local(1): stats
    vm.run().expect("system run");

    // Verify the resource was mutated through reflect.
    let stats = vm
        .host()
        .reflect_downcast::<Stats>(stats_idx)
        .expect("stats readable");
    assert_eq!(stats.kills, 7);
    assert_eq!(stats.damage, 3.5);
}

#[test]
fn system_reads_and_writes_resource_field() {
    // Read a field, compute, write it back.
    let src = r#"
        #[resource] struct Stats { kills: u32, damage: f32 }

        system bump(
            resource mut stats: Stats,
        ) {
            stats.damage = stats.damage + 1.5;
        }
    "#;
    let chunk = compile_system(src, "bump");

    let mut host = HostArena::new();
    let stats_idx = host.insert_reflect(Box::new(Stats {
        kills: 0,
        damage: 2.0,
    }));
    let stats_ref = host.make_root_ref(stats_idx);

    let mut vm = Vm::new(vec![chunk], host);
    vm.push(0);
    vm.push(stats_ref as u64);
    vm.run().expect("system run");

    let stats = vm
        .host()
        .reflect_downcast::<Stats>(stats_idx)
        .expect("stats readable");
    assert_eq!(stats.damage, 3.5);
}

#[derive(Reflect)]
struct Health {
    value: f32,
}

#[test]
fn system_iterates_query_and_mutates_rows() {
    // A system iterating a query, mutating each row's component.
    let src = r#"
        #[component] struct Health { value: f32 }

        system decay(
            query q {
                hp: &mut Health,
            },
        ) {
            for p in q {
                p.hp.value = p.hp.value - 1.0;
            }
        }
    "#;
    let chunk = compile_system(src, "decay");

    // Mock query source: 3 entities each with a Health component.
    let mut host = HostArena::new();
    let mut slots = Vec::new();
    for v in [10.0_f32, 20.0, 30.0] {
        slots.push(host.insert_reflect(Box::new(Health { value: v })));
    }
    // Each row = [Health slot] (single queried component, field index 0).
    let rows: Vec<Vec<u32>> = slots.iter().map(|&s| vec![s]).collect();
    host.register_query_source(0, rows);

    let mut vm = Vm::new(vec![chunk], host);
    // Entry slots: Local(0)=return, Local(1)=query param `q` (unused by the
    // cursor protocol, but the slot must exist).
    vm.push(0);
    vm.push(0);
    vm.run().expect("system run");

    for (i, &slot) in slots.iter().enumerate() {
        let h = vm
            .host()
            .reflect_downcast::<Health>(slot)
            .expect("health readable");
        let expected = [9.0_f32, 19.0, 29.0][i];
        assert_eq!(h.value, expected, "row {i}");
    }

    // Watermark: iterating N rows must not leave the ref table growing with N.
    // After the loop exits, per-row refs have been truncated away.
    assert!(
        vm.host().refs_len() <= 2,
        "ref table should stay bounded across rows, got {}",
        vm.host().refs_len()
    );
}
