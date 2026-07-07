//! Black-box tests for the host reflect access path: projection
//! (`Op::HostFieldIdx`) + typed leaf read/write (`Op::HostReadLeaf` /
//! `Op::HostWriteLeaf`).
//!
//! These exercise single-downcast leaf access and nested projection against
//! real `Reflect` values held in the `HostArena`, including the reflect-only
//! leaf types (`Entity`) and a scalar the old cascade missed (`u8`).

use bevy_ecs::entity::Entity;
use bevy_reflect::Reflect;
use bs_runtime::HostArena;
use bs_vm::value::{decode_f32, decode_u8};
use bs_vm::{Chunk, LeafType, Op, Vm, VmError};

/// Build a root `HostRef` for an arena slot, run a single-chunk program with
/// that ref handle pre-pushed, and return the top of stack.
fn run_on_root(mut host: HostArena, arena_idx: u32, ops: Vec<Op>) -> Result<u64, VmError> {
    let root = host.make_root_ref(arena_idx);
    let mut chunk = Chunk::new();
    for op in ops {
        chunk.push_op(op);
    }
    let mut vm = Vm::new(vec![chunk], host);
    vm.push(root as u64);
    vm.run()
}

#[test]
fn read_leaf_f32() {
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(12.5_f32));

    let result = run_on_root(
        host,
        idx,
        vec![Op::HostReadLeaf { ty: LeafType::F32 }, Op::Return],
    )
    .expect("run");
    assert_eq!(decode_f32(result), 12.5);
}

#[test]
fn read_leaf_u8() {
    // u8 was missing from the old downcast cascade — verify it round-trips.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(200_u8));

    let result = run_on_root(
        host,
        idx,
        vec![Op::HostReadLeaf { ty: LeafType::U8 }, Op::Return],
    )
    .expect("run");
    assert_eq!(decode_u8(result), 200);
}

#[test]
fn read_leaf_entity() {
    // Entity is a reflect-only LeafType (not a ValType).
    let entity = Entity::from_bits(0x0000_0001_0000_002A);
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(entity));

    let result = run_on_root(
        host,
        idx,
        vec![
            Op::HostReadLeaf {
                ty: LeafType::Entity,
            },
            Op::Return,
        ],
    )
    .expect("run");
    assert_eq!(Entity::from_bits(result), entity);
}

#[derive(Reflect)]
struct Health {
    value: f32,
    max: f32,
}

#[test]
fn project_struct_field_then_read() {
    // health.value — project field 0 of a struct, then read the f32 leaf.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Health {
        value: 75.0,
        max: 100.0,
    }));

    let result = run_on_root(
        host,
        idx,
        vec![
            Op::HostFieldIdx { field: 0 },
            Op::HostReadLeaf { ty: LeafType::F32 },
            Op::Return,
        ],
    )
    .expect("run");
    assert_eq!(decode_f32(result), 75.0);
}

#[test]
fn project_struct_field_then_write() {
    // health.value = 42.0 — project field 0, write the f32 leaf, then read back.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Health {
        value: 75.0,
        max: 100.0,
    }));
    let root = host.make_root_ref(idx);

    let mut chunk = Chunk::new();
    let c42 = chunk.add_const(bs_vm::ConstValue::F32(42.0));
    let c_root = chunk.add_const(bs_vm::ConstValue::U32(root));
    // Write: [ref, value]
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::Const(c42));
    chunk.push_op(Op::HostWriteLeaf { ty: LeafType::F32 });
    // Read back: project a fresh ref from the same root.
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::HostReadLeaf { ty: LeafType::F32 });
    chunk.push_op(Op::Return);

    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().expect("run");
    assert_eq!(decode_f32(result), 42.0);
}

#[derive(Reflect)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[derive(Reflect)]
struct Transform {
    translation: Vec3,
    scale: f32,
}

#[test]
fn nested_projection_two_levels() {
    // transform.translation.y — project field 0 (translation), then field 1 (y).
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Transform {
        translation: Vec3 {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        },
        scale: 1.0,
    }));

    let result = run_on_root(
        host,
        idx,
        vec![
            Op::HostFieldIdx { field: 0 }, // translation
            Op::HostFieldIdx { field: 1 }, // .y
            Op::HostReadLeaf { ty: LeafType::F32 },
            Op::Return,
        ],
    )
    .expect("run");
    assert_eq!(decode_f32(result), 2.0);
}

