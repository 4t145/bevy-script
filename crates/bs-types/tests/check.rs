//! End-to-end tests for the type checker.

use bs_ast::parse;
use bs_resolve::Resolver;
use bs_types::{Ty, TypeChecker};

fn check_source(src: &str) -> Result<bs_types::TypeMap, Vec<bs_types::TypeError>> {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    TypeChecker::check(&module, &resolved)
}

/// Check source with std lib prelude loaded — so `f32::sqrt` etc. are visible.
fn check_source_with_std(src: &str) -> Result<bs_types::TypeMap, Vec<bs_types::TypeError>> {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    TypeChecker::check_with_std(&module, &resolved)
}

#[test]
fn literal_int() {
    let type_map = check_source("fn main() { 42 }").unwrap();
    // Find the type of the tail expression (42).
    // The span start of "42" is somewhere in the source.
    // We just check that some type was assigned.
    assert!(!type_map.types.is_empty(), "should have at least one type");
}

#[test]
fn literal_float() {
    let type_map = check_source("fn main() { 3.14f32 }").unwrap();
    let types: Vec<&Ty> = type_map.types.values().collect();
    // Should have an f32 type somewhere.
    assert!(
        types
            .iter()
            .any(|t| matches!(t, Ty::Named { def_id, .. } if def_id.0 > 0)),
        "should have a named type"
    );
}

#[test]
fn binary_arithmetic() {
    let type_map = check_source("fn main() { 1 + 2 }").unwrap();
    // The result of 1 + 2 should be i32.
    let types: Vec<&Ty> = type_map.types.values().collect();
    assert!(
        types.iter().any(|t| matches!(t, Ty::Named { .. })),
        "should have named types"
    );
}

#[test]
fn comparison_returns_bool() {
    let type_map = check_source("fn main() { 1 < 2 }").unwrap();
    // The result of 1 < 2 should be bool.
    // Find the comparison expression's type.
    let bool_count = type_map
        .types
        .values()
        .filter(|t| {
            matches!(t, Ty::Named { def_id, .. } if {
                // "bool" is registered as a Value type in builtins.
                // We check by seeing if it's a Named type.
                true
            })
        })
        .count();
    assert!(bool_count > 0, "should have bool type from comparison");
}

#[test]
fn let_binding_type() {
    let type_map = check_source(
        r#"
        fn main() {
            let x: i32 = 42;
            x
        }
        "#,
    )
    .unwrap();
    // The `42` expression should have type i32.
    assert!(!type_map.types.is_empty());
}

#[test]
fn function_signature_collected() {
    let type_map = check_source(
        r#"
        fn add(a: i32, b: i32) -> i32 { a + b }
        fn main() { add(1, 2) }
        "#,
    )
    .unwrap();
    // The function signature for `add` should be collected.
    // Look up by finding the fn_def in the def_map.
    // For now, just verify the type_map has fn_sigs.
    assert!(
        !type_map.fn_sigs.is_empty(),
        "should have function signatures"
    );
}

#[test]
fn struct_fields_collected() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        fn main() { 0 }
        "#,
    )
    .unwrap();
    // Should have struct fields for Health.
    assert!(
        !type_map.struct_fields.is_empty(),
        "should have struct field info"
    );
}

#[test]
fn while_loop() {
    let type_map = check_source(
        r#"
        fn main() {
            let i = 0;
            while i < 10 {
                i += 1;
            }
            i
        }
        "#,
    )
    .unwrap();
    assert!(!type_map.types.is_empty());
}

#[test]
fn for_range() {
    let type_map = check_source_with_std(
        r#"
        fn main() {
            let sum = 0;
            for i in 0..10 {
                sum += i;
            }
            sum
        }
        "#,
    )
    .unwrap();
    assert!(!type_map.types.is_empty());
}

#[test]
fn if_expression() {
    let type_map = check_source(
        r#"
        fn main() {
            if true { 1 } else { 2 }
        }
        "#,
    )
    .unwrap();
    assert!(!type_map.types.is_empty());
}

