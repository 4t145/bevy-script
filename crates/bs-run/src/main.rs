//! `bs-run` — a headless BevyScript runner.
//!
//! Reads a `.bs` source file (recursively resolving any `mod foo;` sub-modules
//! from the same directory), compiles every `plugin { ... }` block into a
//! [`ScriptPlugin`](bs_runtime::ScriptPlugin), and drives them on a real Bevy
//! [`App`] with [`ScheduleRunnerPlugin`] as the main loop (no window, no
//! renderer). This is the end-to-end proof that a script becomes a live Bevy
//! app.
//!
//! Usage:
//! - `bs-run <script.bs> [frames]` — headless: run `frames` update ticks then
//!   exit (default one tick, enough for a `Startup` + one `Update` pass).
//! - `bs-run --window <script.bs>` — windowed: run on `DefaultPlugins` with a
//!   real window until closed (requires the `window` feature).

use std::process::ExitCode;
use std::time::Duration;

use bevy_app::{App, AppExit, Last, ScheduleRunnerPlugin};
use bevy_ecs::message::MessageWriter;
use bevy_ecs::resource::Resource;
use bevy_ecs::system::ResMut;

/// Frames to run when the caller doesn't specify a count.
const DEFAULT_FRAMES: u32 = 1;
/// Wait between ticks in `Loop` mode — zero, so a fixed-frame run finishes as
/// fast as possible.
const TICK_WAIT: Duration = Duration::ZERO;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut windowed = false;
    let mut path: Option<String> = None;
    let mut frames = DEFAULT_FRAMES;
    for arg in args.by_ref() {
        match arg.as_str() {
            "--window" => windowed = true,
            _ if path.is_none() => path = Some(arg),
            _ => match arg.parse::<u32>() {
                Ok(f) => frames = f,
                Err(_) => {
                    eprintln!("frames must be a positive integer, got `{arg}`");
                    return ExitCode::FAILURE;
                }
            },
        }
    }
    let Some(path) = path else {
        eprintln!("usage: bs-run [--window] <script.bs> [frames]");
        return ExitCode::FAILURE;
    };

    let result = if windowed {
        run_windowed(std::path::Path::new(&path))
    } else {
        run(std::path::Path::new(&path), frames)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Compile the script and run it on `DefaultPlugins` with a real window until
/// the window is closed (winit drives the loop).
///
/// # Errors
///
/// Returns `Err` if loading/compilation fails, or the binary was built without
/// the `window` feature.
#[cfg(feature = "window")]
fn run_windowed(path: &std::path::Path) -> Result<(), String> {
    let compiled = bs_runtime::compile_path(path)?;
    if compiled.plugins.is_empty() {
        return Err("script has no `plugin { ... }` block to run".to_string());
    }
    eprintln!("bs-run: {} plugin(s), windowed", compiled.plugins.len());

    let mut app = App::new();
    app.add_plugins(bevy::DefaultPlugins);

    // Bind common render components so scripts can `register`/`spawn` them as
    // real Bevy types. `Camera2d` is a unit struct with `#[require(..)]`, so
    // spawning it pulls in Camera/Projection/Frustum and activates 2D rendering.
    let mut natives = bs_runtime::NativeTypeRegistry::new();
    natives.bind::<bevy::prelude::Camera2d>("Camera2d");
    natives.bind::<bevy::prelude::Transform>("Transform");
    natives.bind::<bevy::prelude::Sprite>("Sprite");
    // 3D scene components. `Camera3d`/lights are unit-ish structs whose
    // `#[require(..)]` pulls in Camera/Projection/etc; `Mesh3d` and
    // `MeshMaterial3d<StandardMaterial>` are tuple structs holding asset handles.
    natives.bind::<bevy::prelude::Camera3d>("Camera3d");
    natives.bind::<bevy::prelude::PointLight>("PointLight");
    natives.bind::<bevy::prelude::DirectionalLight>("DirectionalLight");
    natives.bind::<bevy::prelude::Mesh3d>("Mesh3d");
    natives
        .bind::<bevy::prelude::MeshMaterial3d<bevy::prelude::StandardMaterial>>("MeshMaterial3d");
    // `ClearColor` is a resource; bind it so a script can `register resource
    // ClearColor` and set the window background.
    natives.bind_resource::<bevy::prelude::ClearColor>("ClearColor");
    app.insert_resource(natives);

    // Asset builders: `meshes.add(Cuboid{..})` builds a real `Mesh`;
    // `materials.add(StandardMaterial{..})` inserts a real material (identity).
    let mut asset_registry = bs_runtime::NativeAssetRegistry::new();
    asset_registry.add_via::<bevy::prelude::Cuboid, bevy::prelude::Mesh>("Cuboid");
    asset_registry.add_via::<bevy::prelude::StandardMaterial, bevy::prelude::StandardMaterial>(
        "StandardMaterial",
    );
    app.insert_resource(asset_registry);

    // Input events: bind script message names to Bevy's real input messages so a
    // `reader motion: MouseMotion` consumes actual mouse movement (the plugin
    // installs a per-frame bridge draining `Messages<M>` into the script buffer).
    let mut messages = bs_runtime::NativeMessageRegistry::new();
    messages.bind_message::<bevy::input::mouse::MouseMotion>("MouseMotion");
    messages.bind_message::<bevy::input::mouse::MouseButtonInput>("MouseButtonInput");
    messages.bind_message::<bevy::input::mouse::MouseWheel>("MouseWheel");
    messages.bind_message::<bevy::input::keyboard::KeyboardInput>("KeyboardInput");
    app.insert_resource(messages);

    // Input polling: bind the `ButtonInput[T]` script type to Bevy's real
    // `ButtonInput<T>` resources so `input.pressed(KeyCode::Space)` queries live
    // key/mouse state.
    let mut inputs = bs_runtime::NativeInputRegistry::new();
    inputs.bind_button::<bevy::input::keyboard::KeyCode>("KeyCode");
    inputs.bind_button::<bevy::input::mouse::MouseButton>("MouseButton");
    app.insert_resource(inputs);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }
    app.run();
    Ok(())
}

