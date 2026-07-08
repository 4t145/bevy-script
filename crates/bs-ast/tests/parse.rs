//! Integration test: parse real `.bs` source files and verify they fold into
//! a non-empty [`Module`] AST without panicking.
//!
//! The `.bs` fixtures under `tests/fixtures/` are shared with `bs-resolve`'s
//! resolve tests: this file verifies the AST folding layer, those verify name
//! resolution on the same sources.

use bs_ast::item::{ItemKind, Module};
use bs_ast::parse;

const FLAGSHIP: &str = include_str!("fixtures/flagship.bs");
const STRESS: &str = include_str!("fixtures/stress.bs");
const PLUGIN: &str = include_str!("fixtures/plugin.bs");
const MULTI_APP: &str = include_str!("fixtures/multi_app.bs");
const STD: &str = include_str!("../../../std/lib.bs");
const STD_PRIMITIVES: &str = include_str!("../../../std/primitives.bs");
const STD_STRING: &str = include_str!("../../../std/string.bs");
const STD_VEC: &str = include_str!("../../../std/vec.bs");
const STD_MAP: &str = include_str!("../../../std/map.bs");
const STD_OPS: &str = include_str!("../../../std/ops.bs");
const STD_ITER: &str = include_str!("../../../std/iter.bs");

#[test]
fn flagship_parses_to_module() {
    let module = parse(FLAGSHIP).expect("flagship example should parse");
    assert!(!module.items.is_empty(), "flagship should produce items");
}

#[test]
fn stress_parses_to_module() {
    let module = parse(STRESS).expect("stress example should parse");
    assert!(!module.items.is_empty());
}

#[test]
fn plugin_parses_to_module() {
    let module = parse(PLUGIN).expect("plugin example should parse");
    // Plugin example should contain at least one plugin declaration.
    let has_plugin = module
        .items
        .iter()
        .any(|i| matches!(i.kind, ItemKind::Plugin(_)));
    assert!(has_plugin, "plugin.bs should declare at least one plugin");
}

#[test]
fn multi_app_parses_to_module() {
    let module = parse(MULTI_APP).expect("multi_app example should parse");
    let app_count = module
        .items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::App(_)))
        .count();
    assert_eq!(
        app_count, 3,
        "multi_app should declare 3 app variants (server/client/headless)"
    );
}

#[test]
fn empty_file_parses_to_empty_module() {
    let module = parse("").expect("empty file should parse");
    assert!(module.items.is_empty());
}

#[test]
fn simple_let_parses_to_module() {
    let src = "fn x() { let y = 5; }";
    let module: Module = parse(src).expect("simple fn should parse");
    assert_eq!(module.items.len(), 1);
}

#[test]
fn tuple_pattern_parses() {
    let src = "fn x() { let (a, b) = (1, 2); }";
    parse(src).expect("tuple pattern let should parse");
}

#[test]
fn constructor_pattern_parses() {
    let src = "fn x() { match y { Some(z) => z, None => 0 } }";
    parse(src).expect("constructor pattern should parse");
}

#[test]
fn struct_pattern_parses() {
    let src = "fn x() { let Point { a, b } = p; }";
    parse(src).expect("struct pattern should parse");
}

#[test]
fn invalid_source_returns_syntax_error() {
    let result = parse("this is not valid bevyscript");
    assert!(result.is_err());
}

#[test]
fn bare_attribute_parses() {
    let src = "#[intrinsic] fn foo() {}";
    let module = parse(src).expect("attr + fn should parse");
    let item = &module.items[0];
    assert_eq!(item.attrs.len(), 1);
    assert_eq!(item.attrs[0].name, "intrinsic");
    assert!(item.attrs[0].args.is_none());
}

#[test]
fn attribute_with_args_parses() {
    let src = "#[cfg(debug)] fn foo() {}";
    let module = parse(src).expect("attr with args + fn should parse");
    let item = &module.items[0];
    assert_eq!(item.attrs.len(), 1);
    assert_eq!(item.attrs[0].name, "cfg");
    assert_eq!(item.attrs[0].args.as_deref(), Some("debug"));
}

#[test]
fn multiple_attributes_parse() {
    let src = "#[intrinsic] #[cfg(debug)] fn foo() {}";
    let module = parse(src).expect("multiple attrs should parse");
    let item = &module.items[0];
    assert_eq!(item.attrs.len(), 2);
    assert_eq!(item.attrs[0].name, "intrinsic");
    assert_eq!(item.attrs[1].name, "cfg");
}

