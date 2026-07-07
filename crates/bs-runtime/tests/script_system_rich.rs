//! Broad end-to-end coverage of the `ScriptSystem` scheduler path, using
//! **script-defined** components/resources (no Rust types).
//!
//! Each test compiles a BevyScript system, wraps it as a [`ScriptSystem`], and
//! lets a real Bevy [`Schedule`] drive it against a real [`World`]. Between them
//! they exercise the features implemented on the system side:
//!
//! - multi-field query rows (`&mut` + `&` + `entity: Entity`),
//! - `where` filters (`With` / `Without`) that select disjoint entity sets,
//! - `resource` params (read-only, and `mut` which forces `EXCLUSIVE`),
//! - resource + query in one system,
//! - conditional (`if`) and arithmetic bodies,
//! - several `ScriptSystem`s (and a native system) co-scheduled in one run.

use std::collections::HashMap;

use bevy_ecs::prelude::*;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::system::{IntoSystem, System, SystemStateFlags};
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, LeafValue, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

// ---- Compilation harness ----

/// A compiled module: its chunk-per-system, the resolved module, and type map.
struct Compiled {
    resolved: bs_resolve::ResolvedModule,
    type_map: TypeMap,
    chunks: HashMap<String, bs_vm::Chunk>,
}

fn compile(src: &str, systems: &[&str]) -> Compiled {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let mut chunks = HashMap::new();
    for name in systems {
        let decl = module
            .items
            .iter()
            .find_map(|item| match &item.kind {
                bs_ast::item::ItemKind::System(d) if &d.name.name == name => Some(d),
                _ => None,
            })
            .expect("system not found");
        let body = MirBuilder::build_system(decl, &type_map, &resolved.def_map);
        let chunk = compile_body(
            &body,
            &HashMap::new(),
            Some(&resolved.def_map),
            Some(&type_map),
            &HashMap::new(),
            &HashMap::new(),
        );
        chunks.insert((*name).to_string(), chunk);
    }
    Compiled {
        resolved,
        type_map,
        chunks,
    }
}

fn value_def_id(resolved: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = resolved.def_map.resolve_path(Namespace::Value, &p).unwrap();
    id
}

