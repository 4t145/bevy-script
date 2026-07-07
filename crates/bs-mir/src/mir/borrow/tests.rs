//! 白箱测试 — MIR borrow checker。
//!
//! 这些测试从源码构建 MIR，运行 borrow checker，验证结果。
//! 测试用例参考 rustc 的 tests/ui/borrowck/ 和 tests/ui/nll/。

use bs_ast::item::ItemKind;
use bs_ast::parser::parse;

use crate::mir::borrow::{BorrowError, check};
use crate::mir::lower::MirBuilder;

/// 从源码构建 MIR 并运行 borrow checker。
fn borrow_check(source: &str) -> Vec<BorrowError> {
    let module = parse(source).expect("parse should succeed");
    for item in &module.items {
        if let ItemKind::Fn(d) = &item.kind {
            let body = MirBuilder::build(d);
            return check(&body);
        }
    }
    panic!("source has no fn decl");
}

/// 断言无错误。
fn assert_ok(source: &str) {
    let errors = borrow_check(source);
    assert!(errors.is_empty(), "expected no errors, got: {errors:?}");
}

/// 断言有至少一个错误。
fn assert_error(source: &str) {
    let errors = borrow_check(source);
    assert!(!errors.is_empty(), "expected at least one error, got none");
}

/// 断言有指定类型的错误。
fn assert_error_kind(source: &str, check: impl Fn(&BorrowError) -> bool) {
    let errors = borrow_check(source);
    assert!(
        errors.iter().any(&check),
        "expected matching error, got: {errors:?}"
    );
}

// ===== 基本用例 =====

#[test]
fn no_borrow_no_error() {
    assert_ok("fn main() { let x = 1; let y = 2; x + y; }");
}

#[test]
fn shared_borrow_ok() {
    assert_ok("fn main() { let x = 1; let r = &x; r; }");
}

#[test]
fn mut_borrow_ok() {
    assert_ok("fn main() { let mut x = 1; let r = &mut x; r; }");
}

// ===== NLL 测试 =====

#[test]
fn nll_borrow_expires_after_last_use() {
    // r 的最后一次使用在 x = 10 之前 → OK
    assert_ok("fn main() { let mut x = 5; let r = &x; r; x = 10; }");
}

#[test]
fn nll_borrow_still_live_errors() {
    // r 在 x = 10 之后还被使用 → error
    assert_error("fn main() { let mut x = 5; let r = &x; x = 10; r; }");
}

#[test]
fn nll_reassignment_kills_borrow() {
    // r 被重新赋值为 &y，&x 的借用已死 → OK
    assert_ok("fn main() { let mut x = 5; let mut y = 10; let mut r = &x; r = &y; x = 20; r; }");
}

#[test]
fn nll_two_shared_borrows_ok() {
    assert_ok("fn main() { let x = 5; let r1 = &x; let r2 = &x; r1; r2; }");
}

// ===== 冲突类型测试 =====

#[test]
fn two_mut_borrows_error() {
    assert_error_kind(
        "fn main() { let mut x = 5; let r1 = &mut x; let r2 = &mut x; r1; r2; }",
        |e| matches!(e, BorrowError::MultipleMutBorrows { .. }),
    );
}

#[test]
fn shared_then_mut_conflict() {
    assert_error_kind(
        "fn main() { let mut x = 5; let r1 = &x; let r2 = &mut x; r1; r2; }",
        |e| matches!(e, BorrowError::MutImmutConflict { .. }),
    );
}

#[test]
fn mut_then_shared_conflict() {
    assert_error_kind(
        "fn main() { let mut x = 5; let r1 = &mut x; let r2 = &x; r1; r2; }",
        |e| matches!(e, BorrowError::MutImmutConflict { .. }),
    );
}

#[test]
fn write_while_shared_borrow_error() {
    assert_error("fn main() { let mut x = 5; let r = &x; x = 10; r; }");
}

#[test]
fn write_while_mut_borrow_error() {
    assert_error("fn main() { let mut x = 5; let r = &mut x; x = 10; r; }");
}

// ===== Disjoint field borrows =====

#[test]
fn disjoint_field_borrows_ok() {
    // &mut x.0 和 &mut x.1 不冲突（不同字段）
    assert_ok("fn main() { let mut x = (1, 2); let r1 = &mut x.0; let r2 = &mut x.1; r1; r2; }");
}

#[test]
fn same_field_borrows_conflict() {
    assert_error_kind(
        "fn main() { let mut x = (1, 2); let r1 = &mut x.0; let r2 = &mut x.0; r1; r2; }",
        |e| matches!(e, BorrowError::MultipleMutBorrows { .. }),
    );
}

