//! End-to-end test: source → AST → resolve → type check → MIR → typed bytecode → VM.

use std::collections::HashMap;

use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::HostArena;
use bs_types::TypeChecker;
use bs_vm::Vm;

struct CompileResult {
    chunks: Vec<bs_vm::Chunk>,
    vtables: Vec<(u16, Vec<u32>)>,
    import_keys: Vec<(String, String)>,
}

fn compile(src: &str) -> CompileResult {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let mut fn_decls: Vec<&bs_ast::item::FnDecl> = Vec::new();
    let mut impl_methods: Vec<(&bs_ast::item::ImplMethod, &bs_ast::item::ImplDecl)> = Vec::new();
    for item in &module.items {
        match &item.kind {
            bs_ast::item::ItemKind::Fn(d) => fn_decls.push(d),
            bs_ast::item::ItemKind::Impl(impl_decl) => {
                for m in &impl_decl.methods {
                    impl_methods.push((m, impl_decl));
                }
            }
            _ => {}
        }
    }
    if let Some(i) = fn_decls.iter().position(|f| f.name.name == "main")
        && i != 0
    {
        fn_decls.swap(0, i);
    }

    let mut fn_table: HashMap<DefId, u32> = HashMap::new();
    let mut idx = 0u32;
    for f in &fn_decls {
        let p = bs_ast::ident::Path::single(&f.name.name, f.span);
        if let Some(PathResolution::Resolved(id)) =
            resolved.def_map.resolve_path(Namespace::Value, &p)
        {
            fn_table.insert(id, idx);
        }
        idx += 1;
    }
    for (m, _) in &impl_methods {
        let p = bs_ast::ident::Path::single(&m.name.name, m.span);
        if let Some(PathResolution::Resolved(id)) =
            resolved.def_map.resolve_path(Namespace::Value, &p)
        {
            fn_table.insert(id, idx);
        }
        idx += 1;
    }

    let mut vtable_map: HashMap<(DefId, DefId), u16> = HashMap::new();
    for (i, (key, _)) in type_map.vtable_registry.iter().enumerate() {
        vtable_map.insert(*key, i as u16);
    }

    // Build import_table for intrinsic methods.
    let registry = bs_vm::IntrinsicRegistry::with_builtins();
    let mut import_table: HashMap<(DefId, String), u16> = HashMap::new();
    let mut import_keys: Vec<(String, String)> = Vec::new();
    for (type_def_id, method_name) in type_map.method_sigs.keys() {
        let type_name = resolved
            .def_map
            .get(*type_def_id)
            .map(|d| d.name.as_str().to_string())
            .unwrap_or_default();
        if registry.lookup(&type_name, method_name).is_some() {
            let idx = import_keys.len() as u16;
            import_keys.push((type_name, method_name.clone()));
            import_table.insert((*type_def_id, method_name.clone()), idx);
        }
    }

    let mut chunks: Vec<bs_vm::Chunk> = Vec::new();
    for f in &fn_decls {
        let body = MirBuilder::build_typed(f, &type_map, &resolved.def_map);
        chunks.push(compile_body(
            &body,
            &fn_table,
            Some(&resolved.def_map),
            Some(&type_map),
            &vtable_map,
            &import_table,
        ));
    }
    for (m, _) in &impl_methods {
        let fd = bs_ast::item::FnDecl {
            visibility: bs_ast::ident::Visibility::Private,
            name: m.name.clone(),
            type_params: m.type_params.clone(),
            params: m.params.clone(),
            ret: m.ret.clone(),
            body: m.body.clone().unwrap_or_else(|| bs_ast::stmt::Block {
                stmts: Vec::new(),
                tail: None,
                span: m.span,
            }),
            span: m.span,
        };
        let body = MirBuilder::build_typed(&fd, &type_map, &resolved.def_map);
        chunks.push(compile_body(
            &body,
            &fn_table,
            Some(&resolved.def_map),
            Some(&type_map),
            &vtable_map,
            &import_table,
        ));
    }

    let vtables = build_runtime_vtables(&type_map, &fn_table, &resolved);
    CompileResult {
        chunks,
        vtables,
        import_keys,
    }
}

fn build_runtime_vtables(
    type_map: &bs_types::TypeMap,
    fn_table: &HashMap<DefId, u32>,
    resolved: &bs_resolve::ResolvedModule,
) -> Vec<(u16, Vec<u32>)> {
    type_map
        .vtable_registry
        .iter()
        .enumerate()
        .map(|(i, ((_, _), names))| {
            let fns: Vec<u32> = names
                .iter()
                .map(|n| {
                    let p = bs_ast::ident::Path::single(n, bs_ast::span::Span::zero());
                    resolved
                        .def_map
                        .resolve_path(Namespace::Value, &p)
                        .and_then(|r| match r {
                            PathResolution::Resolved(id) => fn_table.get(&id).copied(),
                        })
                        .unwrap_or(0)
                })
                .collect();
            (i as u16, fns)
        })
        .collect()
}