#[test]
fn attribute_on_struct_decl() {
    let src = "#[derive(Debug)] struct Point { x: f32 }";
    let module = parse(src).expect("attr on struct should parse");
    let item = &module.items[0];
    assert_eq!(item.attrs.len(), 1);
    assert_eq!(item.attrs[0].name, "derive");
    assert_eq!(item.attrs[0].args.as_deref(), Some("Debug"));
}

#[test]
fn no_attributes_yields_empty_vec() {
    let src = "fn foo() {}";
    let module = parse(src).expect("fn without attr should parse");
    assert!(module.items[0].attrs.is_empty());
}

#[test]
fn use_forms_parse_with_visibility() {
    use bs_ast::ident::Visibility;
    use bs_ast::item::UseTree;

    // Plain `use` → private; `pub use` → public. Glob and group both parse.
    let cases = [
        ("use foo::Bar;", Visibility::Private, "path"),
        ("pub use foo::Bar;", Visibility::Public, "path"),
        ("use foo::*;", Visibility::Private, "glob"),
        ("pub use foo::*;", Visibility::Public, "glob"),
        ("use foo::{a, b};", Visibility::Private, "group"),
        ("pub use foo::{a, b};", Visibility::Public, "group"),
    ];
    for (src, vis, shape) in cases {
        let module = parse(src).unwrap_or_else(|e| panic!("`{src}` should parse: {e}"));
        let ItemKind::Use(u) = &module.items[0].kind else {
            panic!("`{src}` should be a use item");
        };
        assert_eq!(u.visibility, vis, "visibility of `{src}`");
        let got = match &u.tree {
            UseTree::Path { .. } => "path",
            UseTree::Glob { .. } => "glob",
            UseTree::Group { .. } => "group",
        };
        assert_eq!(got, shape, "tree shape of `{src}`");
    }
}

#[test]
fn pub_use_restricted_forms_parse() {
    // Rust-style restricted visibility on `use` should at least parse (only
    // pub-vs-private is acted on today; these fold to public).
    for src in [
        "pub(crate) use foo::Bar;",
        "pub(super) use foo::Bar;",
        "pub(self) use foo::Bar;",
        "pub(in a::b) use foo::Bar;",
    ] {
        parse(src).unwrap_or_else(|e| panic!("`{src}` should parse: {e}"));
    }
}

#[test]
fn std_bs_parses() {
    // Root lib.bs — just mod declarations.
    let module = parse(STD).expect("lib.bs should parse");
    assert!(!module.items.is_empty(), "lib.bs should produce items");
    // Should have one mod declaration per std sub-module.
    let mod_names: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Mod(d) => Some(d.name.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        mod_names.len(),
        16,
        "lib.bs should have 16 mod declarations"
    );
    assert!(mod_names.contains(&"primitives".to_string()));
    assert!(mod_names.contains(&"string".to_string()));
    assert!(mod_names.contains(&"vec".to_string()));
    assert!(mod_names.contains(&"map".to_string()));
    assert!(mod_names.contains(&"ops".to_string()));
    assert!(mod_names.contains(&"iter".to_string()));
    assert!(mod_names.contains(&"math".to_string()));
    assert!(mod_names.contains(&"transform".to_string()));
    assert!(mod_names.contains(&"camera".to_string()));
    assert!(mod_names.contains(&"light".to_string()));
    assert!(mod_names.contains(&"mesh".to_string()));
    assert!(mod_names.contains(&"pbr".to_string()));
    assert!(mod_names.contains(&"sprite".to_string()));
    assert!(mod_names.contains(&"input".to_string()));
    assert!(mod_names.contains(&"keyboard".to_string()));
    assert!(mod_names.contains(&"color".to_string()));
}

#[test]
fn std_primitives_bs_parses() {
    let module = parse(STD_PRIMITIVES).expect("primitives.bs should parse");
    let targets: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Impl(d) => Some(d.target.path()?.segments[0].name.clone()),
            _ => None,
        })
        .collect();
    assert!(targets.contains(&"f32".to_string()));
    assert!(targets.contains(&"f64".to_string()));
    assert!(targets.contains(&"i32".to_string()));
    assert!(targets.contains(&"i64".to_string()));
    assert!(targets.contains(&"u32".to_string()));
    assert!(targets.contains(&"u64".to_string()));
}

#[test]
fn std_string_bs_parses() {
    let module = parse(STD_STRING).expect("string.bs should parse");
    let targets: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Impl(d) => Some(d.target.path()?.segments[0].name.clone()),
            _ => None,
        })
        .collect();
    assert!(targets.contains(&"String".to_string()));
}