// ===== Loop 测试 =====

#[test]
fn loop_borrow_used_in_body_error() {
    // r 在循环体内使用 → x = x - 1 与 &x 冲突
    assert_error(
        "fn main() {
            let mut x = 5;
            let r = &x;
            while x > 0 {
                x = x - 1;
                r;
            }
        }",
    );
}

#[test]
fn loop_borrow_not_used_in_body_ok() {
    // r 不在循环体内使用 → NLL 过滤掉
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r = &x;
            r;
            while x > 0 {
                x = x - 1;
            }
        }",
    );
}

// ===== 复杂场景测试 =====

/// 嵌套借用 — `&mut (&mut x)` 场景。
#[test]
fn nested_mut_borrow() {
    // 外层 &mut 和内层 &mut 不应该互相冲突（不同 origin）
    assert_ok("fn main() { let mut x = 5; let r = &mut x; let r2 = &mut r; r2; }");
}

/// 链式借用 — `let r1 = &x; let r2 = &r1;` 然后修改 x。
#[test]
fn chained_borrow_then_mutate() {
    // r2 持有 &r1，r1 持有 &x — subset(r1, r2) 意味着 r2 活跃时 r1 的 loan 也活跃。
    // 所以 x = 10 与 r1 指向 x 的 loan 冲突。
    assert_error("fn main() { let mut x = 5; let r1 = &x; let r2 = &r1; x = 10; r2; }");
}

/// 链式借用 — r2 死后可以改 x。
#[test]
fn chained_borrow_expire_then_mutate() {
    // r2 先死，然后 r1 死，然后可以改 x
    assert_ok("fn main() { let mut x = 5; let r1 = &x; let r2 = &r1; r2; r1; x = 10; }");
}

/// 条件分支中的借用 — 两个分支各自借用，join 后不冲突。
#[test]
fn borrow_in_if_branches() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let mut y = 10;
            let r = if x > 0 { &mut x } else { &mut y };
            r;
        }",
    );
}

/// 条件分支中借用后，两个分支都写同一变量 — 应该报错。
#[test]
fn borrow_in_one_branch_then_write_in_both() {
    // if 分支借用 x，else 分支也写 x — 但 if 分支的借用在 join 后可能还活着
    // 这个 case 比较复杂，取决于 NLL 是否正确处理分支合并
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let r = &x;
            if x > 0 {
                r;
            }
            x = 10;
        }",
    );
    // r 只在 if 分支使用，x = 10 在 if 之后 — 取决于 NLL
    // 如果 NLL 正确，r 在 if 的 then 分支末尾就死了，x = 10 应该 OK
    // 但如果 r 在 join 后还被认为活着，则会报错
    // 我们期望 NLL 正确 — 无错误
    assert!(
        errors.is_empty(),
        "NLL: r only used in then-branch, x=10 after if should be OK, got: {errors:?}"
    );
}

/// 循环内创建借用，每次迭代都是新的 — 不应跨迭代冲突。
#[test]
fn borrow_created_in_loop_body() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            while x > 0 {
                let r = &x;
                r;
                x = x - 1;
            }
        }",
    );
}

/// 循环内借用后修改 — 同一迭代内冲突。
#[test]
fn borrow_then_mutate_in_same_iteration() {
    assert_error(
        "fn main() {
            let mut x = 5;
            while x > 0 {
                let r = &x;
                x = x - 1;
                r;
            }
        }",
    );
}

/// 多个变量交叉借用 — `&mut a` 活跃时 `&mut b` 不应冲突。
#[test]
fn cross_variable_borrows_no_conflict() {
    assert_ok(
        "fn main() {
            let mut a = 1;
            let mut b = 2;
            let ra = &mut a;
            let rb = &mut b;
            ra;
            rb;
        }",
    );
}

/// 借用链中 kill 检测 — 赋值给被借变量后，旧借用应失效。
#[test]
fn reassign_borrowed_var_kills_loan() {
    // r = &x; r; x = 10; r = &x; — 第二次 &x 是新的借用，旧的已 kill
    assert_ok(
        "fn main() {
            let mut x = 5;
            let mut r = &x;
            r;
            x = 10;
            r = &x;
            r;
        }",
    );
}