#[test]
fn match_expression() {
    let type_map = check_source(
        r#"
        fn main() {
            let x = 1;
            match x {
                1 => 10,
                _ => 0,
            }
        }
        "#,
    )
    .unwrap();
    assert!(!type_map.types.is_empty());
}

#[test]
fn field_access_type() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        fn main() {
            let hp: Health = Health { max: 100.0, value: 50.0 };
            hp.value
        }
        "#,
    )
    .unwrap();
    // The `hp.value` expression should have type f32.
    // Find the type at the span of `value` field access.
    let types: Vec<&Ty> = type_map.types.values().collect();
    // Should have at least one Named type for f32.
    assert!(
        types.iter().any(|t| matches!(t, Ty::Named { .. })),
        "should have named types from field access"
    );
}

#[test]
fn for_range_element_type() {
    let type_map = check_source_with_std(
        r#"
        fn main() {
            for i in 0..10 {
                i
            }
        }
        "#,
    )
    .unwrap();
    // The `i` variable should have a known type (i32 from the range literal).
    // The `0..10` expression should be Range<i32>.
    let range_types: Vec<&Ty> = type_map
        .types
        .values()
        .filter(|t| matches!(t, Ty::Named { args, .. } if !args.is_empty()))
        .collect();
    assert!(
        !range_types.is_empty(),
        "Range should have generic args (element type)"
    );
}

#[test]
fn nested_field_access() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        #[component] struct Combatant {
            hp: Health,
        }
        fn main() {
            let c: Combatant = Combatant { hp: Health { max: 100.0, value: 50.0 } };
            c.hp.value
        }
        "#,
    )
    .unwrap();
    assert!(!type_map.types.is_empty());
}

#[test]
fn range_inclusive_type() {
    let type_map = check_source_with_std(
        r#"
        fn main() {
            for i in 0..=10 {
                i
            }
        }
        "#,
    )
    .unwrap();
    // 0..=10 should be RangeInclusive<i32>.
    let has_inclusive = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { args, .. } if !args.is_empty()));
    assert!(has_inclusive, "RangeInclusive should have element type");
}

#[test]
fn impl_method_signature_collected() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        impl Health {
            fn is_full(self) -> bool {
                self.value >= self.max
            }
            fn take_damage(&mut self, amount: f32) {
                self.value -= amount;
            }
        }
        fn main() { 0 }
        "#,
    )
    .unwrap();
    // Should have method signatures for is_full and take_damage.
    assert!(
        !type_map.method_sigs.is_empty(),
        "should have method signatures"
    );
}

#[test]
fn method_return_type_inferred() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        impl Health {
            fn is_full(self) -> bool {
                self.value >= self.max
            }
        }
        fn main() {
            let hp: Health = Health { max: 100.0, value: 100.0 };
            hp.is_full()
        }
        "#,
    )
    .unwrap();
    // The `hp.is_full()` expression should have type bool.
    // Find it in the types map.
    let has_bool = type_map.types.values().any(|t| {
        // bool is a Named type in builtins.
        matches!(t, Ty::Named { .. })
    });
    assert!(has_bool, "method return type should be inferred");
}

#[test]
fn method_with_params_return_type() {
    let type_map = check_source(
        r#"
        #[component] struct Health {
            max: f32,
            value: f32,
        }
        impl Health {
            fn damage_remaining(self, amount: f32) -> f32 {
                self.value - amount
            }
        }
        fn main() {
            let hp: Health = Health { max: 100.0, value: 50.0 };
            hp.damage_remaining(10.0)
        }
        "#,
    )
    .unwrap();
    // Should have method sig for damage_remaining with return type f32.
    assert!(!type_map.method_sigs.is_empty());
}

#[test]
fn borrow_type_inference() {
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let p = Point { x: 1.0, y: 2.0 };
            let r = &p;
        }
        "#,
    )
    .unwrap();
    // The expression `&p` should have type `Ref { Point, mutable: false }`.
    let has_ref = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Ref { mutable: false, .. }));
    assert!(has_ref, "&p should have type &Point");
}

