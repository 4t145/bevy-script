//! End-to-end `assets.add` with a *non-identity* conversion: the script builds a
//! `Spec`, but the asset stored is a different type `Grid` (`Spec: Into<Grid>`).
//! Proves `add_via::<Src, Asset>` converts the built source value into a
//! *different* target asset type — the mechanism a 3D cube needs
//! (`meshes.add(Cuboid { .. })` where `Cuboid: Into<Mesh>`), without depending
//! on the heavy `bevy_mesh` crate (which hangs the test harness under WSL).

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, Assets, Handle};
use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_reflect::Reflect;
use bs_runtime::{NativeAssetRegistry, NativeTypeRegistry, compile_module};

/// The source the script builds — a spec with a cell size.
#[derive(Reflect, Default)]
struct Spec {
    size: f32,
}

/// The asset actually stored — a grid derived from the spec (a *different* type).
#[derive(Asset, Reflect, Default)]
struct Grid {
    /// Cells across, computed from the spec's size (proves conversion ran).
    cells: u32,
}

impl From<Spec> for Grid {
    fn from(spec: Spec) -> Self {
        // A non-trivial conversion: 10 units per cell.
        Grid {
            cells: (spec.size / 10.0) as u32,
        }
    }
}

/// A native component holding a grid handle.
#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct GridRef(Handle<Grid>);

const SRC: &str = r#"
struct Grid {}
struct Spec { size: f32 }

#[component] struct GridRef(Handle[Grid]);

system setup(cmds: Commands, grids: Assets[Grid]) {
    let g: Handle[Grid] = grids.add(Spec { size: 80.0 });
    cmds.spawn(GridRef(g));
}

plugin Scene {
    register component GridRef;
    schedule Startup { system setup; }
}
"#;

#[test]
fn script_builds_grid_from_spec() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Grid>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<GridRef>("GridRef");
    app.insert_resource(natives);

    // `Spec` (the script's value) converts into a `Grid` (the asset stored).
    let mut assets = NativeAssetRegistry::new();
    assets.add_via::<Spec, Grid>("Spec");
    app.insert_resource(assets);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }
    app.update();

    let mut q = app.world_mut().query::<&GridRef>();
    let handle = q
        .iter(app.world())
        .next()
        .expect("GridRef spawned")
        .0
        .clone();
    let grids = app.world().resource::<Assets<Grid>>();
    let grid = grids.get(&handle).expect("grid built from spec and stored");
    // 80.0 / 10.0 = 8 cells — proves the Spec→Grid conversion ran on the value.
    assert_eq!(
        grid.cells, 8,
        "conversion computed cells from the built spec"
    );
}