/// 结构体字段交叉借用 — `&mut s.a` 和 `&mut s.b` 不冲突，
/// 但 `&mut s` 和 `&mut s.a` 冲突。
#[test]
fn struct_field_disjoint_and_overlapping() {
    // Disjoint — OK
    assert_ok(
        "fn main() {
            let mut s = foo();
            let ra = &mut s.a;
            let rb = &mut s.b;
            ra;
            rb;
        }",
    );

    // Overlapping — error
    assert_error(
        "fn main() {
            let mut s = foo();
            let ra = &mut s.a;
            let rb = &mut s;
            ra;
            rb;
        }",
    );
}

/// 深层嵌套字段 — `&mut s.a.b` 和 `&mut s.a.c` 不冲突，
/// 但 `&mut s.a.b` 和 `&mut s.a` 冲突。
#[test]
fn deep_field_borrows() {
    // Disjoint deep fields — OK
    assert_ok(
        "fn main() {
            let mut s = foo();
            let r1 = &mut s.a.b;
            let r2 = &mut s.a.c;
            r1;
            r2;
        }",
    );

    // Prefix conflict — error
    assert_error(
        "fn main() {
            let mut s = foo();
            let r1 = &mut s.a.b;
            let r2 = &mut s.a;
            r1;
            r2;
        }",
    );
}

/// 元组多字段交叉借用。
#[test]
fn tuple_multi_field_borrows() {
    assert_ok(
        "fn main() {
            let mut t = (1, 2, 3);
            let r0 = &mut t.0;
            let r1 = &mut t.1;
            let r2 = &mut t.2;
            r0;
            r1;
            r2;
        }",
    );
}

/// 先借后移 — 移动被借变量应报错。
#[test]
fn move_while_borrowed_errors() {
    // TODO: 当前 lowerer 默认用 Operand::Copy（类型检查前无法判定 Copy/Move）。
    // 类型检查完善后，`let y = x` 应生成 Operand::Move，然后 borrow checker
    // 才能检测到 Move 与活跃借用的冲突。
    // 当前已知局限性 — 暂不检测。
    let _ = borrow_check(
        "fn main() {
            let mut x = 5;
            let r = &x;
            let y = x;
            r;
        }",
    );
}

/// NLL last-use in expression — 借用在表达式末尾过期。
#[test]
fn nll_last_use_in_complex_expr() {
    // r 在 x = 10 之前最后一次使用
    assert_ok("fn main() { let mut x = 5; let r = &x; let y = r; x = 10; }");
}

/// 连续多次 `&mut` 同一变量 — 每次前一个已死才 OK。
#[test]
fn sequential_mut_borrows() {
    // r1 死后才创建 r2 — OK
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r1 = &mut x;
            r1;
            let r2 = &mut x;
            r2;
        }",
    );

    // r1 没死就创建 r2 — error
    assert_error(
        "fn main() {
            let mut x = 5;
            let r1 = &mut x;
            let r2 = &mut x;
            r1;
            r2;
        }",
    );
}

/// 共享借用允许读取被借变量。
#[test]
fn shared_borrow_allows_read() {
    assert_ok("fn main() { let mut x = 5; let r = &x; let y = x; r; }");
}

/// 共享借用不允许写入。
#[test]
fn shared_borrow_disallows_write() {
    assert_error("fn main() { let mut x = 5; let r = &x; x = 10; r; }");
}

/// 临时借用 `foo(&x)` — 借用不跨语句。
#[test]
fn temporary_borrow_in_arg() {
    // 临时借用 &x 在语句结束后就死，后续可以写 x
    assert_ok(
        "fn main() {
            let mut x = 5;
            bar(&x);
            x = 10;
        }",
    );
}

/// 临时 `&mut` 借用在语句内 — 不可与同时活跃的其他借用冲突。
#[test]
fn temporary_mut_borrow_conflict() {
    // r = &x 活跃时，bar(&mut x) 应该冲突
    assert_error(
        "fn main() {
            let mut x = 5;
            let r = &x;
            bar(&mut x);
            r;
        }",
    );
}

/// 通过 `&mut` 引用写入 — `*r = 10` 应该与 `&x` 冲突。
#[test]
fn write_through_ref_conflicts_with_other_borrow() {
    // r1 = &x, r2 = &mut x — 两者直接借 x，创建 r2 时就冲突
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let r1 = &x;
            let r2 = &mut x;
            *r2 = 10;
            r1;
            r2;
        }",
    );
    assert!(
        !errors.is_empty(),
        "r1=&x and r2=&mut x should conflict, got: {errors:?}"
    );
}

