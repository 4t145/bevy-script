//! White-box tests for MIR lowering.
//!
//! These tests parse source code, build MIR, and verify the MIR structure
//! — basic blocks, statements, terminators, local declarations.

use bs_ast::expr::{BinaryOp, UnaryOp};
use bs_ast::item::{FnDecl, ItemKind};
use bs_ast::parser::parse;

use crate::mir::lower::MirBuilder;
use crate::mir::{
    Body, BorrowKind, Local, Operand, Place, ProjectionElem, RETURN_PLACE, Rvalue, StatementKind,
    TerminatorKind,
};

/// Parse a source string into a `Module`, returning the first `fn` decl.
fn first_fn(source: &str) -> FnDecl {
    let module = parse(source).expect("parse should succeed");
    for item in &module.items {
        if let ItemKind::Fn(d) = &item.kind {
            return d.clone();
        }
    }
    panic!("source has no fn decl");
}

/// Build MIR from source (no type info).
fn build_mir(source: &str) -> Body {
    let fn_decl = first_fn(source);
    MirBuilder::build(&fn_decl)
}

/// Check if a statement is an Assign with an rvalue matching a predicate.
fn is_assign_with(stmt: &StatementKind, check: impl Fn(&Rvalue) -> bool) -> bool {
    match stmt {
        StatementKind::Assign(pair) => check(&pair.1),
        _ => false,
    }
}