fn compile_and_run(src: &str) -> u64 {
    let r = compile(src);
    let host = HostArena::new();
    let mut vm = Vm::new(r.chunks, host);
    vm.set_imports(bs_vm::IntrinsicRegistry::with_builtins().build_table(&r.import_keys));
    for (idx, methods) in &r.vtables {
        while vm.vtables_len() <= *idx as usize {
            vm.register_vtable(Vec::new());
        }
        vm.set_vtable(*idx as usize, methods.clone());
    }
    vm.run().expect("VM execution")
}

#[test]
fn simple_arithmetic() {
    let src = r#"fn main() { 1 + 2 * 3 }"#;
    assert_eq!(compile_and_run(src) as i32, 7);
}

#[test]
fn operator_precedence() {
    let src = r#"fn main() { 48 - 36 * (48 / 36) }"#;
    assert_eq!(compile_and_run(src) as i32, 12);
}

#[test]
fn loop_sum() {
    let src = r#"
        fn main() {
            let sum = 0;
            let i = 0;
            while i < 10 { sum = sum + i; i = i + 1; }
            sum
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 45);
}

#[test]
fn factorial() {
    let src = r#"
        fn main() { fact(5) }
        fn fact(n: i32) -> i32 {
            if n <= 1 { return 1; }
            return n * fact(n - 1);
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 120);
}

#[test]
fn gcd() {
    let src = r#"
        fn main() { gcd(48, 36) }
        fn gcd(a: i32, b: i32) -> i32 {
            if b == 0 { return a; }
            return gcd(b, a - b * (a / b));
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 12);
}

#[test]
fn abs_function() {
    let src = r#"
        fn abs(x: i32) -> i32 {
            if x < 0 { return 0 - x; }
            return x;
        }
        fn main() { abs(-5) + abs(3) }
    "#;
    assert_eq!(compile_and_run(src) as i32, 8);
}

#[test]
fn ackermann() {
    let src = r#"
        fn main() { ack(2, 3) }
        fn ack(m: i32, n: i32) -> i32 {
            if m == 0 { return n + 1; }
            if n == 0 { return ack(m - 1, 1); }
            return ack(m - 1, ack(m, n - 1));
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 9);
}

#[test]
fn fib() {
    let src = r#"
        fn main() { fib(10) }
        fn fib(n: i32) -> i32 {
            if n <= 1 { return n; }
            return fib(n - 1) + fib(n - 2);
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 55);
}

#[test]
fn nqueens() {
    let src = r#"
        fn abs(x: i32) -> i32 {
            if x < 0 { return 0 - x; }
            return x;
        }
        fn safe(row: i32, col: i32, queens: Vec[i32], n: i32) -> i32 {
            let i = 0;
            while i < row {
                let q = queens.index(i);
                if q == col { return 0; }
                if abs(q - col) == row - i { return 0; }
                i = i + 1;
            }
            return 1;
        }
        fn solve(row: i32, queens: Vec[i32], n: i32) -> i32 {
            if row == n { return 1; }
            let count = 0;
            let col = 0;
            while col < n {
                if safe(row, col, queens, n) == 1 {
                    queens.set_mut(row, col);
                    count = count + solve(row + 1, queens, n);
                }
                col = col + 1;
            }
            return count;
        }
        fn main() {
            let queens = vec!(0, 0, 0, 0, 0, 0, 0, 0);
            solve(0, queens, 8)
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 92);
}

#[test]
fn enum_unit_variant_match() {
    let src = r#"
        enum Faction { Player, Enemy, Neutral }
        fn main() -> i32 {
            let f = Faction::Enemy;
            match f {
                Faction::Player => 1,
                Faction::Enemy => 2,
                Faction::Neutral => 3,
            }
        }
    "#;
    assert_eq!(compile_and_run(src) as i32, 2);
}

#[test]
fn enum_tuple_variant_payload() {
    let src = r#"
        enum Shape { Circle(f32), Rect(f32, f32) }
        fn area(s: Shape) -> f32 {
            match s {
                Shape::Circle(r) => r * r * 3.0,
                Shape::Rect(w, h) => w * h,
            }
        }
        fn main() -> f32 {
            area(Shape::Rect(2.0, 3.0))
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 6.0);
}

#[test]
fn enum_tuple_variant_single_field() {
    let src = r#"
        enum Shape { Circle(f32), Rect(f32, f32) }
        fn area(s: Shape) -> f32 {
            match s {
                Shape::Circle(r) => r * r,
                Shape::Rect(w, h) => w * h,
            }
        }
        fn main() -> f32 {
            area(Shape::Circle(4.0))
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 16.0);
}