/// Stub when built without the `window` feature.
#[cfg(not(feature = "window"))]
fn run_windowed(_path: &std::path::Path) -> Result<(), String> {
    Err("windowed mode requires building bs-run with `--features window`".to_string())
}

/// Compile the script at `path` (with its `mod` sub-modules) and drive its
/// plugins for `frames` ticks on a headless app.
///
/// # Errors
///
/// Returns `Err` if loading, resolution, or compilation fails.
fn run(path: &std::path::Path, frames: u32) -> Result<(), String> {
    let compiled = bs_runtime::compile_path(path)?;
    if compiled.plugins.is_empty() {
        return Err("script has no `plugin { ... }` block to run".to_string());
    }

    eprintln!(
        "bs-run: {} plugin(s), running {frames} frame(s) headless",
        compiled.plugins.len()
    );

    let mut app = App::new();
    // A headless main loop: run the schedule `frames` times, then exit.
    app.add_plugins(ScheduleRunnerPlugin::run_loop(TICK_WAIT));
    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // `run_loop` runs until `AppExit`; schedule the exit after `frames` ticks
    // via a frame counter so the process terminates deterministically.
    app.insert_resource(FrameBudget { remaining: frames });
    app.add_systems(Last, tick_budget);

    app.run();
    Ok(())
}

/// Counts down the remaining frames; the app exits when it reaches zero.
#[derive(Resource)]
struct FrameBudget {
    remaining: u32,
}

/// Decrement the frame budget each tick and request exit when it's spent.
fn tick_budget(mut budget: ResMut<FrameBudget>, mut exit: MessageWriter<AppExit>) {
    if budget.remaining <= 1 {
        exit.write(bevy_app::AppExit::Success);
    } else {
        budget.remaining -= 1;
    }
}