fn type_def_id(resolved: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = resolved.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

impl Compiled {
    /// Register the named script types as components in `world`/`registry`.
    fn register_components(
        &self,
        world: &mut World,
        registry: &mut ComponentRegistry,
        names: &[&str],
    ) {
        for name in names {
            registry
                .register_component(
                    world,
                    type_def_id(&self.resolved, name),
                    &self.type_map,
                    &self.resolved.def_map,
                )
                .unwrap_or_else(|e| panic!("register component {name}: {e}"));
        }
    }

    /// Register the named script types as resources in `world`/`registry`.
    fn register_resources(
        &self,
        world: &mut World,
        registry: &mut ComponentRegistry,
        names: &[&str],
    ) {
        for name in names {
            registry
                .register_resource(
                    world,
                    type_def_id(&self.resolved, name),
                    &self.type_map,
                    &self.resolved.def_map,
                )
                .unwrap_or_else(|e| panic!("register resource {name}: {e}"));
        }
    }

    fn script_system(&self, name: &str, registry: ComponentRegistry) -> ScriptSystem {
        let sys_id = value_def_id(&self.resolved, name);
        let sig = self.type_map.system_sigs.get(&sys_id).expect("sig").clone();
        ScriptSystem::new(
            name,
            vec![self.chunks.get(name).expect("compiled chunk").clone()],
            sig,
            registry,
            IntrinsicRegistry::with_builtins(),
            Vec::new(),
        )
    }
}

/// Read an `f32` component field back out of the World.
fn read_f32(
    registry: &ComponentRegistry,
    world: &World,
    e: Entity,
    def: DefId,
    field: &str,
) -> f32 {
    match registry
        .read_component_field(world, e, def, field)
        .expect("read field")
    {
        LeafValue::F32(v) => v,
        other => panic!("expected f32, got {other:?}"),
    }
}

// ---- Tests ----

/// A query with a `&mut`, a `&`, and an `entity` field, plus arithmetic and a
/// conditional body: subtract armor from health, clamping at zero.
#[test]
fn multi_field_query_with_conditional_body() {
    let src = include_str!("fixtures/apply_wear.bs");
    let c = compile(src, &["apply_wear"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_components(&mut world, &mut reg, &["Health", "Armor"]);
    let health = type_def_id(&c.resolved, "Health");
    let armor = type_def_id(&c.resolved, "Armor");

    // (health, armor) → expected after one tick. Each entity carries both.
    let specs = [(100.0_f32, 5.0_f32), (8.0, 10.0), (30.0, 30.0)];
    let entities: Vec<Entity> = specs
        .iter()
        .map(|&(h, a)| {
            let e = reg
                .spawn_with(&mut world, health, &[("value", LeafValue::F32(h))])
                .unwrap();
            reg.insert_component(&mut world, e, armor, &[("amount", LeafValue::F32(a))])
                .unwrap();
            e
        })
        .collect();

    let read = reg.clone();
    let mut schedule = Schedule::default();
    schedule.add_systems(c.script_system("apply_wear", reg));
    schedule.run(&mut world);

    // 100-5=95; 8<10 → clamp to 0; 30-30=0.
    let expected = [95.0_f32, 0.0, 0.0];
    for (i, &e) in entities.iter().enumerate() {
        assert_eq!(
            read_f32(&read, &world, e, health, "value"),
            expected[i],
            "row {i}"
        );
    }
}

/// `where` filters select disjoint entity sets: only non-`Invulnerable`
/// entities are decayed. Also proves a marker (zero-field) component filter.
#[test]
fn where_filter_excludes_marked_entities() {
    let src = include_str!("fixtures/decay_where_invulnerable.bs");
    let c = compile(src, &["decay"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_components(&mut world, &mut reg, &["Health", "Invulnerable"]);
    let health = type_def_id(&c.resolved, "Health");
    let invuln = type_def_id(&c.resolved, "Invulnerable");

    let mortal = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(10.0))])
        .unwrap();
    let god = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(10.0))])
        .unwrap();
    reg.insert_component(&mut world, god, invuln, &[]).unwrap();

    let read = reg.clone();
    let mut schedule = Schedule::default();
    schedule.add_systems(c.script_system("decay", reg));
    schedule.run(&mut world);
    schedule.run(&mut world);

    assert_eq!(read_f32(&read, &world, mortal, health, "value"), 8.0);
    assert_eq!(
        read_f32(&read, &world, god, health, "value"),
        10.0,
        "filtered out"
    );
}

/// A read-only `resource` combined with a query in one system: the resource's
/// falloff scales the per-entity decay. Read-only resource → not exclusive.
#[test]
fn resource_read_drives_query() {
    let src = include_str!("fixtures/decay_with_config.bs");
    let c = compile(src, &["decay"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_components(&mut world, &mut reg, &["Health"]);
    c.register_resources(&mut world, &mut reg, &["Config"]);
    let health = type_def_id(&c.resolved, "Health");
    let config = type_def_id(&c.resolved, "Config");

    reg.insert_resource_with(&mut world, config, &[("falloff", LeafValue::F32(2.5))])
        .unwrap();
    let e = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(10.0))])
        .unwrap();

    let read = reg.clone();
    let sys = c.script_system("decay", reg);
    // A read-only resource must NOT force exclusivity.
    assert!(
        System::flags(&sys) == SystemStateFlags::empty(),
        "read-only resource system runs in parallel"
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(sys);
    schedule.run(&mut world);
    schedule.run(&mut world);

    assert_eq!(read_f32(&read, &world, e, health, "value"), 5.0);
    // Resource must be untouched.
    match read.read_resource_field(&world, config, "falloff").unwrap() {
        LeafValue::F32(v) => assert_eq!(v, 2.5),
        other => panic!("expected f32, got {other:?}"),
    }
}