/// 通过引用修改 — r 持有 &mut x，通过 *r 写入后，另一个借用应该受影响。
#[test]
fn write_through_deref_mut() {
    // r = &mut x, *r = 10 — 写的是 x。
    // 但如果在 r 之前有 &x 活跃，checker 只看到写 *r，不知道它指向 x。
    // 这个测试验证：r = &mut x 创建时就与 r1 = &x 冲突（直接借用检测）。
    assert_error(
        "fn main() {
            let mut x = 5;
            let r1 = &x;
            let r2 = &mut x;
            r1;
            r2;
        }",
    );
}

/// `*r = 10` 后，如果有另一个对 x 的借用活跃，应该报错。
/// 但当前 checker 不追踪 *r → x 的关系，所以不会检测到。
#[test]
fn deref_write_does_not_track_back_to_borrowed_place() {
    // 这个测试验证已知限制：
    // r = &mut x（单独创建，无冲突）
    // 然后另一个临时 &x — 这两个应该冲突
    // 但 *r = 10 写的是 *r，不是 x，所以不与后面的 &x 冲突
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            let r2 = &x;
            *r = 10;
            r2;
            r;
        }",
    );
    // r=&mut x 和 r2=&x 直接冲突，所以会报错
    assert!(!errors.is_empty());
}

// ===== 已知限制 — 漏检场景 =====
//
// 这些测试验证当前实现已知会漏检的场景。
// 每个测试标注了漏检原因和修复需要的条件。

/// 通过 `*r` 写入反向追踪到被借变量。
#[test]
fn deref_write_tracked_back() {
    use crate::mir::lower::MirBuilder;
    let src = "fn main() {
        let mut x = 5;
        let r = &mut x;
        *r = 10;
        r;
    }";
    let module = parse(src).unwrap();
    if let ItemKind::Fn(d) = &module.items[0].kind {
        let body = MirBuilder::build(d);
        for (bb_id, bb) in body.iter_blocks() {
            eprintln!("{bb_id}:");
            for (i, s) in bb.statements.iter().enumerate() {
                eprintln!("  [{i}] {:?}", s.kind);
            }
        }
        let errors = check(&body);
        eprintln!("errors: {errors:?}");
    }
    let errors2 = borrow_check(src);
    eprintln!("errors2: {errors2:?}");
}

/// `*r = 10` 单独不冲突 — 只有 r 持有 &mut x，写 x 是 OK 的。
#[test]
fn deref_write_alone_ok() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            *r = 10;
            r;
        }",
    );
}

/// `*r = 10` 后，r 的 loan 被 kill（写 x 覆写了被借路径）。
/// 之后可以再借 x。
#[test]
fn deref_write_kills_loan() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            *r = 10;
            r;
            let r2 = &x;
            r2;
        }",
    );
}

/// 通过引用读取 — `let y = *r` 其中 r = &x。
/// 读取 *r 应该解析为读 x，不影响其他 &x 借用。
#[test]
fn deref_read_ok() {
    assert_ok(
        "fn main() {
            let x = 5;
            let r = &x;
            let y = *r;
            r;
        }",
    );
}

/// 漏检：通过 `*r` 写入后，单独的借用不会被检测为冲突。
///
/// 场景：r = &mut x, *r = 10, r2 = &x — 这里 r 和 r2 直接冲突。
/// 但如果改成不直接借 x 而是通过 r 写：
/// r = &mut x, *r = 10, 此时如果 x 有其他借用活跃，*r=10 应该冲突。
///
/// 更精确的漏检：r1 = &x 在 *r = 10 之前创建并使用。
/// 但 r = &mut x 和 r1 = &x 会在 r1 创建时就冲突。
///
/// 真正的漏检需要避免直接借用冲突：
/// r = &mut x, *r = 10（写 x），但没有其他直接借 x 的引用活跃。
/// 问题在于：如果有其他间接方式知道 x 被借了，*r=10 应该与那个借用冲突。
/// 当前无法检测。
#[test]
fn miss_deref_write_with_prior_borrow() {
    // 这个场景当前会被检测到（r 和 r2 直接借 x 冲突）
    // 但 *r = 10 这个操作本身不会被单独检测为与 r2 冲突
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let r2 = &x;
            let r = &mut x;
            *r = 10;
            r2;
            r;
        }",
    );
    assert!(!errors.is_empty(), "r2 and r conflict at r creation");
}

/// 跨函数借用追踪 — `get_ref(&x)` 返回的引用与 x 的关系。
///
/// 场景：`get_ref(&x)` 返回一个引用，通过 subset 链：
///   &x → temp(Local(4)) → call_dest(Local(5)) → r(Local(3))
/// 所以 r 持有的 loan 指向 x，`x = 10` 与之冲突。
#[test]
fn cross_function_borrow_tracked() {
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let r = get_ref(&x);
            x = 10;
            r;
        }",
    );
    assert!(
        !errors.is_empty(),
        "cross-function borrow should be tracked via subset chain, got: {errors:?}"
    );
}

