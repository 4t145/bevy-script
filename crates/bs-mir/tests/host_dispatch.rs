//! Compiler-level tests: field access on a `#[host]` type must compile to
//! host reflect opcodes (`HostFieldIdx` / `HostReadLeaf` / `HostWriteLeaf`),
//! while field access on a script-owned type stays on the linear-memory path
//! (`MemLoad*Off` / `MemStore*Off`).
//!
//! These inspect the emitted `Chunk` rather than executing it — running a host
//! field access needs a `HostRef` handle in the base local, which only the
//! (not-yet-built) World binding produces.

use std::collections::HashMap;

use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Resolver};
use bs_types::TypeChecker;
use bs_vm::{Chunk, Op};

/// Compile the single named function in `src` to a VM chunk.
fn compile_fn(src: &str, fn_name: &str) -> Chunk {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let fn_decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::Fn(d) if d.name.name == fn_name => Some(d),
            _ => None,
        })
        .expect("function not found");

    let fn_table: HashMap<DefId, u32> = HashMap::new();
    let vtable_map: HashMap<(DefId, DefId), u16> = HashMap::new();
    let import_table: HashMap<(DefId, String), u16> = HashMap::new();

    let body = MirBuilder::build_typed(fn_decl, &type_map, &resolved.def_map);
    compile_body(
        &body,
        &fn_table,
        Some(&resolved.def_map),
        Some(&type_map),
        &vtable_map,
        &import_table,
    )
}

fn has_op(chunk: &Chunk, pred: impl Fn(&Op) -> bool) -> bool {
    chunk.ops.iter().any(pred)
}

#[test]
fn host_type_field_read_emits_host_ops() {
    // Transform is #[host]; reading `t.value` must go through reflect opcodes.
    let src = r#"
        #[host]
        #[component]
        struct Health { value: f32, max: f32 }

        fn read(t: Health) -> f32 {
            return t.value;
        }
    "#;
    let chunk = compile_fn(src, "read");

    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostFieldIdx { .. })),
        "expected HostFieldIdx, ops: {:?}",
        chunk.ops
    );
    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostReadLeaf { .. })),
        "expected HostReadLeaf, ops: {:?}",
        chunk.ops
    );
    assert!(
        !has_op(&chunk, |op| matches!(
            op,
            Op::MemLoadU32Off(_) | Op::MemLoadU64Off(_) | Op::MemLoadU8Off(_)
        )),
        "host access must not emit MemLoad*, ops: {:?}",
        chunk.ops
    );
}

#[test]
fn host_type_field_write_emits_host_ops() {
    let src = r#"
        #[host]
        #[component]
        struct Health { value: f32, max: f32 }

        fn hurt(t: Health) {
            t.value = 10.0;
        }
    "#;
    let chunk = compile_fn(src, "hurt");

    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostFieldIdx { .. })),
        "expected HostFieldIdx, ops: {:?}",
        chunk.ops
    );
    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostWriteLeaf { .. })),
        "expected HostWriteLeaf, ops: {:?}",
        chunk.ops
    );
}

#[test]
fn script_type_field_stays_on_memload_path() {
    // No #[host] — plain script value type; field access uses linear memory.
    let src = r#"
        struct Health { value: f32, max: f32 }

        fn read(t: Health) -> f32 {
            return t.value;
        }
    "#;
    let chunk = compile_fn(src, "read");

    assert!(
        !has_op(&chunk, |op| matches!(
            op,
            Op::HostFieldIdx { .. } | Op::HostReadLeaf { .. }
        )),
        "script type must not emit host ops, ops: {:?}",
        chunk.ops
    );
}

#[test]
fn host_enum_match_reads_variant_via_host_variant() {
    // A #[host] enum scrutinee reads its discriminant with HostVariant, not
    // EnumGetVariant (which reads a linear-memory tag).
    let src = r#"
        #[host]
        enum Faction { Player, Enemy, Neutral }

        fn label(f: Faction) -> i32 {
            match f {
                Faction::Player => 1,
                Faction::Enemy => 2,
                Faction::Neutral => 3,
            }
        }
    "#;
    let chunk = compile_fn(src, "label");

    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostVariant)),
        "host enum match must read variant via HostVariant, ops: {:?}",
        chunk.ops
    );
    assert!(
        !has_op(&chunk, |op| matches!(op, Op::EnumGetVariant)),
        "host enum must not use the linear-memory EnumGetVariant, ops: {:?}",
        chunk.ops
    );
}

#[test]
fn host_enum_unit_rewrite_emits_set_variant() {
    // `c.faction = Faction::Neutral` on a host component with a host enum field
    // must emit HostSetVariant (reflect rewrite), not build+store a VM enum.
    let src = r#"
        #[host]
        enum Faction { Player, Enemy, Neutral }

        #[host]
        #[component]
        struct Combatant { faction: Faction }

        fn switch(c: Combatant) {
            c.faction = Faction::Neutral;
        }
    "#;
    let chunk = compile_fn(src, "switch");

    assert!(
        has_op(&chunk, |op| matches!(op, Op::HostSetVariant { variant: 2 })),
        "host enum rewrite must emit HostSetVariant, ops: {:?}",
        chunk.ops
    );
    assert!(
        !has_op(&chunk, |op| matches!(op, Op::EnumNew { .. })),
        "host enum rewrite must not build a VM enum, ops: {:?}",
        chunk.ops
    );
}

#[test]
fn script_enum_match_uses_enum_get_variant() {
    // No #[host] — script enum reads its tag from linear memory.
    let src = r#"
        enum Faction { Player, Enemy }

        fn label(f: Faction) -> i32 {
            match f {
                Faction::Player => 1,
                Faction::Enemy => 2,
            }
        }
    "#;
    let chunk = compile_fn(src, "label");

    assert!(
        has_op(&chunk, |op| matches!(op, Op::EnumGetVariant)),
        "script enum match must use EnumGetVariant, ops: {:?}",
        chunk.ops
    );
    assert!(
        !has_op(&chunk, |op| matches!(op, Op::HostVariant)),
        "script enum must not use HostVariant, ops: {:?}",
        chunk.ops
    );
}