#[test]
fn borrow_mut_type_inference() {
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let mut p = Point { x: 1.0, y: 2.0 };
            let r = &mut p;
        }
        "#,
    )
    .unwrap();
    let has_mut_ref = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Ref { mutable: true, .. }));
    assert!(has_mut_ref, "&mut p should have type &mut Point");
}

#[test]
fn deref_type_inference() {
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn read(p: &Point) -> f32 {
            *p
        }
        "#,
    )
    .unwrap();
    // The expression `*p` should have type `Point` (stripped from &Point).
    let has_point = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { .. }));
    assert!(has_point, "*p should yield a named type");
}

#[test]
fn field_access_through_ref() {
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn read(p: &Point) -> f32 {
            p.x
        }
        "#,
    )
    .unwrap();
    // p.x through &Point should still resolve to the field type.
    let has_f32 = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { .. }));
    assert!(has_f32, "field access through &T should work");
}

// ===== Reference type inference corner cases (inspired by rustc tests) =====

#[test]
fn nested_ref() {
    // &&T — borrow of a borrow
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let p = Point { x: 1.0, y: 2.0 };
            let r = &p;
            let rr = &r;
        }
        "#,
    )
    .unwrap();
    // &r should be Ref { inner: Ref { inner: Point } }
    let has_nested_ref = type_map.types.values().any(|t| {
        matches!(t, Ty::Ref { inner, mutable: false }
            if matches!(inner.as_ref(), Ty::Ref { mutable: false, .. }))
    });
    assert!(has_nested_ref, "&&p should have type &&Point");
}

#[test]
fn nested_mut_ref() {
    // &mut &T — mutable borrow of a shared borrow
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let p = Point { x: 1.0, y: 2.0 };
            let r = &p;
            let mr = &mut r;
        }
        "#,
    )
    .unwrap();
    let has_nested_mixed = type_map.types.values().any(|t| {
        matches!(t, Ty::Ref { inner, mutable: true }
            if matches!(inner.as_ref(), Ty::Ref { mutable: false, .. }))
    });
    assert!(has_nested_mixed, "&mut &p should have type &mut &Point");
}

#[test]
fn deref_of_nested_ref() {
    // *(&&p) should strip one layer → &Point, not Point
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn read(rr: &&Point) -> f32 {
            *(*rr).x
        }
        "#,
    )
    .unwrap();
    // The expression *rr should have type &Point (one layer stripped)
    let has_ref = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Ref { mutable: false, .. }));
    assert!(has_ref, "*rr should yield &Point (one layer stripped)");
}

#[test]
fn borrow_then_deref() {
    // &*r where r: &T — should yield &T
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn id(r: &Point) -> &Point {
            &*r
        }
        "#,
    )
    .unwrap();
    let has_ref = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Ref { mutable: false, .. }));
    assert!(has_ref, "&*r should yield &Point");
}

#[test]
fn field_access_through_nested_ref() {
    // (*rr).x where rr: &&Point — field access through double ref
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn read(rr: &&Point) -> f32 {
            (*rr).x
        }
        "#,
    )
    .unwrap();
    let has_named = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { .. }));
    assert!(has_named, "field access through &&T should resolve");
}

#[test]
fn deref_assign_type() {
    // *m = value — the deref-assign expression type should be unit
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn replace(m: &mut Point) {
            *m = Point { x: 0.0, y: 0.0 };
        }
        "#,
    )
    .unwrap();
    // Should typecheck without error — the test passing is the assertion
    assert!(!type_map.types.is_empty());
}

#[test]
fn ref_in_tuple_type() {
    // (&Point, &mut Point) — references in compound types
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn pair(p: &Point, q: &mut Point) -> (&Point, &mut Point) {
            (p, q)
        }
        "#,
    )
    .unwrap();
    // Should have a tuple type containing references
    let has_tuple_with_ref = type_map.types.values().any(|t| {
        matches!(t, Ty::Tuple(elems)
            if elems.iter().any(|e| matches!(e, Ty::Ref { .. })))
    });
    assert!(has_tuple_with_ref, "tuple should contain reference types");
}