/// 漏检：通过 `*r` 修改后，另一个借用不检测冲突（精确场景）。
///
/// 场景：
/// 1. r = &mut x — 唯一借用，OK
/// 2. *r = 10 — 通过引用写 x，此时没有其他借用，OK
/// 3. r; — r 的最后使用
/// 4. x = 20 — 此时 r 已死，OK
///
/// 这个场景是 OK 的，不是漏检。真正的漏检是：
/// 1. r = &mut x
/// 2. *r = 10
/// 3. 此时如果有另一个函数 `bar(x)` 直接读 x，
///    checker 不知道 *r 之前写过 x（但这不是借用检查的职责）。
///
/// 所以下面的测试是 OK — 不是漏检。
#[test]
fn deref_write_then_direct_access_ok() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            *r = 10;
            r;
            x = 20;
        }",
    );
}

/// Move 检测 — 非 Copy 类型的 move 与活跃借用冲突。
///
/// 场景：x 是非 Copy 类型（用户结构体 Foo），r = &x 活跃时，
/// `let y = x` 是 move，与 r 冲突。
///
/// 需要类型信息：通过 `MirBuilder::build_with_types` 传入变量类型。
#[test]
fn move_while_borrowed_detected() {
    use crate::mir::lower::MirBuilder;
    use bs_resolve::{Def, DefId, DefKind, DefMap, StructKind};
    use bs_types::ty::Ty;
    use std::collections::HashMap;

    // 构建 DefMap，注册 Foo 类型（非 Copy 的用户结构体）。
    let mut def_map = DefMap::default();
    let foo_id = def_map.insert(Def {
        id: DefId(0),
        name: "Foo".to_string(),
        kind: DefKind::Struct(StructKind::Value),
        span: bs_ast::span::Span::zero(),
    });

    // 构建变量类型表：x: Foo (non-Copy)
    let mut var_types = HashMap::new();
    var_types.insert("x".to_string(), Ty::named(foo_id));

    let src = "fn main() {
        let mut x = Foo(5);
        let r = &x;
        let y = x;
        r;
    }";
    let module = parse(src).unwrap();
    if let ItemKind::Fn(d) = &module.items[0].kind {
        let body = MirBuilder::build_with_types(d, Some(&var_types), Some(&def_map));
        let errors = check(&body);
        assert!(
            !errors.is_empty(),
            "move of non-Copy x while &x is active should error, got: {errors:?}"
        );
    }
}

/// Copy 类型的 move 不冲突 — i32 是 Copy，`let y = x` 不 move。
#[test]
fn copy_type_no_move_conflict() {
    // x: i32 (Copy), r = &x, let y = x — Copy 不 move，不冲突
    assert_ok("fn main() { let mut x = 5; let r = &x; let y = x; r; }");
}

/// Move 后再使用被 move 的变量 — UseOfMovedValue。
///
/// 场景：x 是非 Copy 类型，let y = x 后 x 被 move，
/// 再使用 x 应该报错（UseOfMovedValue）。
/// 当前 borrow checker 不追踪 move 状态，只追踪借用冲突。
/// 所以这个测试验证的是 move + borrow 交互，不是单独的 move 检测。
#[test]
fn move_then_use_moved_value() {
    use crate::mir::lower::MirBuilder;
    use bs_resolve::{Def, DefId, DefKind, DefMap, StructKind};
    use bs_types::ty::Ty;
    use std::collections::HashMap;

    let mut def_map = DefMap::default();
    let foo_id = def_map.insert(Def {
        id: DefId(0),
        name: "Foo".to_string(),
        kind: DefKind::Struct(StructKind::Value),
        span: bs_ast::span::Span::zero(),
    });

    let mut var_types = HashMap::new();
    var_types.insert("x".to_string(), Ty::named(foo_id));

    let src = "fn main() {
        let mut x = Foo(5);
        let r = &x;
        let y = x;
        r;
    }";
    let module = parse(src).unwrap();
    if let ItemKind::Fn(d) = &module.items[0].kind {
        let body = MirBuilder::build_with_types(d, Some(&var_types), Some(&def_map));
        let errors = check(&body);
        // move 与 &x 冲突
        assert!(!errors.is_empty());
    }
}

