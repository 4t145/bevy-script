//! Script message buffers — the runtime backing for `writer` / `reader` system
//! params (Bevy's `MessageWriter` / `MessageReader`).
//!
//! Bevy's `Messages<M>` is generic over a concrete `M: Message`, which
//! script-defined message types don't have (same situation as dynamic
//! components). So messages live in one shared World resource, [`ScriptMessages`],
//! keyed by the message's script type id (`DefId` bits). Each buffer is a list
//! of reflect values (`Box<dyn PartialReflect>`), the same representation
//! dynamic components use — so a message can be any reflect shape (named struct,
//! tuple struct, or enum), not only a named struct.
//!
//! Lifecycle mirrors Bevy: a monotonic sequence tags each message, readers hold
//! a cursor (`last_seen`) and only see messages written since, and a per-frame
//! `update` swaps a double buffer so messages are retained about two frames.

use bevy_reflect::PartialReflect;

/// One buffered message value — any reflect shape (struct / tuple struct / enum).
type MessageValue = Box<dyn PartialReflect>;

/// All script message buffers, keyed by message script-type id (`DefId` bits).
///
/// A `writer` appends reflect values; a `reader` reads new ones since its
/// cursor. Mirrors Bevy's `Messages<M>`: a monotonic count tags each message,
/// readers track `last_seen` (a cursor) and only see messages with a higher
/// sequence, and double-buffering bounds retention to ~2 frames.
#[derive(Default, bevy_ecs::resource::Resource)]
pub struct ScriptMessages {
    buffers: std::collections::HashMap<u32, MessageBuffer>,
}

/// One message type's double buffer: `back` holds last frame's messages (still
/// readable), `front` holds this frame's. `count` is the monotonic sequence
/// assigned to the next message.
#[derive(Default)]
struct MessageBuffer {
    /// `(sequence, value)`, oldest-first, spanning both frames.
    back: Vec<(usize, MessageValue)>,
    front: Vec<(usize, MessageValue)>,
    count: usize,
}

impl ScriptMessages {
    /// Append a message to `key`'s current-frame buffer, tagging it with the
    /// next sequence number.
    pub fn write(&mut self, key: u32, value: MessageValue) {
        let buf = self.buffers.entry(key).or_default();
        let seq = buf.count;
        buf.front.push((seq, value));
        buf.count += 1;
    }

    /// The current monotonic message count for `key` — a fresh cursor value that
    /// skips all existing messages (what a reader adopts after reading).
    pub fn count(&self, key: u32) -> usize {
        self.buffers.get(&key).map(|b| b.count).unwrap_or(0)
    }

    /// Read messages for `key` with sequence `>= cursor` (both buffered frames),
    /// oldest-first.
    pub fn read_since(&self, key: u32, cursor: usize) -> Vec<&dyn PartialReflect> {
        let Some(buf) = self.buffers.get(&key) else {
            return Vec::new();
        };
        buf.back
            .iter()
            .chain(buf.front.iter())
            .filter(|(seq, _)| *seq >= cursor)
            .map(|(_, v)| v.as_ref())
            .collect()
    }

    /// Advance all buffers by one frame: last frame's messages are dropped,
    /// this frame's become last frame's. Retains ~2 frames, like Bevy's
    /// `Messages::update`.
    pub fn update(&mut self) {
        for buf in self.buffers.values_mut() {
            buf.back = std::mem::take(&mut buf.front);
        }
    }
}

/// A native system that advances all message buffers by one frame (dropping
/// messages older than two frames). `ScriptPlugin` schedules this once per
/// frame in `First`, mirroring Bevy's per-message-type `update` system.
pub fn script_messages_update(mut messages: bevy_ecs::system::ResMut<ScriptMessages>) {
    messages.update();
}

/// Insert each field of a message value into the arena as its own reflect value,
/// returning the arena slots in declaration order. This mirrors a query row (one
/// slot per field), so `for m in reader { m.field }` reuses the query-row-field
/// machinery. Works for named structs, tuple structs, and enum variant payloads
/// (all expose positional fields via reflect).
pub fn message_field_slots(
    msg: &dyn PartialReflect,
    host: &mut crate::host::HostArena,
) -> Vec<u32> {
    use bevy_reflect::ReflectRef;

    let fields: Vec<&dyn PartialReflect> = match msg.reflect_ref() {
        ReflectRef::Struct(s) => (0..s.field_len()).filter_map(|i| s.field_at(i)).collect(),
        ReflectRef::TupleStruct(ts) => (0..ts.field_len()).filter_map(|i| ts.field(i)).collect(),
        ReflectRef::Enum(e) => (0..e.field_len()).filter_map(|i| e.field_at(i)).collect(),
        _ => Vec::new(),
    };
    let mut slots = Vec::with_capacity(fields.len());
    for field in fields {
        slots.push(host.insert_reflect(field.to_dynamic()));
    }
    slots
}