#[test]
fn enum_named_variant() {
    let src = r#"
        enum Shape { Line { x: f32, y: f32 }, Dot }
        fn sum(s: Shape) -> f32 {
            match s {
                Shape::Line { x, y } => x + y,
                Shape::Dot => 0.0,
            }
        }
        fn main() -> f32 {
            sum(Shape::Line { x: 3.0, y: 4.0 })
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 7.0);
}

#[test]
fn float_infer_let_annotation() {
    let src = r#"
        fn main() -> f32 {
            let x: f32 = 1.5;
            x + 0.5
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 2.0);
}

#[test]
fn float_infer_fn_param_and_return() {
    let src = r#"
        fn scale(v: f32) -> f32 {
            return v * 2.0;
        }
        fn main() -> f32 {
            scale(3.0)
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 6.0);
}

#[test]
fn float_infer_struct_field() {
    // The untyped `1.5` adopts field `x`'s f32 type; reading it back yields
    // exactly 1.5 (would be a garbled f64-bit-pattern-as-f32 if inferred wrong).
    let src = r#"
        struct P { x: f32, y: f32 }
        fn main() -> f32 {
            let p = P { x: 1.5, y: 2.5 };
            p.x
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 1.5);
}

#[test]
fn arithmetic_on_struct_float_fields() {
    // `p.x + p.y` must pick F32Add (not I32Add) by resolving the field type
    // through the projection.
    let src = r#"
        struct P { x: f32, y: f32 }
        fn main() -> f32 {
            let p = P { x: 1.5, y: 2.5 };
            p.x + p.y
        }
    "#;
    assert_eq!(f32::from_bits(compile_and_run(src) as u32), 4.0);
}

#[test]
fn float_default_f64_without_context() {
    let src = r#"fn main() -> f64 { 2.5 + 1.5 }"#;
    assert_eq!(f64::from_bits(compile_and_run(src)), 4.0);
}

#[test]
fn vtable_dispatch_manual() {
    // Manually construct vtable + fat pointer to verify the mechanism.
    use bs_vm::value::encode_fat_ptr;
    use bs_vm::{Chunk, ConstValue, Op};

    // Chunk 1: adder(self, x, y) -> x + y
    let mut add_chunk = Chunk::new();
    add_chunk.push_op(Op::LocalGet(2)); // x
    add_chunk.push_op(Op::LocalGet(3)); // y
    add_chunk.push_op(Op::I32Add);
    add_chunk.push_op(Op::LocalSet(0));
    add_chunk.push_op(Op::LocalGet(0));
    add_chunk.push_op(Op::Return);
    add_chunk.local_count = 4;

    // Chunk 2: mul(self, x, y) -> x * y
    let mut mul_chunk = Chunk::new();
    mul_chunk.push_op(Op::LocalGet(2));
    mul_chunk.push_op(Op::LocalGet(3));
    mul_chunk.push_op(Op::I32Mul);
    mul_chunk.push_op(Op::LocalSet(0));
    mul_chunk.push_op(Op::LocalGet(0));
    mul_chunk.push_op(Op::Return);
    mul_chunk.local_count = 4;

    // Chunk 0: main — push fat_ptr + args, CallIndirect.
    let mut main_chunk = Chunk::new();
    let c3 = main_chunk.add_const(ConstValue::I32(3));
    let c4 = main_chunk.add_const(ConstValue::I32(4));
    main_chunk.push_op(Op::Const(c3)); // arg0
    main_chunk.push_op(Op::Const(c4)); // arg1
    main_chunk.push_op(Op::CallIndirect {
        method_idx: 0,
        argc: 2,
    });
    main_chunk.push_op(Op::Return);
    main_chunk.local_count = 0;

    // Test Adder: 3 + 4 = 7
    let host = HostArena::new();
    let mut vm = Vm::new(
        vec![main_chunk.clone(), add_chunk.clone(), mul_chunk.clone()],
        host,
    );
    let adder_vt = vm.register_vtable(vec![1]);
    vm.push(encode_fat_ptr(0, adder_vt));
    assert_eq!(vm.run().unwrap() as i32, 7);

    // Test Mul: 3 * 4 = 12
    let host2 = HostArena::new();
    let mut vm2 = Vm::new(vec![main_chunk, add_chunk, mul_chunk], host2);
    vm2.register_vtable(vec![1]); // vtable 0 (unused)
    let mul_vt = vm2.register_vtable(vec![2]);
    vm2.push(encode_fat_ptr(0, mul_vt));
    assert_eq!(vm2.run().unwrap() as i32, 12);
}
