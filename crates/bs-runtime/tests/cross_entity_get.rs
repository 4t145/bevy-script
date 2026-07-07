//! Flywheel: cross-entity read access via `query.get(entity)` (Bevy's
//! `Query::get`). A `mover` holds a `Target` pointing at another entity; the
//! system reads that entity's `Home.x` through a second query and writes it into
//! the mover's own `Pos.x`.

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
fn cross_entity_read_via_get() {
    let src = "#[component] struct Pos { x: f32 }\n\
        #[component] struct Home { x: f32 }\n\
        #[component] struct Target { who: Entity }\n\
        system chase(\n\
            query movers { p: &mut Pos, tgt: &Target },\n\
            query homes { h: &Home },\n\
        ) {\n\
            for m in movers {\n\
                if let Some(dst) = homes.get(m.tgt.who) {\n\
                    m.p.x = dst.h.x;\n\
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
            bs_ast::item::ItemKind::System(d) if d.name.name == "chase" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("chase", decl.span),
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
    let pos = type_def_id(&resolved, "Pos");
    let home = type_def_id(&resolved, "Home");
    let target = type_def_id(&resolved, "Target");
    for d in [pos, home, target] {
        registry
            .register_component(&mut world, d, &type_map, &resolved.def_map)
            .expect("register");
    }

    // Home entity at x = 42.
    let home_e = registry
        .spawn_with(&mut world, home, &[("x", LeafValue::F32(42.0))])
        .expect("spawn home");
    // Mover pointing at the home entity, own pos.x = 0.
    let mover = registry
        .spawn_with(&mut world, pos, &[("x", LeafValue::F32(0.0))])
        .expect("spawn mover");
    registry
        .insert_component(
            &mut world,
            mover,
            target,
            &[("who", LeafValue::Entity(home_e))],
        )
        .expect("insert target");

    // A second mover targeting an entity with no `Home` (points at itself, which
    // isn't in the `homes` query) — `get` returns None, so its pos.x stays 0.
    let stray = registry
        .spawn_with(&mut world, pos, &[("x", LeafValue::F32(7.0))])
        .expect("spawn stray");
    registry
        .insert_component(
            &mut world,
            stray,
            target,
            &[("who", LeafValue::Entity(stray))],
        )
        .expect("insert stray target");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "chase",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // mover.p.x should now equal the home entity's Home.x (42).
    let x = read
        .read_component_field(&world, mover, pos, "x")
        .expect("read mover pos.x");
    assert_eq!(x, LeafValue::F32(42.0), "mover chased home's x via get");

    // stray's get(self) missed the `homes` query → None → pos.x unchanged (7).
    let sx = read
        .read_component_field(&world, stray, pos, "x")
        .expect("read stray pos.x");
    assert_eq!(
        sx,
        LeafValue::F32(7.0),
        "stray's get missed → None → unchanged"
    );
}