#[test]
fn read_leaf_type_mismatch_errors() {
    // Entry is f32 but we ask for U8 — must error, not silently return 0.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(3.0_f32));

    let err = run_on_root(
        host,
        idx,
        vec![Op::HostReadLeaf { ty: LeafType::U8 }, Op::Return],
    )
    .unwrap_err();
    assert!(matches!(err, VmError::HostError(_)), "got {err:?}");
}

#[test]
fn unsupported_aggregate_leaf_errors() {
    // A struct is not a leaf scalar — reading it directly must reject.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Health {
        value: 1.0,
        max: 2.0,
    }));

    let err = run_on_root(
        host,
        idx,
        vec![Op::HostReadLeaf { ty: LeafType::F32 }, Op::Return],
    )
    .unwrap_err();
    assert!(matches!(err, VmError::HostError(_)), "got {err:?}");
}

#[test]
fn project_out_of_range_errors() {
    // Health has 2 fields; projecting field 5 then reading must error.
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Health {
        value: 1.0,
        max: 2.0,
    }));

    let err = run_on_root(
        host,
        idx,
        vec![
            Op::HostFieldIdx { field: 5 },
            Op::HostReadLeaf { ty: LeafType::F32 },
            Op::Return,
        ],
    )
    .unwrap_err();
    assert!(matches!(err, VmError::HostError(_)), "got {err:?}");
}

#[derive(Reflect, PartialEq, Debug)]
enum Faction {
    Player,
    Enemy,
    Neutral,
}

#[test]
fn host_enum_read_variant() {
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Faction::Enemy));

    let result = run_on_root(host, idx, vec![Op::HostVariant, Op::Return]).expect("run");
    assert_eq!(result as u32, 1); // Enemy is variant index 1
}

#[test]
fn host_enum_set_unit_variant_roundtrip() {
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(Faction::Player));
    let root = host.make_root_ref(idx);

    // Set to Neutral (index 2), then read the variant back.
    let mut chunk = Chunk::new();
    let c_root = chunk.add_const(bs_vm::ConstValue::U32(root));
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostSetVariant { variant: 2 });
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostVariant);
    chunk.push_op(Op::Return);

    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().expect("run");
    assert_eq!(result as u32, 2);
}

#[test]
fn script_enum_field_set_variant_roundtrip() {
    // Mirror the runtime shape: a `DynamicStruct` (a script component) with a
    // `DynamicEnum` field (a script enum with no represented type). Project to
    // the field, set its variant by index, read it back.
    use bevy_reflect::enums::{DynamicEnum, DynamicVariant};
    use bevy_reflect::structs::DynamicStruct;

    let mut unit = DynamicStruct::default();
    unit.insert_boxed(
        "state",
        Box::new(DynamicEnum::new_with_index(0, "Idle", DynamicVariant::Unit)),
    );

    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(unit));
    let root = host.make_root_ref(idx);

    // ref = project(root, field 0 = state); set variant 1; read it back.
    let mut chunk = Chunk::new();
    let c_root = chunk.add_const(bs_vm::ConstValue::U32(root));
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::HostSetVariant { variant: 1 });
    chunk.push_op(Op::Const(c_root));
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::HostVariant);
    chunk.push_op(Op::Return);

    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().expect("run");
    assert_eq!(result as u32, 1, "script enum field switched to variant 1");
}

#[test]
fn host_variant_on_non_enum_errors() {
    let mut host = HostArena::new();
    let idx = host.insert_reflect(Box::new(3.0_f32));

    let err = run_on_root(host, idx, vec![Op::HostVariant, Op::Return]).unwrap_err();
    assert!(matches!(err, VmError::HostError(_)), "got {err:?}");
}