/// A `resource mut` system: writes the resource back through the World, and
/// reports `EXCLUSIVE` (mutable resource access needs whole-world access).
#[test]
fn resource_mut_writes_back_and_is_exclusive() {
    let src = include_str!("fixtures/bump_tally.bs");
    let c = compile(src, &["bump"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_resources(&mut world, &mut reg, &["Tally"]);
    let tally = type_def_id(&c.resolved, "Tally");
    reg.insert_resource_with(&mut world, tally, &[("total", LeafValue::U32(0))])
        .unwrap();

    let read = reg.clone();
    let sys = c.script_system("bump", reg);
    assert!(
        System::flags(&sys) == SystemStateFlags::EXCLUSIVE,
        "mutable resource forces exclusive scheduling"
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(sys);
    schedule.run(&mut world);
    schedule.run(&mut world);
    schedule.run(&mut world);

    match read.read_resource_field(&world, tally, "total").unwrap() {
        LeafValue::U32(v) => assert_eq!(v, 30),
        other => panic!("expected u32, got {other:?}"),
    }
}

/// Two `ScriptSystem`s plus a native Bevy system, all in one schedule, driven
/// together — proves script systems co-schedule with each other and with
/// hand-written systems.
#[test]
fn multiple_script_and_native_systems_coschedule() {
    let src = include_str!("fixtures/decay_and_regen.bs");
    let c = compile(src, &["decay", "regen"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_components(&mut world, &mut reg, &["Health", "Armor"]);
    let health = type_def_id(&c.resolved, "Health");
    let armor = type_def_id(&c.resolved, "Armor");

    let e = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(10.0))])
        .unwrap();
    reg.insert_component(&mut world, e, armor, &[("amount", LeafValue::F32(3.0))])
        .unwrap();

    // A native system to prove co-scheduling with hand-written systems.
    #[derive(Resource, Default)]
    struct Ran(u32);
    world.init_resource::<Ran>();
    fn native(mut ran: ResMut<Ran>) {
        ran.0 += 1;
    }

    let read = reg.clone();
    let mut schedule = Schedule::default();
    schedule.add_systems((
        c.script_system("decay", reg.clone()),
        c.script_system("regen", reg),
        IntoSystem::into_system(native),
    ));
    schedule.run(&mut world);

    // Both writers touch Health; net effect after one tick: -1 (decay) +3 (regen).
    assert_eq!(read_f32(&read, &world, e, health, "value"), 12.0);
    assert_eq!(world.resource::<Ran>().0, 1);
}

/// A `where Dead` filter (`With`): only dead entities are processed. Proves the
/// positive-filter path (`with_id`) end to end.
#[test]
fn with_filter_selects_marked_entities() {
    let src = include_str!("fixtures/zero_out_dead.bs");
    let c = compile(src, &["zero_out"]);

    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    c.register_components(&mut world, &mut reg, &["Health", "Dead"]);
    let health = type_def_id(&c.resolved, "Health");
    let dead = type_def_id(&c.resolved, "Dead");

    let alive = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(7.0))])
        .unwrap();
    let dead_e = reg
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(7.0))])
        .unwrap();
    reg.insert_component(&mut world, dead_e, dead, &[]).unwrap();

    let read = reg.clone();
    let mut schedule = Schedule::default();
    schedule.add_systems(c.script_system("zero_out", reg));
    schedule.run(&mut world);

    assert_eq!(
        read_f32(&read, &world, alive, health, "value"),
        7.0,
        "not Dead"
    );
    assert_eq!(
        read_f32(&read, &world, dead_e, health, "value"),
        0.0,
        "Dead"
    );
}
