//! `ScriptPlugin` — a compiled BevyScript `plugin { ... }` block wrapped as a
//! Bevy [`Plugin`].
//!
//! A script plugin is an *assembly unit*: it declares which components/resources
//! to register, which resources to init, and which systems run under which
//! schedule label. [`ScriptPlugin::build`] mirrors that onto a real [`App`]:
//!
//! - `register component/resource T` → register a dynamic World component for
//!   the script type (via [`ComponentRegistry`]),
//! - `init resource T` → register the resource and insert a zero-initialized
//!   value,
//! - `schedule <Label> { system X; … }` → `app.add_systems(label, ScriptSystem)`
//!   for each system, wrapping its compiled chunk.
//!
//! MVP scope: schedule item ordering (`in_set` / `before` / `after`) and
//! `run_if` conditions are parsed but not yet applied — [`ScriptPlugin::build`]
//! logs a warning if it sees them so the gap is visible rather than silent.

use bevy_app::{App, Plugin};
use bevy_app::{First, Last, PostUpdate, PreUpdate, Startup, Update};
use bevy_ecs::component::ComponentId;
use bevy_ecs::schedule::ScheduleLabel;
use bevy_ecs::world::World;
use bs_ast::ident::Path;
use bs_ast::schedule::{PluginDecl, PluginItem, RegisterKind, ScheduleItem};
use bs_resolve::{DefId, DefMap, Namespace, PathResolution};
use bs_types::TypeMap;
use bs_vm::{Chunk, IntrinsicRegistry};

use crate::script_system::ScriptSystem;
use crate::world_bridge::ComponentRegistry;

/// A custom (script-declared) schedule label, keyed by its script name. Built-in
/// labels (`Update`, `Startup`, …) map to Bevy's own label types instead.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ScriptLabel(pub String);

/// A compiled system ready to be wrapped as a [`ScriptSystem`]: its entry chunk
/// plus callee chunks, its access signature, and its intrinsic import keys.
#[derive(Clone)]
pub struct SystemArtifact {
    /// The system's script name (also its debug name once scheduled).
    pub name: String,
    /// Entry chunk (`chunks[0]`) plus any callee chunks it references.
    pub chunks: Vec<Chunk>,
    /// The compiled system's access signature.
    pub sig: bs_types::SystemAccessSig,
    /// Intrinsic `(type, method)` import keys, in import-index order.
    pub import_keys: Vec<(String, String)>,
}

/// One resolved schedule entry: a system to run under a schedule label.
struct ScheduledSystem {
    label: LabelKind,
    system: DefId,
}

/// A resolved schedule label: a Bevy built-in, or a custom script label.
enum LabelKind {
    Update,
    Startup,
    First,
    PreUpdate,
    PostUpdate,
    Last,
    Custom(String),
}

impl LabelKind {
    /// Resolve a schedule label path to a built-in or custom label.
    ///
    /// The built-in names mirror Bevy's `bevy_app` schedule labels; any other
    /// name is treated as a custom [`ScriptLabel`].
    fn from_name(name: &str) -> Self {
        match name {
            "Update" => LabelKind::Update,
            "Startup" => LabelKind::Startup,
            "First" => LabelKind::First,
            "PreUpdate" => LabelKind::PreUpdate,
            "PostUpdate" => LabelKind::PostUpdate,
            "Last" => LabelKind::Last,
            other => LabelKind::Custom(other.to_string()),
        }
    }

    /// Add `system` to `app` under this label.
    fn add_system(&self, app: &mut App, system: ScriptSystem) {
        match self {
            LabelKind::Update => app.add_systems(Update, system),
            LabelKind::Startup => app.add_systems(Startup, system),
            LabelKind::First => app.add_systems(First, system),
            LabelKind::PreUpdate => app.add_systems(PreUpdate, system),
            LabelKind::PostUpdate => app.add_systems(PostUpdate, system),
            LabelKind::Last => app.add_systems(Last, system),
            LabelKind::Custom(name) => app.add_systems(ScriptLabel(name.clone()), system),
        };
    }
}

