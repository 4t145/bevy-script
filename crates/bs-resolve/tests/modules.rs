//! Integration tests for the module system — `mod foo;` and `use foo::bar;`.
//!
//! These tests use `load_from_sources` to build multi-module trees without
//! touching the filesystem, then run `Resolver::resolve_loaded` to verify
//! that names resolve correctly across module boundaries.

use std::collections::HashMap;

use bs_resolve::{DefKind, ModuleId, Namespace, Resolution, Resolver, load_from_sources};

/// Helper: load and resolve a multi-module tree from inline sources.
fn resolve_sources(root: &str, submodules: &[(&str, &str)]) -> bs_resolve::ResolvedModule {
    let mut sources: HashMap<String, String> = HashMap::new();
    for (path, src) in submodules {
        sources.insert((*path).to_string(), (*src).to_string());
    }
    let loaded = load_from_sources(root, &sources).expect("load");
    Resolver::resolve_loaded(&loaded).expect("resolve")
}

#[test]
fn mod_decl_registers_submodule_in_type_namespace() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() { }
        "#,
        &[("combat", "fn attack() {}")],
    );

    // `combat` should be a Module def in the root's type namespace.
    let combat_id = resolved
        .def_map
        .lookup(Namespace::Type, "combat")
        .expect("combat module should be in type namespace");
    let combat_def = resolved.def_map.get(combat_id).expect("combat def exists");
    assert!(
        matches!(combat_def.kind, DefKind::Module { .. }),
        "combat should be a Module def"
    );
}

#[test]
fn submodule_defs_are_in_their_own_module_scope() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() { }
        "#,
        &[("combat", "fn attack() {} #[component] struct Health(f32);")],
    );

    // `attack` and `Health` should NOT be in the root module's namespace.
    assert!(
        resolved
            .def_map
            .lookup(Namespace::Value, "attack")
            .is_none(),
        "attack should not be in root's value namespace"
    );
    assert!(
        resolved.def_map.lookup(Namespace::Type, "Health").is_none(),
        "Health should not be in root's type namespace"
    );

    // But they SHOULD be in the `combat` module's scope.
    let combat_id = resolved
        .def_map
        .lookup(Namespace::Type, "combat")
        .expect("combat module exists");
    let combat_def = resolved.def_map.get(combat_id).expect("combat def");
    let DefKind::Module { module_id } = combat_def.kind else {
        panic!("combat should be a Module");
    };
    assert!(
        resolved
            .def_map
            .lookup_in(Namespace::Value, "attack", module_id)
            .is_some(),
        "attack should be in combat's value namespace"
    );
    assert!(
        resolved
            .def_map
            .lookup_in(Namespace::Type, "Health", module_id)
            .is_some(),
        "Health should be in combat's type namespace"
    );
}

#[test]
fn path_resolution_walks_into_submodules() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() {
                let h = combat::Health(100.0);
                combat::attack();
            }
        "#,
        &[("combat", "fn attack() {} #[component] struct Health(f32);")],
    );

    // The `combat::Health` and `combat::attack` paths should have resolved.
    let combat_health_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| {
            matches!(r, Resolution::Def(id)
                if resolved.def_map.get(*id).is_some_and(|d| d.name == "Health"))
        })
        .count();
    assert_eq!(
        combat_health_resolutions, 1,
        "combat::Health should resolve to the Health def in combat module"
    );

    let combat_attack_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| {
            matches!(r, Resolution::Def(id)
                if resolved.def_map.get(*id).is_some_and(|d| d.name == "attack"))
        })
        .count();
    assert_eq!(
        combat_attack_resolutions, 1,
        "combat::attack should resolve to the attack def in combat module"
    );
}

#[test]
fn use_import_brings_name_into_current_module() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            use combat::Health;
            fn main() {
                let h = Health(100.0);
            }
        "#,
        &[("combat", "#[component] struct Health(f32);")],
    );

    // After `use combat::Health`, `Health` should be findable in the root
    // module's type namespace (as an alias to the def in `combat`).
    let health_id = resolved
        .def_map
        .lookup(Namespace::Type, "Health")
        .expect("Health should be imported into root namespace");

    // The imported def should be the same DefId as the one in `combat`.
    let combat_id = resolved
        .def_map
        .lookup(Namespace::Type, "combat")
        .expect("combat module exists");
    let combat_def = resolved.def_map.get(combat_id).expect("combat def");
    let DefKind::Module { module_id } = combat_def.kind else {
        panic!("combat should be a Module");
    };
    let combat_health_id = resolved
        .def_map
        .lookup_in(Namespace::Type, "Health", module_id)
        .expect("Health should be in combat's type namespace");

    assert_eq!(
        health_id, combat_health_id,
        "use should create an alias to the same DefId, not a duplicate"
    );
}

