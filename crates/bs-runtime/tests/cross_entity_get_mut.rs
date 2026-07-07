//! Flywheel: cross-entity **mutable** access via `query.get_mut(entity)`
//! (Bevy's `Query::get_mut`). A `dealer` reads its `Target` and subtracts its
//! `power` from the target entity's `Health` through a second `&mut` query,
//! writing back into the target's component.

use std::collections::HashMap;

use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, LeafValue, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn cross_entity_write_via_get_mut() {
    let src = "#[component] struct Power { amount: f32 }\n\
        #[component] struct Health { value: f32 }\n\
        #[component] struct Target { who: Entity }\n\
        system strike(\n\
            query dealers { pow: &Power, tgt: &Target },\n\
            query victims { hp: &mut Health },\n\
        ) {\n\
            for d in dealers {\n\
                if let Some(v) = victims.get_mut(d.tgt.who) {\n\
                    v.hp.value = v.hp.value - d.pow.amount;\n\
                }\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "strike" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("strike", decl.span),
        )
        .unwrap();
    let body = MirBuilder::build_system(decl, &type_map, &resolved.def_map);
    let chunk = compile_body(
        &body,
        &HashMap::new(),
        Some(&resolved.def_map),
        Some(&type_map),
        &HashMap::new(),
        &HashMap::new(),
    );

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let power = type_def_id(&resolved, "Power");
    let health = type_def_id(&resolved, "Health");
    let target = type_def_id(&resolved, "Target");
    for d in [power, health, target] {
        registry
            .register_component(&mut world, d, &type_map, &resolved.def_map)
            .expect("register");
    }

    // Victim with Health = 100.
    let victim = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(100.0))])
        .expect("spawn victim");
    // Dealer with Power = 30, targeting the victim.
    let dealer = registry
        .spawn_with(&mut world, power, &[("amount", LeafValue::F32(30.0))])
        .expect("spawn dealer");
    registry
        .insert_component(
            &mut world,
            dealer,
            target,
            &[("who", LeafValue::Entity(victim))],
        )
        .expect("insert target");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "strike",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // victim's Health should now be 100 - 30 = 70, written back via get_mut.
    let hp = read
        .read_component_field(&world, victim, health, "value")
        .expect("read victim health");
    assert_eq!(hp, LeafValue::F32(70.0), "victim took damage via get_mut");
}