/// A type to register when the plugin builds: its script `DefId` and whether
/// it's a component or a resource (messages aren't wired yet).
struct RegisterDirective {
    def_id: DefId,
    kind: RegisterKind,
    /// `true` if this resource should also be inserted zero-initialized
    /// (from an `init resource` item).
    init: bool,
}

/// A compiled script plugin, addable to a Bevy [`App`] via `app.add_plugins`.
pub struct ScriptPlugin {
    name: String,
    registers: Vec<RegisterDirective>,
    scheduled: Vec<ScheduledSystem>,
    artifacts: Vec<SystemArtifact>,
    type_map: TypeMap,
    def_map: DefMap,
    intrinsics: IntrinsicRegistry,
    /// Names of plugins this one depends on (`use plugin X;`). The app assembler
    /// must add those before this one — see [`ScriptPlugin::dependencies`].
    dependencies: Vec<String>,
}

impl ScriptPlugin {
    /// Resolve a `plugin { ... }` declaration into a runnable [`ScriptPlugin`].
    ///
    /// `artifacts` are the already-compiled systems this plugin schedules (one
    /// per `system` item, matched by name). `type_map`/`def_map` come from
    /// checking the module the plugin lives in — they're needed to register the
    /// dynamic components/resources the plugin declares.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a `register`/`init`/`schedule` item names a type or
    /// system that doesn't resolve, or a scheduled system has no matching
    /// artifact. `use plugin X;` items are recorded as [`dependencies`] the app
    /// assembler must add first.
    ///
    /// [`dependencies`]: Self::dependencies
    pub fn resolve(
        decl: &PluginDecl,
        artifacts: Vec<SystemArtifact>,
        type_map: TypeMap,
        def_map: DefMap,
        intrinsics: IntrinsicRegistry,
    ) -> Result<Self, String> {
        let mut registers = Vec::new();
        let mut scheduled = Vec::new();
        let mut dependencies = Vec::new();

        for item in &decl.items {
            match item {
                PluginItem::Register { kind, ty, .. } => {
                    let def_id = resolve_type(&def_map, ty)?;
                    registers.push(RegisterDirective {
                        def_id,
                        kind: *kind,
                        init: false,
                    });
                }
                PluginItem::InitResource { ty, .. } => {
                    let def_id = resolve_type(&def_map, ty)?;
                    registers.push(RegisterDirective {
                        def_id,
                        kind: RegisterKind::Resource,
                        init: true,
                    });
                }
                PluginItem::Schedule(block) => {
                    let label_name = path_tail(&block.label);
                    for entry in &block.items {
                        let system = resolve_scheduled_system(&def_map, &artifacts, entry)?;
                        scheduled.push(ScheduledSystem {
                            label: LabelKind::from_name(&label_name),
                            system,
                        });
                    }
                }
                PluginItem::UsePlugin { plugin, .. } => {
                    dependencies.push(path_tail(plugin));
                }
            }
        }

        Ok(Self {
            name: decl.name.name.clone(),
            registers,
            scheduled,
            artifacts,
            type_map,
            def_map,
            intrinsics,
            dependencies,
        })
    }

    /// The script name of this plugin (its `plugin X { ... }` identifier).
    pub fn plugin_name(&self) -> &str {
        &self.name
    }

    /// Names of plugins this one depends on via `use plugin X;`. The app
    /// assembler must add those plugins before this one so their registrations
    /// and systems are in place.
    pub fn dependencies(&self) -> &[String] {
        &self.dependencies
    }