#[test]
fn use_glob_imports_all_public_defs() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            use combat::*;
            fn main() {
                let h = Health(100.0);
                attack();
            }
        "#,
        &[("combat", "fn attack() {} #[component] struct Health(f32);")],
    );

    // Both `Health` (type ns) and `attack` (value ns) should be importable.
    assert!(
        resolved.def_map.lookup(Namespace::Type, "Health").is_some(),
        "Health should be glob-imported into root type namespace"
    );
    assert!(
        resolved
            .def_map
            .lookup(Namespace::Value, "attack")
            .is_some(),
        "attack should be glob-imported into root value namespace"
    );
}

#[test]
fn pub_use_re_exports_but_private_use_does_not() {
    // `mid` imports two names from `leaf`: `Public` via `pub use` (re-exported)
    // and `Private` via a plain `use` (module-local only). The root globs `mid::*`
    // — it should see `Public` but NOT `Private`.
    let resolved = resolve_sources(
        r#"
            mod leaf;
            mod mid;
            use mid::*;
            fn main() { }
        "#,
        &[
            (
                "leaf",
                "#[component] struct Public(f32); #[component] struct Private(f32);",
            ),
            ("mid", "pub use leaf::Public; use leaf::Private;"),
        ],
    );

    assert!(
        resolved.def_map.lookup(Namespace::Type, "Public").is_some(),
        "`pub use` in mid should re-export Public through root's glob import"
    );
    assert!(
        resolved
            .def_map
            .lookup(Namespace::Type, "Private")
            .is_none(),
        "plain `use` in mid is private and must NOT be re-exported through glob"
    );

    // Sanity: within `mid` itself, the private import IS resolvable.
    let mid_id = resolved
        .def_map
        .lookup(Namespace::Type, "mid")
        .expect("mid module exists");
    let DefKind::Module { module_id } = resolved.def_map.get(mid_id).unwrap().kind else {
        panic!("mid should be a Module");
    };
    assert!(
        resolved
            .def_map
            .lookup_in(Namespace::Type, "Private", module_id)
            .is_some(),
        "the private import should still resolve locally inside mid"
    );
}

#[test]
fn use_group_imports_multiple_names() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            use combat::{Health, attack};
            fn main() {
                let h = Health(100.0);
                attack();
            }
        "#,
        &[("combat", "fn attack() {} #[component] struct Health(f32);")],
    );

    assert!(
        resolved.def_map.lookup(Namespace::Type, "Health").is_some(),
        "Health should be group-imported"
    );
    assert!(
        resolved
            .def_map
            .lookup(Namespace::Value, "attack")
            .is_some(),
        "attack should be group-imported"
    );
}

#[test]
fn nested_submodules_resolve_correctly() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() {
                let h = combat::health::Health(100.0);
            }
        "#,
        &[
            ("combat", "mod health;"),
            ("combat::health", "#[component] struct Health(f32);"),
        ],
    );

    // `combat::health::Health` should resolve through two module hops.
    let health_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| {
            matches!(r, Resolution::Def(id)
                if resolved.def_map.get(*id).is_some_and(|d| d.name == "Health"))
        })
        .count();
    assert_eq!(
        health_resolutions, 1,
        "combat::health::Health should resolve through nested modules"
    );
}

#[test]
fn use_in_submodule_imports_from_sibling() {
    let resolved = resolve_sources(
        r#"
            mod math;
            mod combat;
            fn main() {}
        "#,
        &[
            ("math", "#[component] struct Vec3(f32, f32, f32);"),
            ("combat", "use math::Vec3; fn attack(pos: Vec3) {}"),
        ],
    );

    // In the `combat` module, `Vec3` should be resolvable (via the use).
    let combat_id = resolved
        .def_map
        .lookup(Namespace::Type, "combat")
        .expect("combat module exists");
    let combat_def = resolved.def_map.get(combat_id).expect("combat def");
    let DefKind::Module { module_id } = combat_def.kind else {
        panic!("combat should be a Module");
    };
    assert!(
        resolved
            .def_map
            .lookup_in(Namespace::Type, "Vec3", module_id)
            .is_some(),
        "Vec3 should be imported into combat's type namespace via use"
    );
}

