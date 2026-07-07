//! Real-World scenario: compile a BevyScript system and run it against an
//! actual `bevy_ecs::World`, moving component data in and out via reflection.
//!
//! This is the first test that touches real ECS (not a mock arena). The bridge
//! is copy-in / run / copy-out:
//!   1. spawn entities with real `#[derive(Component, Reflect)]` components,
//!   2. extract each queried component into the VM's host arena (owned clone),
//!   3. run the compiled system chunk over those arena rows,
//!   4. apply the mutated arena values back into the World,
//!   5. read the components back from the World and assert.

use std::collections::HashMap;

use bevy_ecs::prelude::*;
use bevy_ecs::reflect::ReflectComponent;
use bevy_reflect::{PartialReflect, Reflect, TypeRegistry};
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Resolver};
use bs_runtime::HostArena;
use bs_types::TypeChecker;
use bs_vm::{Chunk, Vm};

#[derive(Component, Reflect, Debug, PartialEq)]
#[reflect(Component)]
struct Health {
    value: f32,
}

#[derive(Component, Reflect, Debug, PartialEq)]
#[reflect(Component)]
struct Armor {
    amount: f32,
}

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

#[test]
fn system_mutates_real_world_components() {
    // ---- Compile the script system ----
    let src = include_str!("fixtures/decay_single_query.bs");
    let chunk = compile_system(src, "decay");

    // ---- Build a real World + type registry ----
    let mut world = World::new();
    let mut registry = TypeRegistry::new();
    registry.register::<Health>();
    let reflect_component = registry
        .get_type_data::<ReflectComponent>(std::any::TypeId::of::<Health>())
        .expect("Health registered as reflect component")
        .clone();

    let entities: Vec<Entity> = [10.0_f32, 20.0, 30.0]
        .into_iter()
        .map(|v| world.spawn(Health { value: v }).id())
        .collect();

    // ---- Copy component data World → arena, one row per entity ----
    let mut host = HostArena::new();
    let mut rows: Vec<Vec<u32>> = Vec::new();
    for &e in &entities {
        let entity_ref = world.entity(e);
        let comp = reflect_component
            .reflect(entity_ref)
            .expect("entity has Health");
        let owned = comp.reflect_clone().expect("clone Health");
        let slot = host.insert_reflect(owned);
        rows.push(vec![slot]);
    }
    host.register_query_source(0, rows.clone());

    // ---- Run the compiled system chunk ----
    let mut vm = Vm::new(vec![chunk], host);
    vm.push(0); // Local(0): return slot
    vm.push(0); // Local(1): query param slot (unused by cursor protocol)
    vm.run().expect("system run");

    // ---- Apply mutated arena values back into the World ----
    for (i, &e) in entities.iter().enumerate() {
        let slot = rows[i][0];
        let mutated = vm
            .host()
            .reflect_downcast::<Health>(slot)
            .expect("mutated Health readable");
        let dynamic = mutated.to_dynamic();
        let mut entity_mut = world.entity_mut(e);
        reflect_component.apply(&mut entity_mut, dynamic.as_ref());
    }

    // ---- Read back from the World and assert ----
    for (i, &e) in entities.iter().enumerate() {
        let hp = world.get::<Health>(e).expect("Health in world");
        let expected = [9.0_f32, 19.0, 29.0][i];
        assert_eq!(hp.value, expected, "entity {i}");
    }
}

#[test]
fn system_two_component_query_against_real_world() {
    // A query over two components per row: read Armor, subtract it from Health.
    let src = include_str!("fixtures/apply_wear_two_component.bs");
    let chunk = compile_system(src, "apply_wear");

    let mut world = World::new();
    let mut registry = TypeRegistry::new();
    registry.register::<Health>();
    registry.register::<Armor>();
    let rc_health = registry
        .get_type_data::<ReflectComponent>(std::any::TypeId::of::<Health>())
        .unwrap()
        .clone();
    let rc_armor = registry
        .get_type_data::<ReflectComponent>(std::any::TypeId::of::<Armor>())
        .unwrap()
        .clone();

    // Three entities, each with Health + Armor.
    let specs = [(100.0_f32, 5.0_f32), (50.0, 10.0), (30.0, 30.0)];
    let entities: Vec<Entity> = specs
        .iter()
        .map(|&(h, a)| world.spawn((Health { value: h }, Armor { amount: a })).id())
        .collect();

    // Copy both components per row into the arena, field order = query order.
    let mut host = HostArena::new();
    let mut rows: Vec<Vec<u32>> = Vec::new();
    for &e in &entities {
        let er = world.entity(e);
        let hp = rc_health.reflect(er).unwrap().reflect_clone().unwrap();
        let er = world.entity(e);
        let ar = rc_armor.reflect(er).unwrap().reflect_clone().unwrap();
        let hp_slot = host.insert_reflect(hp);
        let ar_slot = host.insert_reflect(ar);
        rows.push(vec![hp_slot, ar_slot]);
    }
    host.register_query_source(0, rows.clone());

    let mut vm = Vm::new(vec![chunk], host);
    vm.push(0);
    vm.push(0);
    vm.run().expect("system run");

    // Apply the mutated Health back (Armor was read-only).
    for (i, &e) in entities.iter().enumerate() {
        let hp = vm
            .host()
            .reflect_downcast::<Health>(rows[i][0])
            .unwrap()
            .to_dynamic();
        let mut em = world.entity_mut(e);
        rc_health.apply(&mut em, hp.as_ref());
    }

    for (i, &e) in entities.iter().enumerate() {
        let (h, a) = specs[i];
        let hp = world.get::<Health>(e).unwrap();
        assert_eq!(hp.value, h - a, "entity {i}");
    }
}