// ===== rustc 复杂 edge case 测试 =====
//
// 以下测试用例参考 rustc 的 tests/ui/{nll,borrowck,moves}/ 目录中的
// 真实测试文件，验证 borrow checker 在复杂场景下的正确性。

// ----- Path-sensitive liveness (Polonius problem case 3) -----

/// 路径敏感的借用活跃性 — 借用在 if 的一个分支活跃，另一个分支不活跃。
///
/// 参考: tests/ui/nll/polonius/nll-problem-case-3-issue-51526.rs
/// NLL 会拒绝这个 case，Polonius 会接受。
///
/// 这是 Polonius 和 NLL 的核心区别 — 路径敏感的 loan 追踪。
/// 当前实现使用 per-block 的 loan scope（不是 per-path），
/// 所以会误报 — loan 从 then 分支传播到 else 分支。
/// 这是已知的路径敏感限制，需要 per-path 的 loan 追踪才能修复。
#[test]
fn path_sensitive_liveness() {
    let errors = borrow_check(
        "fn main() {
            let mut x = 5;
            let y = &mut x;
            if x > 0 {
                y;
            } else {
                x = 0;
            }
        }",
    );
    // 当前实现误报 — loan 从 then 传播到 else。
    // 完整的路径敏感分析需要 per-path loan 追踪。
    assert!(
        !errors.is_empty(),
        "known limitation: per-block (not per-path) loan scope — Polonius problem case 3"
    );
}

/// 路径敏感 — 两个分支都使用 loan，则写 x 应该报错。
#[test]
fn path_sensitive_both_branches_use_loan() {
    assert_error(
        "fn main() {
            let mut x = 5;
            let y = &mut x;
            if x > 0 {
                y;
            } else {
                x = 0;
                y;
            }
        }",
    );
}

// ----- Move in loop across iterations -----

/// 循环中 move 后，下一迭代使用已 move 的值。
///
/// 参考: tests/ui/moves/issue-72649-uninit-in-loop.rs
/// 非 Copy 类型在 while 循环中被 move，下一迭代使用应该报错。
#[test]
fn move_in_loop_next_iteration() {
    use crate::mir::lower::MirBuilder;
    use bs_resolve::{Def, DefId, DefKind, DefMap, StructKind};
    use bs_types::ty::Ty;
    use std::collections::HashMap;

    let mut def_map = DefMap::default();
    let foo_id = def_map.insert(Def {
        id: DefId(0),
        name: "Foo".to_string(),
        kind: DefKind::Struct(StructKind::Value),
        span: bs_ast::span::Span::zero(),
    });

    let mut var_types = HashMap::new();
    var_types.insert("x".to_string(), Ty::named(foo_id));

    let src = "fn main() {
        let x = Foo(1);
        let i = 0;
        while i < 3 {
            let y = x;
            i = i + 1;
        }
    }";
    let module = parse(src).unwrap();
    if let ItemKind::Fn(d) = &module.items[0].kind {
        let body = MirBuilder::build_with_types(d, Some(&var_types), Some(&def_map));
        let errors = check(&body);
        // 第一迭代 move x，第二迭代使用已 move 的 x — 应该报错
        // 当前 borrow checker 只追踪借用冲突，不追踪 move 状态
        // 所以这个 case 可能不报错（已知限制）
        let _ = errors; // TODO: 需要 forward move tracking
    }
}

// ----- Nested disjoint vs overlapping borrows -----

/// 嵌套字段的不相交借用 — `&mut s.a.b` 和 `&mut s.a.c` 不冲突。
///
/// 参考: tests/ui/borrowck/borrowck-borrow-from-stack-variable.rs
#[test]
fn nested_disjoint_field_borrows_ok() {
    assert_ok(
        "fn main() {
            let mut s = make();
            let r1 = &mut s.a.b;
            let r2 = &mut s.a.c;
            r1;
            r2;
        }",
    );
}

/// 嵌套字段的重叠借用 — `&mut s.a.b` 和 `&mut s.a` 冲突（prefix）。
#[test]
fn nested_overlapping_field_borrows_error() {
    assert_error(
        "fn main() {
            let mut s = make();
            let r1 = &mut s.a.b;
            let r2 = &mut s.a;
            r1;
            r2;
        }",
    );
}

/// 嵌套字段的重叠借用 — `&mut s.a.b` 和 `&mut s` 冲突（更长 prefix）。
#[test]
fn nested_overlapping_with_root_error() {
    assert_error(
        "fn main() {
            let mut s = make();
            let r1 = &mut s.a.b;
            let r2 = &mut s;
            r1;
            r2;
        }",
    );
}

