fn main() {
    let src = r#"
        fn main() {
            for i in 0..10 {
                i
            }
        }
    "#;
    let module = bs_ast::parse(src).unwrap();
    let resolved = bs_resolve::Resolver::resolve(&module).unwrap();
    let type_map = bs_types::TypeChecker::check(&module, &resolved).unwrap();
    for (k, v) in &type_map.types {
        eprintln!("  {k:?}: {v:?}");
    }
}