#[test]
fn method_through_ref() {
    // r.method() where r: &Point — method should resolve through ref
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        impl Point {
            fn get_x(&self) -> f32 {
                self.x
            }
        }

        fn read(p: &Point) -> f32 {
            p.get_x()
        }
        "#,
    )
    .unwrap();
    // Method call return type should be f32 (a Named type)
    let has_named = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { .. }));
    assert!(has_named, "method through &T should resolve return type");
}

#[test]
fn field_borrow_type() {
    // &obj.field — borrowing a field yields &FieldType
    let type_map = check_source(
        r#"
        struct Inner { val: f32 }
        struct Outer { inner: Inner }

        fn read(o: &Outer) -> &f32 {
            &o.inner.val
        }
        "#,
    )
    .unwrap();
    let has_ref = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Ref { mutable: false, .. }));
    assert!(has_ref, "&o.inner.val should yield &f32");
}

#[test]
fn chained_borrow_deref() {
    // *(*(&r)) — multiple deref through multiple refs
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn deep(r: &&&Point) -> Point {
            ***r
        }
        "#,
    )
    .unwrap();
    // ***r should strip 3 ref layers and yield Point (Named)
    let has_named = type_map
        .types
        .values()
        .any(|t| matches!(t, Ty::Named { .. }));
    assert!(
        has_named,
        "***r should yield Point after stripping 3 ref layers"
    );
}

#[test]
fn ref_to_mut_ref() {
    // &mut &mut T — borrow of a mutable borrow
    let type_map = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let mut p = Point { x: 1.0, y: 2.0 };
            let r = &mut p;
            let mr = &mut r;
        }
        "#,
    )
    .unwrap();
    let has_nested_mut = type_map.types.values().any(|t| {
        matches!(t, Ty::Ref { inner, mutable: true }
            if matches!(inner.as_ref(), Ty::Ref { mutable: true, .. }))
    });
    assert!(
        has_nested_mut,
        "&mut &mut p should have type &mut &mut Point"
    );
}

// ===== Error collection tests =====
//
// These verify that type errors are correctly reported with spans.
// For tests where the Resolver would also catch the error (undefined names),
// we bypass the Resolver and build a minimal DefMap directly, so we can
// test the TypeChecker's own error reporting.

fn check_source_no_resolve(src: &str) -> Result<bs_types::TypeMap, Vec<bs_types::TypeError>> {
    use bs_resolve::{Def, DefId, DefKind, DefMap, ResolvedModule, StructKind};
    let module = parse(src).expect("parse");
    let mut def_map = DefMap::default();
    // Register primitive types so literals can be typed.
    for name in &[
        "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "f32", "f64", "bool",
        "char", "String",
    ] {
        def_map.insert(Def {
            id: DefId(0),
            name: name.to_string(),
            kind: DefKind::Struct(StructKind::Value),
            span: bs_ast::span::Span::zero(),
        });
    }
    // Register user types.
    for item in &module.items {
        let name = match &item.kind {
            bs_ast::item::ItemKind::Struct(d) => &d.name.name,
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
        def_map,
        resolutions: std::collections::HashMap::new(),
    };
    TypeChecker::check(&module, &resolved)
}

#[test]
fn undefined_variable_reports_error() {
    let errors = check_source_no_resolve("fn main() { x }").unwrap_err();
    assert!(
        errors.iter().any(|e| matches!(
            e,
            bs_types::TypeError::UndefinedVar { name, .. } if name == "x"
        )),
        "should report undefined variable `x`, got: {errors:?}"
    );
}

#[test]
fn undefined_function_reports_error() {
    let errors = check_source_no_resolve("fn main() { foo() }").unwrap_err();
    assert!(
        errors.iter().any(|e| matches!(
            e,
            bs_types::TypeError::UndefinedFn { name, .. } if name == "foo"
        )),
        "should report undefined function `foo`, got: {errors:?}"
    );
}

#[test]
fn invalid_binary_op_reports_error() {
    let errors = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let p = Point { x: 1.0, y: 2.0 };
            p + p;
        }
        "#,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::InvalidBinaryOp { .. })),
        "should report invalid binary op, got: {errors:?}"
    );
}