#[test]
fn query_cursor_iterates_rows_and_writes() {
    // Mock query source: 3 rows, each a single Health component (f32 `value`).
    let mut host = HostArena::new();
    let mut row_slots = Vec::new();
    for v in [10.0_f32, 20.0, 30.0] {
        let idx = host.insert_reflect(Box::new(Health {
            value: v,
            max: 100.0,
        }));
        row_slots.push(idx);
    }
    let rows: Vec<Vec<u32>> = row_slots.iter().map(|&s| vec![s]).collect();
    host.register_query_source(0, rows);

    // for-each: cursor = QueryIter; loop { if !QueryNext break;
    //   row.field0.value = row.field0.value * 2 }.
    // Encoded by hand: cursor in local 1, header/body/exit blocks flattened.
    let mut chunk = Chunk::new();
    chunk.local_count = 2; // local 0 = return, local 1 = cursor
    // cursor = QueryIter{0}
    chunk.push_op(Op::QueryIter { query_idx: 0 });
    chunk.push_op(Op::LocalSet(1));
    // header: (offset 2)
    chunk.push_op(Op::LocalGet(1));
    chunk.push_op(Op::QueryNext); // push has_row
    chunk.push_op(Op::JumpIfNot(0)); // patched to exit below
    let jump_exit_idx = chunk.ops.len() - 1;
    // body: value = value * 2
    // read: row.field0 -> HostRef; HostFieldIdx{0}=value; HostReadLeaf F32
    chunk.push_op(Op::LocalGet(1));
    chunk.push_op(Op::QueryRowField { field: 0 });
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::HostReadLeaf { ty: LeafType::F32 });
    let c2 = chunk.add_const(bs_vm::ConstValue::F32(2.0));
    chunk.push_op(Op::Const(c2));
    chunk.push_op(Op::F32Mul);
    // stash the product in a temp local (local 2 reserved by hand)
    // write: [ref, value] -> HostWriteLeaf. Build ref, then push value.
    // Simpler: recompute ref, then move value on top.
    // Push ref, then the value we already computed is under it — reorder by
    // stashing. Use local 2.
    chunk.local_count = 3;
    chunk.push_op(Op::LocalSet(2)); // stash product
    chunk.push_op(Op::LocalGet(1));
    chunk.push_op(Op::QueryRowField { field: 0 });
    chunk.push_op(Op::HostFieldIdx { field: 0 });
    chunk.push_op(Op::LocalGet(2)); // product on top: [ref, value]
    chunk.push_op(Op::HostWriteLeaf { ty: LeafType::F32 });
    // jump back to header
    chunk.push_op(Op::Jump(2));
    // exit:
    let exit_off = chunk.ops.len();
    chunk.push_op(Op::Unit);
    chunk.push_op(Op::Return);
    // patch the JumpIfNot to exit
    if let Op::JumpIfNot(t) = &mut chunk.ops[jump_exit_idx] {
        *t = exit_off;
    }

    let mut vm = Vm::new(vec![chunk], host);
    vm.run().expect("query run");

    // All three Health.value doubled.
    for (i, &slot) in row_slots.iter().enumerate() {
        let h = vm.host().reflect_downcast::<Health>(slot).expect("health");
        let expected = [20.0_f32, 40.0, 60.0][i];
        assert_eq!(h.value, expected, "row {i}");
    }
}

#[test]
fn script_enum_field_try_apply_roundtrip() {
    // Copy-out shape: arena DynamicStruct (switched to variant "1") applied back
    // onto a World DynamicStruct (still "Idle"), then read the variant index.
    use bevy_reflect::PartialReflect;
    use bevy_reflect::enums::{DynamicEnum, DynamicVariant};
    use bevy_reflect::structs::DynamicStruct;

    let mut world_val = DynamicStruct::default();
    world_val.insert_boxed(
        "state",
        Box::new(DynamicEnum::new_with_index(0, "Idle", DynamicVariant::Unit)),
    );

    let mut arena_val = DynamicStruct::default();
    arena_val.insert_boxed(
        "state",
        Box::new(DynamicEnum::new("1", DynamicVariant::Unit)),
    );

    world_val
        .try_apply(arena_val.as_partial_reflect())
        .expect("apply");

    use bevy_reflect::ReflectRef;
    let ReflectRef::Struct(s) = world_val.reflect_ref() else {
        panic!("not struct");
    };
    let ReflectRef::Enum(e) = s.field("state").unwrap().reflect_ref() else {
        panic!("not enum");
    };
    assert_eq!(e.variant_name(), "1", "variant name propagated");
}