    /// Register a `register component X;` directive. If `X`'s name is bound in
    /// the World's [`NativeTypeRegistry`] to a real Rust component, register the
    /// native type (copy-in/out via reflection); otherwise register a dynamic
    /// (`DynamicStruct`-backed) component.
    fn register_component_directive(
        &self,
        registry: &mut ComponentRegistry,
        world: &mut World,
        def_id: DefId,
    ) -> Result<ComponentId, String> {
        let name = self.def_map.get(def_id).map(|d| d.name.to_string());
        let native_result = name.and_then(|name| {
            world.get_resource::<crate::native::NativeTypeRegistry>()?;
            // Take the registry out so we can pass `&mut World` to the closure,
            // then restore it.
            let native = world.remove_resource::<crate::native::NativeTypeRegistry>()?;
            let result = native.register(
                &name,
                registry,
                world,
                def_id,
                &self.type_map,
                &self.def_map,
            );
            world.insert_resource(native);
            result
        });
        match native_result {
            Some(result) => result,
            None => registry.register_component(world, def_id, &self.type_map, &self.def_map),
        }
    }

    /// If `def_id`'s message name is bound in the World's [`NativeMessageRegistry`],
    /// install its per-frame bridge (drains the native Bevy `Messages<M>` into the
    /// script buffer under this message's `DefId` key). No-op otherwise, leaving a
    /// script-declared `#[message]` to use its own dynamic buffer.
    fn install_native_message_bridge(&self, app: &mut App, def_id: DefId) {
        let Some(name) = self.def_map.get(def_id).map(|d| d.name.to_string()) else {
            return;
        };
        // Take the registry out so the bridge closure can borrow `&mut App`, then
        // restore it (mirrors the component/resource native paths).
        let Some(native) = app
            .world_mut()
            .remove_resource::<crate::native::NativeMessageRegistry>()
        else {
            return;
        };
        native.install(&name, app, def_id.0);
        app.world_mut().insert_resource(native);
    }

    /// Register a `register resource X;` directive: native (bound in
    /// `NativeTypeRegistry`) or dynamic, mirroring the component path.
    fn register_resource_directive(
        &self,
        registry: &mut ComponentRegistry,
        world: &mut World,
        def_id: DefId,
    ) -> Result<ComponentId, String> {
        let name = self.def_map.get(def_id).map(|d| d.name.to_string());
        let native_result = name.and_then(|name| {
            let native = world.remove_resource::<crate::native::NativeTypeRegistry>()?;
            let result = native.register_resource_binding(&name, registry, world, def_id);
            world.insert_resource(native);
            result
        });
        match native_result {
            Some(result) => result,
            None => registry.register_resource(world, def_id, &self.type_map, &self.def_map),
        }
    }

    /// Build a [`ScriptSystem`] for the artifact at `def_id`'s system, sharing
    /// `registry` (so it sees the same dynamic `ComponentId`s).
    fn make_system(&self, def_id: DefId, registry: &ComponentRegistry) -> Option<ScriptSystem> {
        let name = self.def_map.get(def_id)?.name.to_string();
        let artifact = self.artifacts.iter().find(|a| a.name == name)?;
        let mut system = ScriptSystem::new(
            artifact.name.clone(),
            artifact.chunks.clone(),
            artifact.sig.clone(),
            registry.clone(),
            self.intrinsics.clone(),
            artifact.import_keys.clone(),
        );
        // Give the system the type def id → name map so run-time host methods
        // (`assets.load`/`assets.add`, `input.pressed`) can resolve their def-id
        // key against the native registries.
        system.set_type_key_names(self.type_key_names());
        Some(system)
    }

    /// Map every named nominal type (struct **and** enum) def id → its script
    /// name. Used at run time to resolve a def-id key against the native
    /// registries: asset loaders/reservers key on struct names (`Cuboid`,
    /// `StandardMaterial`), button pollers on enum names (`KeyCode`,
    /// `MouseButton`). A name absent from a given registry is simply skipped.
    fn type_key_names(&self) -> std::collections::HashMap<u32, String> {
        self.def_map
            .iter()
            .filter(|def| {
                matches!(
                    def.kind,
                    bs_resolve::DefKind::Struct(_) | bs_resolve::DefKind::Enum
                )
            })
            .map(|def| (def.id.0, def.name.to_string()))
            .collect()
    }
}