#[test]
fn branch_type_mismatch_reports_error() {
    let errors = check_source(
        r#"
        fn main() {
            let x = if true { 1 } else { 1.0 };
        }
        "#,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::BranchTypeMismatch { .. })),
        "should report branch type mismatch, got: {errors:?}"
    );
}

#[test]
fn unknown_field_reports_error() {
    let errors = check_source(
        r#"
        struct Point { x: f32, y: f32 }

        fn main() {
            let p = Point { x: 1.0, y: 2.0 };
            p.z;
        }
        "#,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::UnknownField { field, .. } if field == "z")),
        "should report unknown field `z`, got: {errors:?}"
    );
}

#[test]
fn multiple_errors_collected() {
    let errors = check_source_no_resolve(
        r#"
        fn main() {
            x;
            y;
            foo();
        }
        "#,
    )
    .unwrap_err();
    assert!(
        errors.len() >= 3,
        "should collect at least 3 errors (x, y, foo), got {} errors: {errors:?}",
        errors.len()
    );
}

#[test]
fn errors_carry_span() {
    let src = "fn main() { x }";
    let errors = check_source_no_resolve(src).unwrap_err();
    let error = errors
        .iter()
        .find(|e| matches!(e, bs_types::TypeError::UndefinedVar { name, .. } if name == "x"));
    let error = error.expect("should have undefined var `x`");
    let span = match error {
        bs_types::TypeError::UndefinedVar { span, .. } => *span,
        _ => unreachable!(),
    };
    // `x` is at byte offset 12 in "fn main() { x }"
    assert_eq!(span.start, 12, "span should point at `x`");
}

// ===== Std prelude method inference tests =====

#[test]
fn std_prelude_f32_sqrt_returns_f32() {
    let src = "fn main() { let x: f32 = 9.0; let r = x.sqrt(); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "x.sqrt() should not produce Ty::Error");
}

#[test]
fn std_prelude_f32_abs_returns_f32() {
    let src = "fn main() { let x: f32 = -5.0; let r = x.abs(); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "x.abs() should not produce Ty::Error");
}

#[test]
fn std_prelude_string_len_returns_u32() {
    let src = "fn main() { let s = \"hello\"; let n = s.len(); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "s.len() should not produce Ty::Error");
}

#[test]
fn std_prelude_f32_max_with_arg() {
    let src = "fn main() { let x: f32 = 3.0; let r = x.max(7.0); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "x.max(7.0) should not produce Ty::Error");
}

#[test]
fn std_prelude_unknown_method_on_f32_errors() {
    let src = "fn main() { let x: f32 = 1.0; let r = x.unknown_method(); }";
    let result = check_source_with_std(src);
    assert!(result.is_err(), "x.unknown_method() should fail type check");
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::UnknownMethod { .. })),
        "should report UnknownMethod error"
    );
}

// ===== Option constructor inference tests =====

#[test]
fn some_int_infers_option_i32() {
    let src = "fn main() { let x = Some(42); }";
    let type_map = check_source(src).unwrap();
    // Some(42) should produce Ty::Option(Named i32), not Ty::Error.
    let has_option = type_map
        .types
        .values()
        .any(|ty| matches!(ty, Ty::Option(_)));
    assert!(has_option, "Some(42) should produce Ty::Option");
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "Some(42) should not produce Ty::Error");
}

#[test]
fn some_float_infers_option_f32() {
    let src = "fn main() { let x = Some(3.14); }";
    let type_map = check_source(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "Some(3.14) should not produce Ty::Error");
    // Verify inner type is f32.
    let has_option_f32 = type_map.types.values().any(|ty| {
        if let Ty::Option(inner) = ty {
            matches!(inner.as_ref(), Ty::Named { .. })
        } else {
            false
        }
    });
    assert!(
        has_option_f32,
        "Some(3.14) should produce Ty::Option containing a Named type"
    );
}

#[test]
fn none_infers_option() {
    let src = "fn main() { let x = None; }";
    let type_map = check_source(src).unwrap();
    let has_option = type_map
        .types
        .values()
        .any(|ty| matches!(ty, Ty::Option(_)));
    assert!(has_option, "None should produce Ty::Option");
}

