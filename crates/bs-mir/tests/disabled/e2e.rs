//! End-to-end test: source → AST → resolve → MIR → VM bytecode → execution.

use std::collections::HashMap;

use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_types::TypeChecker;
use bs_vm::{HostArena, Vm};

fn compile_module(src: &str) -> Vec<bs_vm::Chunk> {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let mut fn_decls: Vec<&bs_ast::item::FnDecl> = Vec::new();
    for item in &module.items {
        if let bs_ast::item::ItemKind::Fn(fn_decl) = &item.kind {
            fn_decls.push(fn_decl);
        }
    }
    if let Some(main_idx) = fn_decls.iter().position(|f| f.name.name == "main")
        && main_idx != 0
    {
        fn_decls.swap(0, main_idx);
    }

    let mut fn_table: HashMap<DefId, u32> = HashMap::new();
    for (idx, fn_decl) in fn_decls.iter().enumerate() {
        let path = bs_ast::ident::Path::single(&fn_decl.name.name, fn_decl.span);
        if let Some(PathResolution::Resolved(def_id)) =
            resolved.def_map.resolve_path(Namespace::Value, &path)
        {
            fn_table.insert(def_id, idx as u32);
        }
    }

    let mut chunks: Vec<bs_vm::Chunk> = Vec::new();
    for fn_decl in &fn_decls {
        let body = MirBuilder::build_typed(fn_decl, &type_map, &resolved.def_map);
        let chunk = compile_body(&body, &fn_table, Some(&resolved.def_map));
        chunks.push(chunk);
    }
    chunks
}

#[test]
fn simple_arithmetic_e2e() {
    let src = r#"
        fn main() { 1 + 2 * 3 }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(7));
}

#[test]
fn operator_precedence() {
    let src = r#"
        fn main() { 48 - 36 * (48 / 36) }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(12));
}

#[test]
fn loop_sum_e2e() {
    let src = r#"
        fn main() {
            let sum = 0;
            let i = 0;
            while i < 10 { sum = sum + i; i = i + 1; }
            sum
        }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(45));
}

#[test]
fn nested_loop() {
    let src = r#"
        fn main() {
            let count = 0;
            let i = 0;
            while i < 3 {
                let j = 0;
                while j < 3 { count = count + 1; j = j + 1; }
                i = i + 1;
            }
            count
        }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(9));
}

#[test]
fn factorial_recursive() {
    let src = r#"
        fn main() { fact(5) }
        fn fact(n: i32) -> i32 {
            if n <= 1 { return 1; }
            return n * fact(n - 1);
        }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(120));
}

#[test]
fn gcd_recursive() {
    let src = r#"
        fn main() { gcd(48, 36) }
        fn gcd(a: i32, b: i32) -> i32 {
            if b == 0 { return a; }
            return gcd(b, a - b * (a / b));
        }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(12));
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
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(8));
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
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(9));
}

#[test]
fn fib_compiles_and_runs() {
    let src = r#"
        fn main() { fib(10) }
        fn fib(n: i32) -> i32 {
            if n <= 1 { return n; }
            return fib(n - 1) + fib(n - 2);
        }
    "#;
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(55));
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
    let chunks = compile_module(src);
    let host = HostArena::new();
    let mut vm = Vm::new(chunks, host);
    assert_eq!(vm.run().unwrap().as_i32(), Some(92));
}