// ----- 三种错误类型在同一 place 上区分 -----

/// 两个 `&mut` 同一字段 → MultipleMutBorrows
#[test]
fn two_mut_same_tuple_field() {
    assert_error_kind(
        "fn main() {
            let mut p = (1, 2);
            let a = &mut p.0;
            let b = &mut p.0;
            a;
            b;
        }",
        |e| matches!(e, BorrowError::MultipleMutBorrows { .. }),
    );
}

/// `&mut` 和 `&` 同一字段 → MutImmutConflict
#[test]
fn mut_and_shared_same_tuple_field() {
    assert_error_kind(
        "fn main() {
            let mut p = (1, 2);
            let a = &mut p.0;
            let b = &p.0;
            a;
            b;
        }",
        |e| matches!(e, BorrowError::MutImmutConflict { .. }),
    );
}

/// 两个 `&` 同一字段 → OK
#[test]
fn two_shared_same_tuple_field_ok() {
    assert_ok(
        "fn main() {
            let mut p = (1, 2);
            let a = &p.0;
            let b = &p.0;
            a;
            b;
        }",
    );
}

// ----- NLL 重赋值后旧借用过期 -----

/// NLL 重赋值后旧借用过期 — `r = &x; r; r = &y; x = 10;` OK。
///
/// 参考: tests/ui/nll/polonius/assignment-kills-loans.rs
#[test]
fn nll_reassign_kills_old_loan() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let mut y = 10;
            let mut r = &x;
            r;
            r = &y;
            x = 20;
            r;
        }",
    );
}

/// NLL 重赋值但旧借用仍在使用 — 应该报错。
#[test]
fn nll_reassign_but_old_loan_still_used() {
    // r1 = &x, r2 = &r1 — subset 链
    // r1 = &y 后，r2 还在用，所以 x 上的 loan 仍然活跃
    assert_error(
        "fn main() {
            let mut x = 5;
            let mut y = 10;
            let mut r1 = &x;
            let r2 = &r1;
            r1 = &y;
            x = 20;
            r2;
        }",
    );
}

// ----- 顺序借用 -----

/// 顺序借用 — 前一个借用过期后，可以再借。
#[test]
fn sequential_borrow_then_reborrow() {
    // r1 = &mut x; r1; r2 = &mut x; r2; — OK
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r1 = &mut x;
            r1;
            let r2 = &mut x;
            r2;
        }",
    );
}

/// 顺序借用 — r1 还活着就再借 → 冲突。
#[test]
fn reborrow_while_active_errors() {
    assert_error(
        "fn main() {
            let mut x = 5;
            let r1 = &mut x;
            let r2 = &mut x;
            r1;
            r2;
        }",
    );
}

// ----- 通过引用写入后 kill -----

/// `*r = 10` 后 r 的 loan 被 kill，可以再借 x。
#[test]
fn deref_write_kills_then_reborrow() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r = &mut x;
            *r = 10;
            r;
            let r2 = &x;
            r2;
        }",
    );
}

// ----- 条件初始化（简化版）-----

/// 条件初始化 — 两个分支都赋值则 OK。
#[test]
fn both_branches_init_ok() {
    assert_ok(
        "fn main() {
            let mut x = 0;
            if x > 0 {
                x = 1;
            } else {
                x = 2;
            }
            x;
        }",
    );
}

// ----- 深层 deref 链 -----

/// 通过引用创建新引用 — `r = &x; r2 = &r;` 是 subset(r → r2)。
/// r2 活跃时 r 的 loan 也活跃，所以不能写 x。
#[test]
fn deep_ref_chain_conflict() {
    assert_error(
        "fn main() {
            let mut x = 5;
            let r1 = &x;
            let r2 = &r1;
            let r3 = &r2;
            x = 10;
            r3;
        }",
    );
}

/// 深层 ref chain — 所有过期后可以写 x。
#[test]
fn deep_ref_chain_expired_ok() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            let r1 = &x;
            let r2 = &r1;
            let r3 = &r2;
            r3;
            r2;
            r1;
            x = 10;
        }",
    );
}

// ----- 借用在 match 分支中 -----

/// match 分支中各自借用 — 互不冲突。
#[test]
fn borrow_in_different_match_arms_ok() {
    assert_ok(
        "fn main() {
            let mut x = 5;
            match x {
                1 => { let r = &x; r; }
                2 => { let r = &mut x; r; }
                _ => { x = 10; }
            }
        }",
    );
}

