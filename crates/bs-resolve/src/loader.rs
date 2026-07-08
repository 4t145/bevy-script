//! Module loader — recursively loads source files based on `mod` declarations.
//!
//! Given a root source file, the loader:
//! 1. Parses the file into a [`Module`]
//! 2. Finds all `mod foo;` declarations
//! 3. Loads `foo.bs` from the same directory
//! 4. Recurses into sub-modules
//! 5. Returns a tree of modules
//!
//! This is a compile-time I/O layer that runs **before** the resolver.
//! The resolver then walks the module tree to build a single `DefMap`
//! with module-path-aware name resolution.

use std::collections::HashMap;
use std::path::{Path as FilePath, PathBuf};

use bs_ast::item::{Item, ItemKind, ModDecl, Module};

/// A loaded module tree — the root module plus its sub-modules.
#[derive(Debug, Clone)]
pub struct LoadedModule {
    /// The parsed AST.
    pub module: Module,
    /// The file path this module was loaded from.
    pub path: PathBuf,
    /// Sub-modules loaded via `mod foo;`, keyed by module name.
    pub children: Vec<(String, LoadedModule)>,
}

/// Load a source file and all its sub-modules.
///
/// Starting from `root_path`, parses the file, finds `mod` declarations,
/// and recursively loads sub-module files from the same directory.
///
/// # Errors
///
/// Returns a string error if a file cannot be read or parsed.
pub fn load(root_path: &FilePath) -> Result<LoadedModule, String> {
    load_recursive(root_path)
}

fn load_recursive(path: &FilePath) -> Result<LoadedModule, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

    let module =
        bs_ast::parse(&source).map_err(|e| format!("failed to parse {}: {e}", path.display()))?;

    let dir = path.parent().unwrap_or_else(|| FilePath::new("."));

    let mut children = Vec::new();
    for item in &module.items {
        if let ItemKind::Mod(ModDecl { name, .. }) = &item.kind {
            let sub_path = dir.join(format!("{}.bs", name.name));
            let sub_module = load_recursive(&sub_path)?;
            children.push((name.name.clone(), sub_module));
        }
    }

    Ok(LoadedModule {
        module,
        path: path.to_path_buf(),
        children,
    })
}

/// Load from source text (no file I/O — for testing).
///
/// Sub-modules are not loaded; only the root module is parsed.
pub fn load_from_source(source: &str) -> Result<LoadedModule, String> {
    let module = bs_ast::parse(source).map_err(|e| format!("parse error: {e}"))?;
    Ok(LoadedModule {
        module,
        path: PathBuf::from("<inline>"),
        children: Vec::new(),
    })
}

/// Load from a root source plus a map of sub-module sources (no file I/O).
///
/// `sources` maps module paths to source text. The key is a `::`-separated
/// module path relative to the root (e.g. `"combat"`, `"combat::health"`).
/// The loader parses the root, finds `mod foo;` declarations, looks up
/// `"foo"` in `sources`, parses it, and recurses.
///
/// This is the recommended way to test multi-module resolution without
/// touching the filesystem.
///
/// # Errors
///
/// Returns a string error if a source fails to parse or a sub-module
/// declared via `mod foo;` has no entry in `sources`.
pub fn load_from_sources(
    root_source: &str,
    sources: &HashMap<String, String>,
) -> Result<LoadedModule, String> {
    load_from_sources_recursive(root_source, "", sources)
}

fn load_from_sources_recursive(
    source: &str,
    module_path: &str,
    sources: &HashMap<String, String>,
) -> Result<LoadedModule, String> {
    let module =
        bs_ast::parse(source).map_err(|e| format!("parse error in `{module_path}`: {e}"))?;

    let mut children = Vec::new();
    for item in &module.items {
        if let ItemKind::Mod(ModDecl { name, .. }) = &item.kind {
            let child_path = if module_path.is_empty() {
                name.name.clone()
            } else {
                format!("{module_path}::{}", name.name)
            };
            let child_source = sources.get(&child_path).ok_or_else(|| {
                format!(
                    "module `{child_path}` declared via `mod {};` but no source provided",
                    name.name
                )
            })?;
            let child = load_from_sources_recursive(child_source, &child_path, sources)?;
            children.push((name.name.clone(), child));
        }
    }

    Ok(LoadedModule {
        module,
        path: PathBuf::from(format!("<inline:{module_path}>")),
        children,
    })
}

/// Walk the module tree and collect all items from all modules.
///
/// Returns a flat list of `(module_path, item)` pairs, where
/// `module_path` is the dotted path to the module (e.g. `""` for root,
/// `"foo"` for a sub-module, `"foo::bar"` for a nested one).
pub fn flatten(loaded: &LoadedModule) -> Vec<(String, &Item)> {
    let mut result = Vec::new();
    flatten_recursive(loaded, "", &mut result);
    result
}

fn flatten_recursive<'a>(
    loaded: &'a LoadedModule,
    prefix: &str,
    out: &mut Vec<(String, &'a Item)>,
) {
    for item in &loaded.module.items {
        out.push((prefix.to_string(), item));
    }
    for (name, child) in &loaded.children {
        let child_prefix = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}::{name}")
        };
        flatten_recursive(child, &child_prefix, out);
    }
}

// ===== Standard library prelude =====
//
// The std source files are embedded at compile time via `include_str!`.
// `load_std()` parses them into a `LoadedModule` tree that the resolver
// can collect before user code, making all std types and methods visible
// to name resolution and type checking.

/// The root std source (`std/lib.bs`).
const STD_LIB: &str = include_str!("../../../std/lib.bs");
/// Std sub-module sources, keyed by module path.
const STD_SOURCES: &[(&str, &str)] = &[
    ("primitives", include_str!("../../../std/primitives.bs")),
    ("string", include_str!("../../../std/string.bs")),
    ("vec", include_str!("../../../std/vec.bs")),
    ("map", include_str!("../../../std/map.bs")),
    ("ops", include_str!("../../../std/ops.bs")),
    ("iter", include_str!("../../../std/iter.bs")),
    ("math", include_str!("../../../std/math.bs")),
    ("color", include_str!("../../../std/color.bs")),
    ("transform", include_str!("../../../std/transform.bs")),
    ("camera", include_str!("../../../std/camera.bs")),
    ("light", include_str!("../../../std/light.bs")),
    ("mesh", include_str!("../../../std/mesh.bs")),
    ("pbr", include_str!("../../../std/pbr.bs")),
    ("sprite", include_str!("../../../std/sprite.bs")),
    ("input", include_str!("../../../std/input.bs")),
    ("keyboard", include_str!("../../../std/keyboard.bs")),
];

/// Load the standard library as a `LoadedModule` tree.
///
/// The std files are embedded at compile time — no filesystem access
/// needed. The returned tree can be fed to [`Resolver::resolve_loaded`]
/// or collected before user code via [`Resolver::with_std`].
///
/// # Panics
///
/// Panics if the std source fails to parse (a build-time programming error).
pub fn load_std() -> LoadedModule {
    let mut sources: HashMap<String, String> = HashMap::new();
    for (path, src) in STD_SOURCES {
        sources.insert((*path).to_string(), (*src).to_string());
    }
    load_from_sources(STD_LIB, &sources).expect("std lib should parse without errors")
}