#[test]
fn std_vec_bs_parses() {
    let module = parse(STD_VEC).expect("vec.bs should parse");
    let targets: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Impl(d) => Some(d.target.path()?.segments[0].name.clone()),
            _ => None,
        })
        .collect();
    assert!(targets.contains(&"Vec".to_string()));
}

#[test]
fn std_map_bs_parses() {
    let module = parse(STD_MAP).expect("map.bs should parse");
    let targets: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Impl(d) => Some(d.target.path()?.segments[0].name.clone()),
            _ => None,
        })
        .collect();
    assert!(targets.contains(&"Map".to_string()));
}

#[test]
fn generic_impl_parses() {
    let src = "impl[S] Vec[S] { fn push(&mut self, value: S); }";
    let module = parse(src).expect("generic impl should parse");
    let impl_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Impl(d) => Some(d),
            _ => None,
        })
        .expect("should have an impl item");
    assert_eq!(impl_item.type_params.len(), 1, "should have 1 type param");
    assert_eq!(impl_item.type_params[0].name.name, "S");
    // Target should be `Vec[S]` — a Path with one type arg.
    use bs_ast::r#type::TypeBase;
    match &impl_item.target {
        TypeBase::Path { path, args } => {
            assert_eq!(path.segments.len(), 1);
            assert_eq!(path.segments[0].name, "Vec");
            assert_eq!(args.len(), 1, "Vec should have 1 type arg");
        }
        other => panic!("expected Path target, got {other:?}"),
    }
}

#[test]
fn generic_struct_parses() {
    let src = "struct Container[T] { value: T }";
    let module = parse(src).expect("generic struct should parse");
    let struct_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Struct(d) => Some(d),
            _ => None,
        })
        .expect("should have a struct item");
    assert_eq!(struct_item.type_params.len(), 1);
    assert_eq!(struct_item.type_params[0].name.name, "T");
}

#[test]
fn generic_enum_parses() {
    let src = "enum Result[T, E] { Ok(T), Err(E) }";
    let module = parse(src).expect("generic enum should parse");
    let enum_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Enum(d) => Some(d),
            _ => None,
        })
        .expect("should have an enum item");
    assert_eq!(enum_item.type_params.len(), 2);
    assert_eq!(enum_item.type_params[0].name.name, "T");
    assert_eq!(enum_item.type_params[1].name.name, "E");
}

#[test]
fn generic_fn_parses() {
    let src = "fn id[T](x: T) -> T { x }";
    let module = parse(src).expect("generic fn should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have a fn item");
    assert_eq!(fn_item.type_params.len(), 1);
    assert_eq!(fn_item.type_params[0].name.name, "T");
}

#[test]
fn generic_impl_multiple_params_parses() {
    let src = "impl[K, V] Map[K, V] { fn get(&self, key: K) -> Option[V]; }";
    let module = parse(src).expect("multi-param generic impl should parse");
    let impl_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Impl(d) => Some(d),
            _ => None,
        })
        .expect("should have an impl item");
    assert_eq!(impl_item.type_params.len(), 2);
    assert_eq!(impl_item.type_params[0].name.name, "K");
    assert_eq!(impl_item.type_params[1].name.name, "V");
}

#[test]
fn std_ops_bs_parses() {
    let module = parse(STD_OPS).expect("ops.bs should parse");
    let struct_names: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Struct(d) => Some(d.name.name.clone()),
            _ => None,
        })
        .collect();
    assert!(struct_names.contains(&"Range".to_string()));
    assert!(struct_names.contains(&"RangeInclusive".to_string()));
    assert!(struct_names.contains(&"RangeFrom".to_string()));
    assert!(struct_names.contains(&"RangeTo".to_string()));
    assert!(struct_names.contains(&"RangeToInclusive".to_string()));
    assert!(struct_names.contains(&"RangeFull".to_string()));
}

#[test]
fn std_iter_bs_parses() {
    let module = parse(STD_ITER).expect("iter.bs should parse");
    let iface_names: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Interface(d) => Some(d.name.name.clone()),
            _ => None,
        })
        .collect();
    assert!(iface_names.contains(&"Iterator".to_string()));
    assert!(iface_names.contains(&"IntoIterator".to_string()));
    // Check that Iterator has type params
    let iter_iface = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Interface(d) if d.name.name == "Iterator" => Some(d),
            _ => None,
        })
        .expect("should have Iterator interface");
    assert_eq!(iter_iface.type_params.len(), 1);
    assert_eq!(iter_iface.type_params[0].name.name, "Item");
}