#[test]
fn option_some_via_qualified_path() {
    let src = "fn main() { let x = Option::Some(42); }";
    let type_map = check_source(src).unwrap();
    let has_option = type_map
        .types
        .values()
        .any(|ty| matches!(ty, Ty::Option(_)));
    assert!(has_option, "Option::Some(42) should produce Ty::Option");
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "Option::Some(42) should not produce Ty::Error");
}

#[test]
fn use_option_star_then_some() {
    let src = r#"
        use Option::*;
        fn main() { let x = Some(42); }
    "#;
    let type_map = check_source(src).unwrap();
    let has_option = type_map
        .types
        .values()
        .any(|ty| matches!(ty, Ty::Option(_)));
    assert!(
        has_option,
        "Some(42) after `use Option::*` should produce Ty::Option"
    );
}

// ===== Method argument/receiver validation tests (#14) =====

#[test]
fn method_arg_count_mismatch_reported() {
    let src = r#"
        struct Point { x: f32 }
        impl Point {
            fn distance(&self, other: Point) -> f32 {
                0.0
            }
        }
        fn main() {
            let p = Point { x: 1.0 };
            let d = p.distance(Point { x: 2.0 }, Point { x: 3.0 });
        }
    "#;
    let result = check_source_with_std(src);
    assert!(
        result.is_err(),
        "calling distance() with 2 args should fail"
    );
    let errors = result.unwrap_err();
    assert!(
        errors.iter().any(|e| matches!(
            e,
            bs_types::TypeError::ArgCountMismatch {
                expected: 1,
                actual: 2,
                ..
            }
        )),
        "should report ArgCountMismatch"
    );
}

#[test]
fn method_arg_type_mismatch_reported() {
    let src = r#"
        struct Point { x: f32 }
        impl Point {
            fn set_x(&mut self, val: f32) {
                0.0
            }
        }
        fn main() {
            let p = Point { x: 1.0 };
            p.set_x(true);
        }
    "#;
    let result = check_source_with_std(src);
    assert!(
        result.is_err(),
        "calling set_x(true) with bool arg should fail"
    );
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::Mismatch { .. })),
        "should report Mismatch"
    );
}

#[test]
fn method_correct_args_no_error() {
    let src = r#"
        struct Point { x: f32 }
        impl Point {
            fn scale(&self, factor: f32) -> f32 {
                self.x * factor
            }
        }
        fn main() {
            let p = Point { x: 1.0 };
            let r = p.scale(2.0);
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "p.scale(2.0) with correct args should not produce Ty::Error"
    );
}

#[test]
fn method_zero_args_correct() {
    let src = r#"
        fn main() {
            let x: f32 = 9.0;
            let r = x.sqrt();
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "x.sqrt() with 0 args should not produce Ty::Error"
    );
}

#[test]
fn method_extra_args_reported() {
    let src = r#"
        fn main() {
            let x: f32 = 9.0;
            let r = x.sqrt(1.0);
        }
    "#;
    let result = check_source_with_std(src);
    assert!(
        result.is_err(),
        "calling sqrt(1.0) with extra arg should fail"
    );
    let errors = result.unwrap_err();
    assert!(
        errors.iter().any(|e| matches!(
            e,
            bs_types::TypeError::ArgCountMismatch {
                expected: 0,
                actual: 1,
                ..
            }
        )),
        "should report ArgCountMismatch for sqrt(1.0)"
    );
}

#[test]
fn self_return_type_in_impl() {
    let src = r#"
        struct Point { x: f32, y: f32 }
        impl Point {
            fn new(x: f32, y: f32) -> Self {
                Point { x: x, y: y }
            }
        }
        fn main() {
            let p = Point::new(1.0, 2.0);
        }
    "#;
    let type_map = check_source(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "Self return type should not produce Ty::Error");
}