impl Plugin for ScriptPlugin {
    fn build(&self, app: &mut App) {
        // Start from any registry a previously-added plugin left in the World
        // (e.g. a `use plugin` dependency), so its component/resource ids stay
        // valid and this plugin's registrations extend rather than replace them.
        let mut registry = app
            .world()
            .get_resource::<ComponentRegistry>()
            .cloned()
            .unwrap_or_default();
        let mut has_messages = false;

        // 1. Register declared components/resources/messages, and init the ones
        //    flagged `init resource`.
        for directive in &self.registers {
            let world = app.world_mut();
            // Messages register a dynamic buffer, not a World component.
            if directive.kind == RegisterKind::Message {
                has_messages = true;
                if let Err(e) = registry.register_message(
                    world,
                    directive.def_id,
                    &self.type_map,
                    &self.def_map,
                ) {
                    tracing::warn!(plugin = %self.name, error = %e, "register message failed");
                }
                // If the message name is bound to a native Bevy message
                // (`KeyboardInput`, `MouseMotion`, …), install the per-frame
                // bridge that drains `Messages<M>` into the script buffer, so a
                // `reader` reads real Bevy events with no further wiring.
                self.install_native_message_bridge(app, directive.def_id);
                continue;
            }
            let result = match directive.kind {
                RegisterKind::Component => {
                    self.register_component_directive(&mut registry, world, directive.def_id)
                }
                RegisterKind::Resource => {
                    self.register_resource_directive(&mut registry, world, directive.def_id)
                }
                RegisterKind::Message => unreachable!("handled above"),
            };
            let Ok(_) = result.inspect_err(|e| {
                tracing::warn!(plugin = %self.name, error = %e, "register failed");
            }) else {
                continue;
            };
            if directive.init {
                let world = app.world_mut();
                if let Err(e) = registry.insert_resource_with(world, directive.def_id, &[]) {
                    tracing::warn!(plugin = %self.name, error = %e, "init resource failed");
                }
            }
        }

        // 2. Schedule each system under its label, sharing the registry.
        for entry in &self.scheduled {
            let Some(system) = self.make_system(entry.system, &registry) else {
                tracing::warn!(
                    plugin = %self.name,
                    "no compiled artifact for scheduled system"
                );
                continue;
            };
            entry.label.add_system(app, system);
        }

        // 3. If the plugin declares messages, advance their buffers once per
        //    frame (drops >2-frame-old messages), mirroring Bevy's per-type
        //    message `update` system.
        if has_messages {
            app.add_systems(
                First,
                bevy_ecs::system::IntoSystem::into_system(crate::message::script_messages_update),
            );
        }

        // 4. Expose the built registry as a resource so host code can spawn the
        //    plugin's dynamic components/resources against the same ComponentIds.
        app.world_mut().insert_resource(registry);
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// Resolve a single-or-multi-segment type path to its `DefId`.
fn resolve_type(def_map: &DefMap, path: &Path) -> Result<DefId, String> {
    match def_map.resolve_path(Namespace::Type, path) {
        Some(PathResolution::Resolved(id)) => Ok(id),
        _ => Err(format!("unresolved type `{}`", path_tail(path))),
    }
}

/// Resolve a scheduled system path to its `DefId`, checking a matching artifact
/// exists.
fn resolve_scheduled_system(
    def_map: &DefMap,
    artifacts: &[SystemArtifact],
    entry: &ScheduleItem,
) -> Result<DefId, String> {
    if entry.in_set.is_some() || !entry.orderings.is_empty() || entry.condition.is_some() {
        tracing::warn!(
            system = %path_tail(&entry.system),
            "in_set/before/after/run_if not yet applied"
        );
    }
    let name = path_tail(&entry.system);
    let Some(PathResolution::Resolved(id)) = def_map.resolve_path(Namespace::Value, &entry.system)
    else {
        return Err(format!("unresolved system `{name}`"));
    };
    if !artifacts.iter().any(|a| a.name == name) {
        return Err(format!(
            "scheduled system `{name}` has no compiled artifact"
        ));
    }
    Ok(id)
}

/// The final segment of a path (its display name).
fn path_tail(path: &Path) -> String {
    path.segments
        .last()
        .map(|s| s.name.clone())
        .unwrap_or_default()
}
