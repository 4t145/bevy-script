//! Script holds and passes an opaque asset handle: it reads a `Handle[A]` field
//! into a local and writes it into a sibling handle field. The script never
//! inspects the handle — it only moves it — and the destination ends up equal
//! to the source's real `bevy_asset::Handle`.

use bevy_app::App;
use bevy_asset::{Asset, Handle};
use bevy_ecs::component::Component;
use bevy_reflect::Reflect;
use bs_runtime::{NativeTypeRegistry, compile_module};

#[derive(Asset, Reflect)]
struct Mesh;

/// A native component with two handle fields; the script copies `from` to `to`.
#[derive(Component, Reflect)]
struct Swap {
    from: Handle<Mesh>,
    to: Handle<Mesh>,
}

const SRC: &str = r#"
struct Mesh {}

#[component] struct Swap {
    from: Handle[Mesh],
    to: Handle[Mesh],
}

system copy_handle(query q { s: &mut Swap }) {
    for p in q {
        let h = p.s.from;
        p.s.to = h;
    }
}

plugin Assets {
    register component Swap;
    schedule Update { system copy_handle; }
}
"#;

#[test]
fn script_holds_and_passes_handle() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Swap>("Swap");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // `from` is a distinct handle; `to` starts as the default. After the system,
    // `to` should equal `from`.
    let from = Handle::<Mesh>::Uuid(
        bevy_asset::uuid::Uuid::from_u128(0x1234),
        std::marker::PhantomData,
    );
    let to = Handle::<Mesh>::default();
    assert_ne!(from, to, "precondition: from and to differ");

    let e = app
        .world_mut()
        .spawn(Swap {
            from: from.clone(),
            to,
        })
        .id();

    app.update();

    let swap = app.world().entity(e).get::<Swap>().expect("swap");
    assert_eq!(
        swap.to, from,
        "script moved the opaque handle from `from` into `to`"
    );
}