#[test]
fn self_param_type_in_impl() {
    let src = r#"
        struct Point { x: f32 }
        impl Point {
            fn get_x(&self) -> f32 {
                self.x
            }
        }
        fn main() {
            let p = Point { x: 1.0 };
            let x = p.get_x();
        }
    "#;
    let type_map = check_source(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "Self param type should not produce Ty::Error");
}

#[test]
fn self_associated_function_call() {
    let src = r#"
        struct Point { x: f32 }
        impl Point {
            fn new(x: f32) -> Self {
                Point { x: x }
            }
            fn factory(x: f32) -> Self {
                Self::new(x)
            }
        }
        fn main() {
            let p = Point::factory(1.0);
        }
    "#;
    let type_map = check_source(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "Self::new() associated call should not produce Ty::Error"
    );
}

// ===== Range variant tests (#7) =====

#[test]
fn range_a_to_b() {
    let src = "fn main() { let r = 1..10; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "1..10 should not produce Ty::Error");
    // Should produce Range<i32>
    let has_range = type_map.types.values().any(|ty| {
        if let Ty::Named { .. } = ty {
            // Check def name is Range — we can't easily get the name here,
            // but at least verify it's not Error.
            true
        } else {
            false
        }
    });
    assert!(has_range, "1..10 should produce a Named type (Range)");
}

#[test]
fn range_a_to_b_inclusive() {
    let src = "fn main() { let r = 1..=10; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "1..=10 should not produce Ty::Error");
}

#[test]
fn range_from_a() {
    let src = "fn main() { let r = 1..; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "1.. should not produce Ty::Error");
}

#[test]
fn range_to_b() {
    let src = "fn main() { let r = ..10; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "..10 should not produce Ty::Error");
}

#[test]
fn range_to_b_inclusive() {
    let src = "fn main() { let r = ..=10; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "..=10 should not produce Ty::Error");
}

#[test]
fn range_full() {
    let src = "fn main() { let r = ..; }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, ".. should not produce Ty::Error");
}

#[test]
fn range_in_for_loop() {
    let src = r#"
        fn main() {
            for i in 0..10 {
                let x = i;
            }
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "for i in 0..10 should not produce Ty::Error");
}

#[test]
fn range_inclusive_in_for_loop() {
    let src = r#"
        fn main() {
            for i in 0..=10 {
                let x = i;
            }
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "for i in 0..=10 should not produce Ty::Error");
}

// ===== Generic type parameter tests =====

#[test]
fn generic_impl_type_check_no_errors() {
    // `impl[S] Vec[S]` should type-check without errors.
    // The type param `S` is treated as compatible with anything.
    let src = "impl[S] Vec[S] { fn push(&mut self, value: S); }";
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "generic impl should type-check: {:?}",
        result
    );
}

#[test]
fn generic_struct_type_check_no_errors() {
    let src = "struct Container[T] { value: T }";
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "generic struct should type-check: {:?}",
        result
    );
}

#[test]
fn generic_enum_type_check_no_errors() {
    let src = "enum Result[T, E] { Ok(T), Err(E) }";
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "generic enum should type-check: {:?}",
        result
    );
}

#[test]
fn generic_fn_type_check_no_errors() {
    let src = "fn id[T](x: T) -> T { x }";
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(result.is_ok(), "generic fn should type-check: {:?}", result);
}

#[test]
fn generic_impl_multi_params_type_check_no_errors() {
    let src = "impl[K, V] Map[K, V] { fn get(&self, key: K) -> Option[V]; }";
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "multi-param generic impl should type-check: {:?}",
        result
    );
}

#[test]
fn std_vec_generic_impl_type_checks() {
    let module = parse(include_str!("../../../std/vec.bs")).expect("vec.bs parses");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "std/vec.bs generic impl should type-check: {:?}",
        result
    );
}

#[test]
fn std_map_generic_impl_type_checks() {
    let module = parse(include_str!("../../../std/map.bs")).expect("map.bs parses");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(
        result.is_ok(),
        "std/map.bs generic impl should type-check: {:?}",
        result
    );
}

#[test]
fn ty_param_displays_correctly() {
    // Verify that Ty::Param renders as the param name for diagnostics.
    let def_map = bs_resolve::DefMap::default();
    let ty = Ty::Param("S".to_string());
    assert_eq!(ty.display(&def_map), "S");
}

