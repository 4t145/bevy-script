//! Value-returning host-method path (`Op::HostMethod`) end to end, exercised
//! with the `AssetLoad` method: a hand-built chunk pushes a path string and
//! invokes `HostMethod { AssetLoad, key }`; the installed asset-load hook (a
//! real Bevy `AssetServer`) produces a `Handle<Mesh>`, which lands in an arena
//! slot the op returns. Proves the synchronous host-method通路 without the
//! script-compilation layer.

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, AssetServer, Handle};
use bevy_reflect::TypePath;
use bs_runtime::HostArena;
use bs_vm::{Chunk, ConstValue, HostMethodKind, IntrinsicRegistry, Op, Vm};

#[derive(Asset, TypePath)]
struct Mesh;

/// The script-side key standing for the `Mesh` asset type (arbitrary; the hook
/// maps it to the real type).
const MESH_KEY: u32 = 7;

#[test]
fn host_method_asset_load_returns_handle_slot() {
    // A real headless AssetServer to back the load hook.
    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Mesh>();
    let server = app
        .world()
        .get_resource::<AssetServer>()
        .expect("AssetServer")
        .clone();

    // Chunk: build the path string, HostMethod{AssetLoad, MESH_KEY}, return the
    // resulting arena-slot handle.
    let mut chunk = Chunk::new();
    let path_const = chunk.add_const(ConstValue::String("some/mesh.obj".to_string()));
    chunk.push_op(Op::StringNew {
        const_idx: path_const,
    });
    chunk.push_op(Op::HostMethod {
        kind: HostMethodKind::AssetLoad,
        key: MESH_KEY,
        layout: bs_vm::MemLayout::empty(),
    });
    chunk.push_op(Op::Return);
    chunk.local_count = 0;

    let mut host = HostArena::new();
    // The hook: map the key to Mesh's TypeId and load via the real AssetServer,
    // returning the produced Handle as a reflect value.
    host.set_asset_loader(Box::new(move |key, path| {
        if key != MESH_KEY {
            return Err(format!("unknown asset key {key}"));
        }
        let untyped = server
            .load_builder()
            .load_erased(std::any::TypeId::of::<Mesh>(), path.to_string());
        let typed: Handle<Mesh> = untyped.typed();
        Ok(Box::new(typed))
    }));

    let mut vm = Vm::new(vec![chunk], host);
    vm.set_imports(IntrinsicRegistry::with_builtins().build_table(&[]));
    let slot = vm.run().expect("vm run") as u32;

    // The returned slot holds a real Handle<Mesh>.
    let host = vm.into_host();
    let handle = host
        .reflect_downcast::<Handle<Mesh>>(slot)
        .expect("slot holds a concrete Handle<Mesh>");
    assert!(
        handle.path().is_some() || handle.id() != Handle::<Mesh>::default().id(),
        "asset load produced a distinct handle for the path"
    );
}