#[test]
fn std_ops_bs_range_has_into_iter_and_next() {
    let module = parse(STD_OPS).expect("ops.bs should parse");
    // Find impl for Range
    let range_impl = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Impl(d) => {
                let target_name = d.target.path()?.segments.first().map(|s| s.name.as_str());
                if target_name == Some("Range") {
                    Some(d)
                } else {
                    None
                }
            }
            _ => None,
        })
        .expect("should have impl Range");
    let method_names: Vec<&str> = range_impl
        .methods
        .iter()
        .map(|m| m.name.name.as_str())
        .collect();
    assert!(method_names.contains(&"into_iter"));
    assert!(method_names.contains(&"next"));
}

// ===== String literal tests =====

#[test]
fn normal_string_literal_parses() {
    let src = "fn main() { let s = \"hello\\nworld\"; }";
    let module = parse(src).expect("should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have fn");
    // Extract the string literal from the let binding
    let stmt = &fn_item.body.stmts[0];
    let bs_ast::stmt::StmtKind::Let { value, .. } = &stmt.kind else {
        panic!("expected let");
    };
    let bs_ast::expr::Expr::Literal(lit) = &value else {
        panic!("expected literal");
    };
    match lit {
        bs_ast::literal::Literal::Str { value, .. } => {
            assert_eq!(value, "hello\nworld");
        }
        other => panic!("expected Str, got {other:?}"),
    }
}

#[test]
fn raw_string_literal_parses() {
    let src = "fn main() { let s = r\"hello\\nworld\"; }";
    let module = parse(src).expect("should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have fn");
    let stmt = &fn_item.body.stmts[0];
    let bs_ast::stmt::StmtKind::Let { value, .. } = &stmt.kind else {
        panic!("expected let");
    };
    let bs_ast::expr::Expr::Literal(lit) = &value else {
        panic!("expected literal");
    };
    match lit {
        bs_ast::literal::Literal::Str { value, .. } => {
            // Raw string — backslash is literal, not an escape
            assert_eq!(value, "hello\\nworld");
        }
        other => panic!("expected Str, got {other:?}"),
    }
}

#[test]
fn raw_string_with_hashes_parses() {
    let src = "fn main() { let s = r#\"he\"llo\"#; }";
    let module = parse(src).expect("should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have fn");
    let stmt = &fn_item.body.stmts[0];
    let bs_ast::stmt::StmtKind::Let { value, .. } = &stmt.kind else {
        panic!("expected let");
    };
    let bs_ast::expr::Expr::Literal(lit) = &value else {
        panic!("expected literal");
    };
    match lit {
        bs_ast::literal::Literal::Str { value, .. } => {
            assert_eq!(value, "he\"llo");
        }
        other => panic!("expected Str, got {other:?}"),
    }
}

#[test]
fn f_string_literal_parses() {
    let src = "fn main() { let s = f\"hello {name}\"; }";
    let module = parse(src).expect("should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have fn");
    let stmt = &fn_item.body.stmts[0];
    let bs_ast::stmt::StmtKind::Let { value, .. } = &stmt.kind else {
        panic!("expected let");
    };
    let bs_ast::expr::Expr::Literal(lit) = value else {
        panic!("expected Literal");
    };
    match lit {
        bs_ast::literal::Literal::FStr { segments, .. } => {
            assert_eq!(segments.len(), 2, "should have 2 segments");
            match &segments[0] {
                bs_ast::literal::FStrSegment::Text(t) => assert_eq!(t, "hello "),
                other => panic!("expected Text, got {other:?}"),
            }
            match &segments[1] {
                bs_ast::literal::FStrSegment::Interp(_) => {}
                other => panic!("expected Interp, got {other:?}"),
            }
        }
        other => panic!("expected FStr, got {other:?}"),
    }
}

#[test]
fn f_string_with_escaped_braces_parses() {
    let src = "fn main() { let s = f\"{{not interp}}\"; }";
    let module = parse(src).expect("should parse");
    let fn_item = module
        .items
        .iter()
        .find_map(|i| match &i.kind {
            ItemKind::Fn(d) => Some(d),
            _ => None,
        })
        .expect("should have fn");
    let stmt = &fn_item.body.stmts[0];
    let bs_ast::stmt::StmtKind::Let { value, .. } = &stmt.kind else {
        panic!("expected let");
    };
    let bs_ast::expr::Expr::Literal(lit) = &value else {
        panic!("expected literal");
    };
    match lit {
        bs_ast::literal::Literal::FStr { segments, .. } => {
            // Should be a single text segment with {not interp}
            assert_eq!(segments.len(), 1);
            match &segments[0] {
                bs_ast::literal::FStrSegment::Text(t) => assert_eq!(t, "{not interp}"),
                other => panic!("expected Text, got {other:?}"),
            }
        }
        other => panic!("expected FStr, got {other:?}"),
    }
}