/// Get the operand place from a `Use(Copy/Move(place))` Assign's RHS.
fn assign_operand_place(stmt: &StatementKind) -> Option<&Place> {
    match stmt {
        StatementKind::Assign(pair) => match &pair.1 {
            Rvalue::Use(Operand::Copy(place) | Operand::Move(place)) => Some(place),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn simple_function_has_entry_and_return() {
    let body = build_mir("fn main() { let x = 1; }");
    assert!(
        !body.blocks.is_empty(),
        "body should have at least one block"
    );
    let entry = body.entry;
    let terminator = &body.block(entry).terminator;
    assert!(
        matches!(terminator.kind, TerminatorKind::Return),
        "entry block should end with Return, got: {:?}",
        terminator.kind
    );
}

#[test]
fn return_value_local_exists() {
    let body = build_mir("fn main() { let x = 1; }");
    let decl = body.local_decl(RETURN_PLACE);
    assert_eq!(decl.name, "_return");
}

#[test]
fn params_are_registered_as_locals() {
    let body = build_mir("fn add(a: i32, b: i32) { a + b; }");
    assert_eq!(body.arg_count, 2);
    let a = body.local_decl(Local(1));
    let b = body.local_decl(Local(2));
    assert_eq!(a.name, "a");
    assert_eq!(b.name, "b");
    assert!(a.is_param);
    assert!(b.is_param);
}

#[test]
fn let_binding_creates_storage_live_and_assign() {
    let body = build_mir("fn main() { let x = 1; }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_storage_live = stmts.iter().any(|s| {
        matches!(&s.kind, StatementKind::StorageLive(local) if body.local_decl(*local).name == "x")
    });
    assert!(has_storage_live, "should have StorageLive for x");

    let has_assign = stmts.iter().any(|s| {
        is_assign_with(&s.kind, |rv| {
            matches!(rv, Rvalue::Use(Operand::Constant(_)))
        })
    });
    assert!(has_assign, "should have Assign with Constant");
}

#[test]
fn binary_op_lowered_to_rvalue() {
    let body = build_mir("fn main() { let x = 1; let y = 2; let z = x + y; }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_binop = stmts
        .iter()
        .any(|s| is_assign_with(&s.kind, |rv| matches!(rv, Rvalue::BinaryOp(_, _))));
    assert!(has_binop, "should have BinaryOp rvalue for x + y");
}

#[test]
fn borrow_lowered_to_ref_rvalue() {
    let body = build_mir("fn main() { let x = 1; let r = &x; }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_ref = stmts
        .iter()
        .any(|s| is_assign_with(&s.kind, |rv| matches!(rv, Rvalue::Ref(_, _))));
    assert!(has_ref, "should have Ref rvalue for &x");
}

#[test]
fn mut_borrow_lowered_to_mut_ref() {
    let body = build_mir("fn main() { let mut x = 1; let r = &mut x; }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_mut_ref = stmts.iter().any(|s| {
        is_assign_with(&s.kind, |rv| {
            matches!(rv, Rvalue::Ref(BorrowKind::Mutable, _))
        })
    });
    assert!(has_mut_ref, "should have Mutable Ref rvalue for &mut x");
}

#[test]
fn if_creates_switch_terminator() {
    let body = build_mir("fn main() { if true { 1; } else { 2; } }");
    let entry = body.entry;
    let terminator = &body.block(entry).terminator;
    assert!(
        matches!(&terminator.kind, TerminatorKind::SwitchInt { .. }),
        "if should create SwitchInt terminator, got: {:?}",
        terminator.kind
    );
}

#[test]
fn while_creates_loop_blocks() {
    let body = build_mir("fn main() { while true { 1; } }");
    assert!(
        body.blocks.len() > 2,
        "while should create multiple blocks, got {}",
        body.blocks.len()
    );
    let has_switch = body
        .blocks
        .iter()
        .any(|b| matches!(&b.terminator.kind, TerminatorKind::SwitchInt { .. }));
    assert!(has_switch, "while should have a SwitchInt terminator");
}

#[test]
fn return_statement_creates_return_terminator() {
    let body = build_mir("fn main() { return; }");
    let entry = body.entry;
    let terminator = &body.block(entry).terminator;
    assert!(
        matches!(terminator.kind, TerminatorKind::Return),
        "return should create Return terminator"
    );
}

#[test]
fn break_creates_break_terminator() {
    let body = build_mir("fn main() { loop { break; } }");
    let has_break = body
        .blocks
        .iter()
        .any(|b| matches!(&b.terminator.kind, TerminatorKind::Break { .. }));
    assert!(has_break, "break should create Break terminator");
}

#[test]
fn continue_creates_continue_terminator() {
    let body = build_mir("fn main() { while true { continue; } }");
    let has_continue = body
        .blocks
        .iter()
        .any(|b| matches!(&b.terminator.kind, TerminatorKind::Continue { .. }));
    assert!(has_continue, "continue should create Continue terminator");
}

#[test]
fn match_creates_switch_with_targets() {
    let body = build_mir("fn main() { match 1 { 1 => { 10; }, 2 => { 20; }, _ => { 0; } } }");
    let entry = body.entry;
    let terminator = &body.block(entry).terminator;
    if let TerminatorKind::SwitchInt { targets, .. } = &terminator.kind {
        assert!(
            targets.iter().any(|(v, _)| *v == 1),
            "should have target for value 1"
        );
        assert!(
            targets.iter().any(|(v, _)| *v == 2),
            "should have target for value 2"
        );
    } else {
        panic!("match should create SwitchInt, got: {:?}", terminator.kind);
    }
}

#[test]
fn temp_variables_are_registered() {
    let body = build_mir("fn main() { let x = 1 + 2; }");
    let user_count = body
        .local_decls
        .iter()
        .filter(|d| !d.is_param && d.name != "_return" && !d.name.is_empty())
        .count();
    assert!(
        user_count >= 1,
        "should have at least one user variable, got {}",
        user_count
    );

    let temp_count = body
        .local_decls
        .iter()
        .filter(|d| d.name.is_empty() && !d.is_param)
        .count();
    assert!(
        temp_count >= 1,
        "should have at least one temp variable for 1+2, got {}",
        temp_count
    );
}

#[test]
fn nested_expression_creates_multiple_temps() {
    let body = build_mir("fn main() { let a = 1; let b = 2; let c = 3; let d = a + b + c; }");
    let temp_count = body
        .local_decls
        .iter()
        .filter(|d| d.name.is_empty() && !d.is_param)
        .count();
    assert!(
        temp_count >= 2,
        "nested expression should create at least 2 temps, got {}",
        temp_count
    );
}

#[test]
fn field_access_creates_projection() {
    let body = build_mir("fn main() { let x = foo(); let y = x.field; }");
    let has_field_access = body.blocks.iter().any(|block| {
        block.statements.iter().any(|s| {
            assign_operand_place(&s.kind).is_some_and(|place| {
                place
                    .projection
                    .iter()
                    .any(|p| matches!(p, ProjectionElem::Field(_)))
            })
        })
    });
    assert!(
        has_field_access,
        "field access should create a Place with Field projection"
    );
}

#[test]
fn tuple_index_creates_projection() {
    let body = build_mir("fn main() { let x = foo(); let y = x.0; }");
    let has_tuple_index = body.blocks.iter().any(|block| {
        block.statements.iter().any(|s| {
            assign_operand_place(&s.kind).is_some_and(|place| {
                place
                    .projection
                    .iter()
                    .any(|p| matches!(p, ProjectionElem::TupleIndex(_)))
            })
        })
    });
    assert!(
        has_tuple_index,
        "tuple index should create a Place with TupleIndex projection"
    );
}

#[test]
fn deref_creates_projection() {
    let body = build_mir("fn main() { let x = foo(); let y = *x; }");
    let has_deref = body.blocks.iter().any(|block| {
        block.statements.iter().any(|s| {
            assign_operand_place(&s.kind).is_some_and(|place| {
                place
                    .projection
                    .iter()
                    .any(|p| matches!(p, ProjectionElem::Deref))
            })
        })
    });
    assert!(
        has_deref,
        "deref should create a Place with Deref projection"
    );
}

// ===== MIR pretty printer 审查测试 =====
//
// 这些测试打印复杂源码的 MIR，用于人工评审 lowering 质量。

#[test]
fn print_simple_function() {
    let body = build_mir("fn add(x: i32, y: i32) { x + y; }");
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_borrow_and_mutate() {
    let body = build_mir(
        "fn main() {
            let mut x = 5;
            let r = &x;
            r;
            x = 10;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_if_else() {
    let body = build_mir(
        "fn main() {
            let x = 5;
            if x > 0 {
                let y = 1;
            } else {
                let y = 2;
            }
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_while_loop() {
    let body = build_mir(
        "fn main() {
            let mut x = 10;
            while x > 0 {
                x = x - 1;
            }
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_nested_borrow() {
    let body = build_mir(
        "fn main() {
            let mut x = 5;
            let r1 = &x;
            let r2 = &r1;
            r2;
            r1;
            x = 10;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_deref_write() {
    let body = build_mir(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            *r = 10;
            r;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_match() {
    let body = build_mir(
        "fn main() {
            let x = 5;
            match x {
                1 => { let a = 10; }
                2 => { let b = 20; }
                _ => { let c = 0; }
            }
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_function_call() {
    let body = build_mir(
        "fn main() {
            let result = foo(1, 2);
            result;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_struct_field_access() {
    let body = build_mir(
        "fn main() {
            let s = make();
            let f = s.field;
            let g = s.other;
            f;
            g;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_complex_control_flow() {
    let body = build_mir(
        "fn main() {
            let mut x = 0;
            let mut i = 0;
            while i < 10 {
                if i > 5 {
                    x = x + i;
                } else {
                    x = x - i;
                }
                i = i + 1;
            }
            x;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_disjoint_borrows() {
    let body = build_mir(
        "fn main() {
            let mut s = make();
            let r1 = &mut s.a;
            let r2 = &mut s.b;
            r1;
            r2;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

// ===== Typed MIR (build_typed) =====

/// 构建 typed MIR — 需要 TypeChecker + DefMap。
fn build_typed_mir(src: &str) -> Body {
    use bs_resolve::{Def, DefId, DefKind, DefMap, ResolvedModule, StructKind};
    use bs_types::TypeChecker;

    let module = parse(src).expect("parse should succeed");

    let mut def_map = DefMap::default();

    // 注册 primitive 类型
    for name in &[
        "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "bool", "char",
    ] {
        def_map.insert(Def {
            id: DefId(0),
            name: name.to_string(),
            kind: DefKind::Struct(StructKind::Value),
            span: bs_ast::span::Span::zero(),
        });
    }

    // 注册用户类型声明（struct + attributes）
    for item in &module.items {
        let name = match &item.kind {
            ItemKind::Struct(d) => &d.name.name,
            _ => continue,
        };
        def_map.insert(Def {
            id: DefId(0),
            name: name.clone(),
            kind: DefKind::Struct(StructKind::Value),
            span: bs_ast::span::Span::zero(),
        });
    }

    let resolved = ResolvedModule {
        def_map: def_map.clone(),
        resolutions: std::collections::HashMap::new(),
    };
    let type_map = TypeChecker::check(&module, &resolved).expect("type check should succeed");

    for item in &module.items {
        if let ItemKind::Fn(d) = &item.kind {
            return MirBuilder::build_typed(d, &type_map, &def_map);
        }
    }
    panic!("no fn found");
}

#[test]
fn print_typed_simple() {
    let body = build_typed_mir("fn add(x: i32, y: i32) -> i32 { x + y }");
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_borrow() {
    let body = build_typed_mir(
        "fn main(x: i32) {
            let r = &x;
            r;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_mut_borrow_and_deref() {
    let body = build_typed_mir(
        "fn main(x: i32) {
            let mut y = x;
            let r = &mut y;
            *r = 10;
            r;
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_if_else() {
    let body = build_typed_mir(
        "fn main(x: i32) -> i32 {
            if x > 0 {
                1
            } else {
                2
            }
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_while() {
    let body = build_typed_mir(
        "fn main() -> i32 {
            let mut x = 10;
            while x > 0 {
                x = x - 1;
            }
            x
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_match() {
    let body = build_typed_mir(
        "fn main(x: i32) -> i32 {
            match x {
                1 => { 10 }
                2 => { 20 }
                _ => { 0 }
            }
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_complex() {
    let body = build_typed_mir(
        "fn main() -> i32 {
            let mut x = 0;
            let mut i = 0;
            while i < 10 {
                if i > 5 {
                    x = x + i;
                } else {
                    x = x - i;
                }
                i = i + 1;
            }
            x
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

#[test]
fn print_typed_loop_expr() {
    let body = build_typed_mir(
        "fn main() -> i32 {
            let mut x = 0;
            let mut i = 0;
            let i_final = loop {
                if i > 5 {
                    continue;
                } else {
                    x = x - i;
                    break i;
                }
                i = i + 1;
            };
            x
        }",
    );
    println!("\n{}", crate::mir::pretty_print(&body));
}

// ===== Intrinsic lowering tests =====

#[test]
fn intrinsic_binary_call_expands_to_rvalue() {
    let body = build_mir("fn main() { i32_add(1, 2); }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    // Should contain a BinaryOp(Add) assignment, not a Call terminator.
    let has_binary_op = stmts.iter().any(|s| {
        matches!(
            &s.kind,
            StatementKind::Assign(pair) if matches!(pair.1, Rvalue::BinaryOp(BinaryOp::Add, _))
        )
    });
    assert!(has_binary_op, "i32_add should lower to BinaryOp(Add)");

    // Entry block terminator should NOT be a Call.
    let term = &body.block(entry).terminator;
    assert!(
        !matches!(term.kind, TerminatorKind::Call { .. }),
        "intrinsic call should not produce a Call terminator"
    );
}

#[test]
fn intrinsic_unary_call_expands_to_rvalue() {
    let body = build_mir("fn main() { bool_not(true); }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_unary_op = stmts.iter().any(|s| {
        matches!(
            &s.kind,
            StatementKind::Assign(pair) if matches!(pair.1, Rvalue::UnaryOp(UnaryOp::Not, _))
        )
    });
    assert!(has_unary_op, "bool_not should lower to UnaryOp(Not)");
}

#[test]
fn intrinsic_comparison_expands_to_binaryop() {
    let body = build_mir("fn main() { i32_lt(1, 2); }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;

    let has_cmp = stmts.iter().any(|s| {
        matches!(
            &s.kind,
            StatementKind::Assign(pair) if matches!(pair.1, Rvalue::BinaryOp(BinaryOp::Lt, _))
        )
    });
    assert!(has_cmp, "i32_lt should lower to BinaryOp(Lt)");
}

#[test]
fn non_intrinsic_call_still_uses_call_terminator() {
    let body = build_mir("fn main() { my_func(1, 2); }");
    let entry = body.entry;

    // Non-intrinsic call should produce a Call terminator.
    let term = &body.block(entry).terminator;
    assert!(
        matches!(term.kind, TerminatorKind::Call { .. }),
        "non-intrinsic call should produce a Call terminator"
    );
}

#[test]
fn intrinsic_all_arithmetic_types() {
    for (name, expected_op) in [
        ("i32_add", BinaryOp::Add),
        ("i32_sub", BinaryOp::Sub),
        ("i32_mul", BinaryOp::Mul),
        ("i32_div", BinaryOp::Div),
        ("i32_rem", BinaryOp::Rem),
        ("f32_add", BinaryOp::Add),
        ("u64_mul", BinaryOp::Mul),
    ] {
        let source = format!("fn main() {{ {name}(1, 2); }}");
        let body = build_mir(&source);
        let entry = body.entry;
        let stmts = &body.block(entry).statements;
        let found = stmts.iter().any(|s| {
            matches!(
                &s.kind,
                StatementKind::Assign(pair) if matches!(pair.1, Rvalue::BinaryOp(op, _) if op == expected_op)
            )
        });
        assert!(found, "{name} should lower to BinaryOp({expected_op:?})");
    }
}

#[test]
fn intrinsic_all_comparison_types() {
    for (name, expected_op) in [
        ("i32_eq", BinaryOp::Eq),
        ("i32_ne", BinaryOp::Ne),
        ("i32_lt", BinaryOp::Lt),
        ("i32_le", BinaryOp::Le),
        ("i32_gt", BinaryOp::Gt),
        ("i32_ge", BinaryOp::Ge),
        ("f64_eq", BinaryOp::Eq),
        ("bool_eq", BinaryOp::Eq),
        ("bool_and", BinaryOp::And),
        ("bool_or", BinaryOp::Or),
    ] {
        let source = format!("fn main() {{ {name}(1, 2); }}");
        let body = build_mir(&source);
        let entry = body.entry;
        let stmts = &body.block(entry).statements;
        let found = stmts.iter().any(|s| {
            matches!(
                &s.kind,
                StatementKind::Assign(pair) if matches!(pair.1, Rvalue::BinaryOp(op, _) if op == expected_op)
            )
        });
        assert!(found, "{name} should lower to BinaryOp({expected_op:?})");
    }
}

#[test]
fn intrinsic_neg_expands_to_unaryop() {
    let body = build_mir("fn main() { i32_neg(1); }");
    let entry = body.entry;
    let stmts = &body.block(entry).statements;
    let found = stmts.iter().any(|s| {
        matches!(
            &s.kind,
            StatementKind::Assign(pair) if matches!(pair.1, Rvalue::UnaryOp(UnaryOp::Neg, _))
        )
    });
    assert!(found, "i32_neg should lower to UnaryOp(Neg)");
}