#[test]
fn submodule_fn_bodies_are_resolved() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() {}
        "#,
        &[(
            "combat",
            "#[component] struct Health(f32); fn attack(h: Health) { let x = h; }",
        )],
    );

    // The `attack` function's body should have been resolved — the `h`
    // parameter should resolve to a Local.
    let local_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| matches!(r, Resolution::Local(_)))
        .count();
    assert!(
        local_resolutions >= 1,
        "expected at least one local resolution in submodule fn body, got {local_resolutions}"
    );
}

#[test]
fn defids_are_globally_unique_across_modules() {
    let resolved = resolve_sources(
        r#"
            mod combat;
            fn main() {}
        "#,
        &[("combat", "fn attack() {} #[component] struct Health(f32);")],
    );

    // Collect all DefIds and ensure none are duplicated (proving the flat
    // id space works — no two modules should produce the same DefId).
    let mut all_ids: Vec<_> = resolved.def_map.iter().map(|d| d.id.0).collect();
    all_ids.sort_unstable();
    let before = all_ids.len();
    all_ids.dedup();
    assert_eq!(
        before,
        all_ids.len(),
        "DefIds should be globally unique — found duplicates"
    );
}

#[test]
fn root_module_id_is_zero() {
    assert_eq!(ModuleId(0), bs_resolve::DefMap::root_module());
}

// ===== Enum variant import tests =====

#[test]
fn use_enum_variant_single_import() {
    // `use Option::Some;` — should bring the Some constructor into value ns.
    let src = r#"
        use Option::Some;
        fn main() {
            let x = Some(42);
        }
    "#;
    let module = bs_ast::parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");

    // `Some` should be findable in the root module's value namespace.
    assert!(
        resolved.def_map.lookup(Namespace::Value, "Some").is_some(),
        "Some should be imported into value namespace via use Option::Some"
    );
}

#[test]
fn use_enum_glob_import() {
    // `use Option::*;` — should bring both Some and None into value ns.
    let src = r#"
        use Option::*;
        fn main() {
            let a = Some(1);
            let b = None;
        }
    "#;
    let module = bs_ast::parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");

    assert!(
        resolved.def_map.lookup(Namespace::Value, "Some").is_some(),
        "Some should be glob-imported from Option"
    );
    assert!(
        resolved.def_map.lookup(Namespace::Value, "None").is_some(),
        "None should be glob-imported from Option"
    );
    // Also check type namespace — variants should be there too.
    assert!(
        resolved.def_map.lookup(Namespace::Type, "Some").is_some(),
        "Some variant should be in type namespace via glob"
    );
    assert!(
        resolved.def_map.lookup(Namespace::Type, "None").is_some(),
        "None variant should be in type namespace via glob"
    );
}

#[test]
fn use_enum_variant_group_import() {
    // `use Option::{Some, None};` — group import of variants.
    let src = r#"
        use Option::{Some, None};
        fn main() {
            let a = Some(1);
            let b = None;
        }
    "#;
    let module = bs_ast::parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");

    assert!(
        resolved.def_map.lookup(Namespace::Value, "Some").is_some(),
        "Some should be group-imported"
    );
    assert!(
        resolved.def_map.lookup(Namespace::Value, "None").is_some(),
        "None should be group-imported"
    );
}

#[test]
fn use_enum_variant_from_submodule() {
    // Enum in a sub-module, imported via `use combat::Faction::Player;`
    let resolved = resolve_sources(
        r#"
            mod combat;
            use combat::Faction::Player;
            fn main() {
                let p = Player;
            }
        "#,
        &[("combat", "enum Faction { Player, Enemy }")],
    );

    // `Player` should be in root value namespace (as a unit ctor).
    assert!(
        resolved
            .def_map
            .lookup(Namespace::Value, "Player")
            .is_some(),
        "Player variant ctor should be imported via use combat::Faction::Player"
    );
}