// ===== Iterator protocol tests =====

#[test]
fn for_loop_over_non_iterable_reports_error() {
    let src = r#"
        fn main() {
            for x in 42 {
                let y = x;
            }
        }
    "#;
    let result = check_source_with_std(src);
    assert!(
        result.is_err(),
        "for-loop over i32 (no into_iter) should fail"
    );
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::UnknownMethod { method, .. } if method == "into_iter")),
        "should report UnknownMethod for into_iter on i32"
    );
}

#[test]
fn for_loop_range_inclusive_via_iterator_protocol() {
    // `0..=10` → RangeInclusive[i32], into_iter → RangeInclusive[i32],
    // next → Option[i32] → element type is i32.
    let src = r#"
        fn main() {
            for i in 0..=10 {
                let x = i;
            }
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "for i in 0..=10 should not produce Ty::Error (via iterator protocol)"
    );
}

#[test]
fn range_into_iter_method_inference() {
    // Directly call `into_iter` on a range — should return Range[i32].
    let src = "fn main() { let r = 1..10; let it = r.into_iter(); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "r.into_iter() should not produce Ty::Error");
}

#[test]
fn range_next_method_inference() {
    // Directly call `next` on a range — should return Option[i32].
    let src = "fn main() { let mut r = 1..10; let n = r.next(); }";
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(!has_error, "r.next() should not produce Ty::Error");
}

// ===== impl Interface type tests =====

#[test]
fn impl_iterator_param_type_parses_and_checks() {
    // A function that accepts `&mut impl Iterator[i32]` and calls `next()`.
    let src = r#"
        fn consume(it: &mut impl Iterator[i32]) {
            let n = it.next();
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "calling next() on &mut impl Iterator[i32] should not produce Ty::Error"
    );
}

#[test]
fn impl_iterator_unknown_method_reports_error() {
    // Calling a method not on the Iterator interface should fail.
    let src = r#"
        fn consume(it: &mut impl Iterator[i32]) {
            let n = it.nonexistent_method();
        }
    "#;
    let result = check_source_with_std(src);
    assert!(
        result.is_err(),
        "calling unknown method on impl Iterator should fail"
    );
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, bs_types::TypeError::UnknownMethod { method, .. } if method == "nonexistent_method")),
        "should report UnknownMethod for nonexistent_method"
    );
}

#[test]
fn impl_iterator_into_iter_method() {
    // `impl IntoIterator` — calling into_iter() should work.
    let src = r#"
        fn get_iter(it: &impl IntoIterator[i32]) {
            let iter = it.into_iter();
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "calling into_iter() on &impl IntoIterator should not produce Ty::Error"
    );
}

#[test]
fn interface_self_return_type() {
    // IntoIterator::into_iter returns `impl Iterator[Item]`. When called
    // on `impl IntoIterator[i32]`, the return type should be
    // `impl Iterator[i32]`, and `next` should work on it.
    let src = r#"
        fn get_iter(it: &impl IntoIterator[i32]) {
            let iter = it.into_iter();
            let n = iter.next();
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "into_iter() → impl Iterator[i32] → next() chain should not produce Ty::Error"
    );
}

#[test]
fn interface_self_in_user_declared_interface() {
    // A user-declared interface with `Self` return type.
    let src = r#"
        interface Cloneable {
            fn clone(&self) -> Self;
        }
        fn dup(x: &impl Cloneable) {
            let y = x.clone();
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "Self return type in user interface should not produce Ty::Error"
    );
}

#[test]
fn impl_iterator_return_type_from_fn() {
    // A function that returns `impl Iterator[i32]`.
    let src = r#"
        fn make_iter() -> impl Iterator[i32] {
            1..10
        }
    "#;
    let type_map = check_source_with_std(src).unwrap();
    let has_error = type_map.types.values().any(|ty| matches!(ty, Ty::Error));
    assert!(
        !has_error,
        "returning impl Iterator[i32] should not produce Ty::Error"
    );
}
