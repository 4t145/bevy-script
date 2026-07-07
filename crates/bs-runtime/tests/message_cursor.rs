//! Flywheel: message cursor semantics — a reader only sees messages written
//! since it last read (Bevy's per-reader cursor). Running the schedule twice
//! with a one-shot writer must apply the message exactly once.

use std::collections::HashMap;

use bevy_ecs::schedule::{IntoScheduleConfigs, Schedule};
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

fn compile_system(
    module: &bs_ast::item::Module,
    resolved: &bs_resolve::ResolvedModule,
    type_map: &TypeMap,
    name: &str,
) -> (bs_vm::Chunk, bs_types::SystemAccessSig) {
    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == name => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single(name, decl.span),
        )
        .unwrap();
    let body = MirBuilder::build_system(decl, type_map, &resolved.def_map);
    let chunk = compile_body(
        &body,
        &HashMap::new(),
        Some(&resolved.def_map),
        Some(type_map),
        &HashMap::new(),
        &HashMap::new(),
    );
    (
        chunk,
        type_map.system_sigs.get(&sys_id).expect("sig").clone(),
    )
}

#[test]
fn reader_cursor_reads_each_message_once() {
    // `once` writes exactly one Ping message on the FIRST frame only (guarded by
    // a `Trigger { fired }` flag it flips). `count` bumps a `Tally` per Ping it
    // reads. Over two frames, the reader must see the message exactly once.
    let src = "#[component] struct Trigger { fired: u32 }\n\
        #[resource] struct Tally { hits: u32 }\n\
        #[message] struct Ping { n: u32 }\n\
        system once(\n\
            query q { t: &mut Trigger },\n\
            writer out: Ping,\n\
        ) {\n\
            for p in q {\n\
                if p.t.fired == 0 {\n\
                    out.write(Ping { n: 1 });\n\
                    p.t.fired = 1;\n\
                }\n\
            }\n\
        }\n\
        system count(\n\
            resource mut tally: Tally,\n\
            reader inbox: Ping,\n\
        ) {\n\
            for m in inbox {\n\
                tally.hits = tally.hits + 1;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let (once_chunk, once_sig) = compile_system(&module, &resolved, &type_map, "once");
    let (count_chunk, count_sig) = compile_system(&module, &resolved, &type_map, "count");

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let trigger = type_def_id(&resolved, "Trigger");
    let tally = type_def_id(&resolved, "Tally");
    let ping = type_def_id(&resolved, "Ping");
    registry
        .register_component(&mut world, trigger, &type_map, &resolved.def_map)
        .unwrap();
    registry
        .register_resource(&mut world, tally, &type_map, &resolved.def_map)
        .unwrap();
    registry
        .register_message(&mut world, ping, &type_map, &resolved.def_map)
        .unwrap();

    registry
        .spawn_with(&mut world, trigger, &[("fired", LeafValue::U32(0))])
        .unwrap();
    registry
        .insert_resource_with(&mut world, tally, &[("hits", LeafValue::U32(0))])
        .unwrap();

    let read = registry.clone();
    let once = ScriptSystem::new(
        "once",
        vec![once_chunk],
        once_sig,
        registry.clone(),
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let count = ScriptSystem::new(
        "count",
        vec![count_chunk],
        count_sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    schedule.add_systems((once, count).chain());
    // Two frames: message written frame 1, must be counted exactly once.
    schedule.run(&mut world);
    schedule.run(&mut world);

    match read.read_resource_field(&world, tally, "hits").unwrap() {
        LeafValue::U32(v) => assert_eq!(v, 1, "message counted exactly once across two frames"),
        other => panic!("expected u32, got {other:?}"),
    }
}