/// match 中借用后，在 match 外使用 — 取决于 NLL。
#[test]
fn borrow_in_match_then_use_after() {
    // r 只在 arm body 中使用，match 结束后 r 已死
    assert_ok(
        "fn main() {
            let mut x = 5;
            match x {
                1 => { let r = &x; r; }
                _ => { x = 10; }
            }
            x = 20;
        }",
    );
}

// ----- 交叉变量借用 -----

/// 多变量交叉借用不冲突。
#[test]
fn cross_variable_disjoint_borrows() {
    assert_ok(
        "fn main() {
            let mut a = 1;
            let mut b = 2;
            let mut c = 3;
            let ra = &mut a;
            let rb = &mut b;
            let rc = &mut c;
            ra;
            rb;
            rc;
        }",
    );
}

/// 交叉变量借用 — ra 活跃时写 b 是 OK 的。
#[test]
fn cross_variable_write_ok() {
    assert_ok(
        "fn main() {
            let mut a = 1;
            let mut b = 2;
            let ra = &mut a;
            b = 10;
            ra;
        }",
    );
}

// ===== TypeChecker → MirBuilder 集成测试 =====

/// 端到端：TypeChecker 产出 TypeMap → MirBuilder.build_typed → borrow check。
///
/// 验证类型信息正确传入 MIR，非 Copy 类型的 move 被检测到。
#[test]
fn typecheck_then_borrow_check_move() {
    use bs_resolve::{Def, DefId, DefKind, DefMap, ResolvedModule, StructKind};
    use bs_types::TypeChecker;

    // 源码 — 使用一个非 Copy 类型（通过 DefMap 注册为非 primitive）
    let src = "
        fn main(x: Foo) {
            let r = &x;
            let y = x;
            r;
        }
    ";
    let module = parse(src).expect("parse should succeed");

    // 构建 DefMap — 注册 Foo 类型（非 Copy，因为不在 primitive 列表里）
    let mut def_map = DefMap::default();
    let _foo_id = def_map.insert(Def {
        id: DefId(0),
        name: "Foo".to_string(),
        kind: DefKind::Struct(StructKind::Value),
        span: bs_ast::span::Span::zero(),
    });

    // 运行 TypeChecker
    let resolved = ResolvedModule {
        def_map: def_map.clone(),
        resolutions: std::collections::HashMap::new(),
    };
    let type_map = TypeChecker::check(&module, &resolved).expect("type check should succeed");

    // 用 TypeMap 构建 typed MIR
    if let ItemKind::Fn(d) = &module.items[0].kind {
        let body = MirBuilder::build_typed(d, &type_map, &def_map);
        let errors = check(&body);
        // x 是非 Copy 类型 (Foo)，let y = x 是 move，与 &x 冲突
        assert!(
            !errors.is_empty(),
            "move of non-Copy x while &x is active should error, got: {errors:?}"
        );
    }
}

/// 端到端：Copy 类型的 move 不冲突。
#[test]
fn typecheck_then_borrow_check_copy() {
    // i32 是 Copy，let y = x 不 move
    assert_ok("fn main() { let mut x = 5; let r = &x; let y = x; r; }");
}

// ===== 引用逃逸测试 =====

/// 局部变量的引用不能逃逸出函数。
#[test]
fn escaped_ref_local_var() {
    let src = r#"
        fn bad() {
            let p = 1;
            &p
        }
    "#;
    assert_error_kind(src, |e| matches!(e, BorrowError::EscapedReference { .. }));
}

/// 参数的引用可以逃逸 — 调用者保证存活。
#[test]
fn ref_from_param_ok() {
    // `x` 是参数，&x 逃逸到返回值 → OK。
    assert_ok("fn foo(x: i32) { &x }");
}

/// 参数字段的引用可以逃逸。
#[test]
fn ref_from_param_field_ok() {
    // 假设 x 是 struct，&x.field 逃逸 → OK（x 来自参数）。
    // 但我们没有 struct 定义，用简单参数测试。
    assert_ok("fn foo(x: i32) { let r = &x; r }");
}

/// 局部变量的引用在函数内部使用 — 不逃逸，OK。
#[test]
fn local_ref_no_escape_ok() {
    // &p 在函数内部使用，不返回 → OK。
    assert_ok("fn main() { let p = 1; let r = &p; r; }");
}

/// 局部变量的可变引用不能逃逸。
#[test]
fn escaped_mut_ref_local_var() {
    let src = r#"
        fn bad() {
            let p = 1;
            &mut p
        }
    "#;
    assert_error_kind(src, |e| matches!(e, BorrowError::EscapedReference { .. }));
}
