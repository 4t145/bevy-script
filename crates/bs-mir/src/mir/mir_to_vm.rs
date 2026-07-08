//! MIR → VM bytecode backend (WASM-style typed opcodes).
//!
//! Compiles a MIR [`Body`] into a VM [`Chunk`]. Two passes:
//! 1. Emit ops for all basic blocks, recording block offsets.
//! 2. Patch jump targets.

use bs_ast::expr::{BinaryOp, UnaryOp};
use bs_ast::literal::Literal;
use bs_resolve::DefId;
use bs_types::ty::Ty;
use bs_vm::op::{LeafType, ValType};
use bs_vm::{Chunk, ConstValue, Op};

use crate::mir::body::Body;
use crate::mir::index_vec::Idx;
use crate::mir::place::{Place, ProjectionElem};
use crate::mir::rvalue::{AggregateKind, Operand, Rvalue};
use crate::mir::statement::StatementKind;
use crate::mir::terminator::{BasicBlock, TerminatorKind};

pub fn compile_body(
    body: &Body,
    fn_table: &std::collections::HashMap<DefId, u32>,
    def_map: Option<&bs_resolve::DefMap>,
    type_map: Option<&bs_types::TypeMap>,
    vtable_map: &std::collections::HashMap<(DefId, DefId), u16>,
    import_table: &std::collections::HashMap<(DefId, String), u16>,
) -> Chunk {
    let mut compiler = MirToVm {
        chunk: Chunk::new(),
        body,
        fn_table,
        def_map,
        type_map,
        vtable_map,
        import_table,
        block_offsets: Vec::new(),
        pending_jumps: Vec::new(),
    };

    // Reserve one extra local slot past the declared locals: store-through-
    // projection (`emit_store_place` / `emit_host_store_place`) stashes the
    // value being assigned into a scratch slot at index `local_decls.len()`.
    compiler.chunk.local_count = body.local_decls.len() as u16 + 1;

    for (_bb_id, bb_data) in body.blocks.iter_enumerated() {
        let offset = compiler.chunk.ops.len();
        compiler.block_offsets.push(offset);

        for stmt in &bb_data.statements {
            compiler.emit_statement(&stmt.kind);
        }
        compiler.emit_terminator(&bb_data.terminator.kind);
    }

    compiler.patch_jumps();
    compiler.chunk
}

struct MirToVm<'a> {
    chunk: Chunk,
    body: &'a Body,
    fn_table: &'a std::collections::HashMap<DefId, u32>,
    def_map: Option<&'a bs_resolve::DefMap>,
    type_map: Option<&'a bs_types::TypeMap>,
    vtable_map: &'a std::collections::HashMap<(DefId, DefId), u16>,
    import_table: &'a std::collections::HashMap<(DefId, String), u16>,
    block_offsets: Vec<usize>,
    pending_jumps: Vec<(usize, BasicBlock)>,
}

impl<'a> MirToVm<'a> {
    fn emit_statement(&mut self, kind: &StatementKind) {
        match kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = assign.as_ref();
                // Host enum unit-variant rewrite: `c.faction = Faction::X`.
                // Instead of building a VM enum and storing it, project the
                // HostRef to the field and overwrite the variant via reflect.
                if let Rvalue::Aggregate(AggregateKind::Enum { variant_idx }, payload) = rvalue
                    && self.place_is_host_enum(place)
                {
                    // The builtin `Option` orders variants `Some`(0)/`None`(1),
                    // but reflect's `Option` is `None`(0)/`Some`(1). When the
                    // target is a host `Option`, remap to reflect's index so the
                    // right real variant is selected.
                    let variant_idx = if matches!(self.place_final_ty(place), Some(Ty::Option(_))) {
                        1 - *variant_idx
                    } else {
                        *variant_idx
                    };
                    if payload.is_empty() {
                        self.emit_host_set_variant(place, variant_idx);
                    } else {
                        self.emit_host_set_variant_payload(place, variant_idx, payload);
                    }
                    return;
                }
                // Storing a script enum value (in linear memory) into a
                // host-backed enum place (`p.u.state = next`): project the
                // HostRef, read the source's runtime variant, and rewrite via
                // `HostSetVariantDyn`. The constant-variant peephole above only
                // covers a bare variant literal; this handles the value case.
                if let Rvalue::Use(operand) = rvalue
                    && self.place_is_host_enum(place)
                    && self.operand_is_enum(operand)
                    && !self.operand_is_host_enum(operand)
                {
                    self.emit_host_ref(place);
                    self.emit_operand(operand);
                    self.chunk.push_op(Op::EnumGetVariant);
                    self.chunk.push_op(Op::HostSetVariantDyn);
                    return;
                }
                // Assigning a whole struct value into a host-backed binding with
                // no projection (`e.t = Transform { .. }` on a `&mut Transform`
                // query row): the binding local *is* the component's `HostRef`, so
                // a plain `LocalSet` would only rebind the local and never touch
                // the World. Apply the built struct onto the ref via reflect.
                if let Rvalue::Use(operand) = rvalue
                    && place.projection.is_empty()
                    && self.body.local_decls[place.local].host_backed
                    && !self.operand_is_enum(operand)
                    && let Some(layout) = self.mem_layout_of(self.place_struct_def_id(place))
                {
                    self.emit_host_ref(place);
                    self.emit_operand(operand);
                    self.chunk.push_op(Op::HostWriteStruct { layout });
                    return;
                }
                self.emit_rvalue(rvalue);
                self.emit_store_place(place);
            }
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) | StatementKind::Nop => {}
        }
    }

    /// Whether a place's final type is an enum reached through host access —
    /// either a `#[host]` enum, or a script enum sitting inside a host-backed
    /// value (e.g. an enum field of a queried component). In both cases the
    /// variant lives behind a `HostRef` and must be rewritten via reflect.
    fn place_is_host_enum(&self, place: &Place) -> bool {
        let base_def_id = self.place_struct_def_id(place);
        if !self.place_uses_host_access(place, base_def_id) {
            return false;
        }
        // `Option<T>` is an enum too (`None`/`Some(T)` in reflect) — a host-backed
        // `Option` field is set the same way as any host enum.
        if matches!(self.place_final_ty(place), Some(Ty::Option(_))) {
            return true;
        }
        matches!(
            (self.place_final_def_id(place), self.type_map),
            (Some(id), Some(tm)) if tm.enum_variants.contains_key(&id)
        )
    }

    /// The `Ty` of a place's final field (following field/tuple projections),
    /// or the base local's type if unprojected.
    fn place_final_ty(&self, place: &Place) -> Option<Ty> {
        let mut current = self.body.local_decls[place.local].ty.clone();
        for elem in &place.projection {
            let base = match &current {
                Ty::Named { def_id, .. } => *def_id,
                Ty::Ref { inner, .. } => match inner.as_ref() {
                    Ty::Named { def_id, .. } => *def_id,
                    _ => return None,
                },
                _ => return None,
            };
            let fields = self.type_map?.struct_fields.get(&base)?;
            current = match elem {
                ProjectionElem::Field(name) => {
                    fields.iter().find(|(n, _)| n == &name.name)?.1.clone()
                }
                ProjectionElem::TupleIndex(i) => {
                    fields.iter().find(|(n, _)| n == &i.to_string())?.1.clone()
                }
                _ => return None,
            };
        }
        Some(current)
    }

    /// The `DefId` of a place's final type — the base local's type if there's
    /// no projection, otherwise the type of the last projected field.
    fn place_final_def_id(&self, place: &Place) -> Option<DefId> {
        let mut current = self.place_struct_def_id(place);
        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    let base = current?;
                    current = self.field_struct_def_id(Some(base), &name.name);
                }
                ProjectionElem::TupleIndex(i) => {
                    let base = current?;
                    current = self.tuple_field_def_id(Some(base), *i as usize);
                }
                _ => return None,
            }
        }
        current
    }

    /// Emit the `HostRef` to `place`: the base local's ref handle followed by a
    /// `HostFieldIdx` per projected field. Leaves the ref handle on the stack.
    fn emit_host_ref(&mut self, place: &Place) {
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));
        let mut current_def_id = self.place_struct_def_id(place);
        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    let (index, _) = self.lookup_host_field(current_def_id, &name.name);
                    self.chunk.push_op(Op::HostFieldIdx {
                        field: index.unwrap_or(0),
                    });
                    current_def_id = self.field_struct_def_id(current_def_id, &name.name);
                }
                // Tuple-struct index (`clear.0`): the host walk projects by index
                // on a `TupleStruct` the same way. The nested type is the field's
                // type at that position.
                ProjectionElem::TupleIndex(i) => {
                    self.chunk.push_op(Op::HostFieldIdx { field: *i as u16 });
                    current_def_id = self.tuple_field_def_id(current_def_id, *i as usize);
                }
                _ => {}
            }
        }
    }

    /// Emit a host enum unit-variant rewrite: build the `HostRef` to `place`,
    /// then `HostSetVariant` with the compile-time variant index.
    fn emit_host_set_variant(&mut self, place: &Place, variant: u32) {
        self.emit_host_ref(place);
        self.chunk.push_op(Op::HostSetVariant { variant });
    }

    /// Emit a host enum payload-variant rewrite: build the `HostRef` to `place`,
    /// push each payload operand (in field order), then `HostSetVariantPayload`.
    /// Each payload slot is a leaf (its stack word is the value) or a nested
    /// struct (the word is its linear-memory address, read per layout).
    fn emit_host_set_variant_payload(&mut self, place: &Place, variant: u32, payload: &[Operand]) {
        self.emit_host_ref(place);
        let mut slots = Vec::with_capacity(payload.len());
        for operand in payload {
            self.emit_operand(operand);
            slots.push(self.operand_payload_slot(operand));
        }
        self.chunk.push_op(Op::HostSetVariantPayload {
            variant,
            payload: slots,
        });
    }

    /// Classify a payload operand as a leaf or nested-struct [`PayloadSlot`].
    /// Falls back to a leaf of the operand's `ValType` when it isn't a struct.
    fn operand_payload_slot(&self, operand: &Operand) -> bs_vm::PayloadSlot {
        if let Some(def_id) = self.operand_def_id(operand) {
            if let Some(layout) = self.enum_field_layout(def_id) {
                return bs_vm::PayloadSlot::Enum(layout);
            }
            if let Some(layout) = self.mem_layout_of(Some(def_id)) {
                return bs_vm::PayloadSlot::Struct(layout);
            }
        }
        bs_vm::PayloadSlot::Leaf(LeafType::from(self.operand_val_type(operand)))
    }

    fn emit_terminator(&mut self, kind: &TerminatorKind) {
        match kind {
            TerminatorKind::Goto { target } => {
                let op_idx = self.chunk.push_op(Op::Jump(0));
                self.pending_jumps.push((op_idx, *target));
            }
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                self.emit_operand(discr);
                // Read the discriminant before switching. A script enum's stack
                // word is a linear-memory address (read the tag with
                // EnumGetVariant); a host enum's is a HostRef handle (read the
                // reflect variant index with HostVariant).
                if self.operand_is_enum(discr) {
                    if self.operand_is_host_enum(discr) {
                        self.chunk.push_op(Op::HostVariant);
                    } else {
                        self.chunk.push_op(Op::EnumGetVariant);
                    }
                }
                if targets.len() == 1 && targets[0].0 == 1 {
                    let op_idx = self.chunk.push_op(Op::JumpIf(0));
                    self.pending_jumps.push((op_idx, targets[0].1));
                    let op_idx2 = self.chunk.push_op(Op::Jump(0));
                    self.pending_jumps.push((op_idx2, *otherwise));
                } else if targets.is_empty() {
                    self.chunk.push_op(Op::Drop);
                    let op_idx = self.chunk.push_op(Op::Jump(0));
                    self.pending_jumps.push((op_idx, *otherwise));
                } else {
                    for (val, block) in targets {
                        self.chunk.push_op(Op::Dup);
                        let c = self.chunk.add_const(ConstValue::I32(*val as i32));
                        self.chunk.push_op(Op::Const(c));
                        self.chunk.push_op(Op::I32Eq);
                        let op_idx = self.chunk.push_op(Op::JumpIf(0));
                        self.pending_jumps.push((op_idx, *block));
                    }
                    self.chunk.push_op(Op::Drop);
                    let op_idx = self.chunk.push_op(Op::Jump(0));
                    self.pending_jumps.push((op_idx, *otherwise));
                }
            }
            TerminatorKind::Return => {
                self.chunk.push_op(Op::LocalGet(0));
                self.chunk.push_op(Op::Return);
            }
            TerminatorKind::Break { target } | TerminatorKind::Continue { target } => {
                let op_idx = self.chunk.push_op(Op::Jump(0));
                self.pending_jumps.push((op_idx, *target));
            }
            TerminatorKind::Call {
                func,
                args,
                destination,
                target,
            } => {
                // `AssetServer::load(path)` → `HostMethod { AssetLoad, key }`,
                // where `key` is the asset type (`A` in the destination's
                // `Handle[A]`). Push the path arg, invoke the host method (it
                // returns an arena slot holding the produced `Handle`), store it.
                if self.is_asset_load(func)
                    && let Some(asset_key) = self.asset_key_of(destination)
                {
                    // args[0] is the receiver (the `AssetServer`); the path is
                    // args[1]. It must live in linear memory as a VM string, so
                    // materialize a bare string constant via `StringNew`.
                    if let Some(arg) = args.get(1) {
                        self.emit_string_operand(arg);
                    }
                    self.chunk.push_op(Op::HostMethod {
                        method: crate::host_method::ASSET_LOAD,
                        key: asset_key,
                        args: vec![bs_vm::MemFieldKind::Str],
                    });
                    self.emit_store_place(destination);
                    if let Some(target_bb) = target {
                        let op_idx = self.chunk.push_op(Op::Jump(0));
                        self.pending_jumps.push((op_idx, *target_bb));
                    }
                    return;
                }
                // `Assets::add(value)` → `HostMethod { AssetAdd, key, layout }`.
                // `key` is the *source* type's def id (the struct the script
                // built, e.g. `Cuboid`); the host maps it to the asset it becomes.
                // `args[1]` is the built value (an address in linear memory); its
                // layout lets the host read the struct back for `from_reflect`.
                if self.is_asset_add(func)
                    && let Some(src_arg) = args.get(1)
                    && let Some(src_def) = self.operand_type_def_id(src_arg)
                {
                    self.emit_operand(src_arg);
                    let layout = self
                        .mem_layout_of(Some(src_def))
                        .unwrap_or_else(bs_vm::MemLayout::empty);
                    self.chunk.push_op(Op::HostMethod {
                        method: crate::host_method::ASSET_ADD,
                        key: src_def.0,
                        args: vec![bs_vm::MemFieldKind::Struct(layout)],
                    });
                    self.emit_store_place(destination);
                    if let Some(target_bb) = target {
                        let op_idx = self.chunk.push_op(Op::Jump(0));
                        self.pending_jumps.push((op_idx, *target_bb));
                    }
                    return;
                }
                // `ButtonInput[T]::pressed/just_pressed/just_released(t)` →
                // `HostMethod { ButtonInput(query), key = T's def_id, args = [t] }`.
                // `key` is the button type (e.g. `KeyCode`) so the host reads the
                // right `ButtonInput<T>` resource; `args[1]` (`t`) is decoded per
                // its `MemFieldKind` (an enum value for KeyCode/MouseButton).
                if let Some(method) = self.button_input_method(func)
                    && let Some(arg) = args.get(1)
                    && let Some(arg_def) = self.operand_type_def_id(arg)
                    && let Some(kind) = self.ty_mem_field_kind(&Ty::named(arg_def))
                {
                    self.emit_operand(arg);
                    self.chunk.push_op(Op::HostMethod {
                        method,
                        key: arg_def.0,
                        args: vec![kind],
                    });
                    self.emit_store_place(destination);
                    if let Some(target_bb) = target {
                        let op_idx = self.chunk.push_op(Op::Jump(0));
                        self.pending_jumps.push((op_idx, *target_bb));
                    }
                    return;
                }
                // FnPtr calls always use Call (need Unit placeholder).
                // Concrete-method calls: if the method has a body (in fn_table),
                //   use Call (needs placeholder). If intrinsic (not in fn_table),
                //   use HostCallMethod (no placeholder).
                // Interface-method calls use CallIndirect (no placeholder).
                let is_interface_method = match func {
                    Operand::Method { type_def_id, .. } => self
                        .def_map
                        .and_then(|dm| dm.get(*type_def_id))
                        .map(|def| matches!(def.kind, bs_resolve::DefKind::Interface))
                        .unwrap_or(false),
                    _ => false,
                };
                let method_fn_idx = match func {
                    Operand::Method { method_name, .. } => self.def_map.and_then(|dm| {
                        let path = bs_ast::ident::Path::single(&method_name.name, method_name.span);
                        dm.resolve_path(bs_resolve::Namespace::Value, &path)
                            .and_then(|r| match r {
                                bs_resolve::PathResolution::Resolved(id) => {
                                    self.fn_table.get(&id).copied()
                                }
                            })
                    }),
                    _ => None,
                };
                let needs_placeholder = matches!(func, Operand::FnPtr(_))
                    || (matches!(func, Operand::Method { .. })
                        && !is_interface_method
                        && method_fn_idx.is_some());
                if needs_placeholder {
                    self.chunk.push_op(Op::Unit);
                }

                // For FnPtr calls, check if any parameter expects an interface type.
                // If so, and the arg is a concrete type, construct a fat pointer.
                let param_types = if let Operand::FnPtr(def_id) = func {
                    self.type_map
                        .and_then(|tm| tm.fn_sigs.get(def_id))
                        .map(|s| &s.params)
                } else {
                    None
                };

                for (i, arg) in args.iter().enumerate() {
                    // Check if this parameter expects an interface type.
                    let iface_def_id =
                        param_types
                            .as_ref()
                            .and_then(|pts| pts.get(i))
                            .and_then(|ty| match ty {
                                Ty::Interface { def_id, .. } => Some(*def_id),
                                _ => None,
                            });

                    if let Some(iface_id) = iface_def_id {
                        self.emit_fat_ptr_operand(arg, iface_id);
                    } else {
                        self.emit_operand(arg);
                    }
                }
                let call_argc = if needs_placeholder {
                    args.len() + 1
                } else {
                    args.len()
                };

                match func {
                    Operand::FnPtr(def_id) => {
                        let fn_idx = self.fn_table.get(def_id).copied().unwrap_or(0);
                        self.chunk.push_op(Op::Call {
                            fn_idx,
                            argc: call_argc as u8,
                        });
                    }
                    Operand::Method {
                        type_def_id,
                        method_name,
                    } => {
                        // Check if type_def_id is an interface.
                        let is_interface = self
                            .def_map
                            .and_then(|dm| dm.get(*type_def_id))
                            .map(|def| matches!(def.kind, bs_resolve::DefKind::Interface))
                            .unwrap_or(false);

                        if is_interface {
                            // Interface dispatch: CallIndirect via vtable.
                            let method_idx = self
                                .type_map
                                .and_then(|tm| {
                                    tm.interface_method_sigs
                                        .keys()
                                        .filter(|(id, _)| id == type_def_id)
                                        .position(|(_, name)| name == &method_name.name)
                                })
                                .unwrap_or(0) as u8;
                            let indirect_argc = args.len().saturating_sub(1) as u8;
                            self.chunk.push_op(Op::CallIndirect {
                                method_idx,
                                argc: indirect_argc,
                            });
                        } else {
                            // Concrete type method.
                            if let Some(idx) = method_fn_idx {
                                // Method has a compiled body — direct call.
                                self.chunk.push_op(Op::Call {
                                    fn_idx: idx,
                                    argc: call_argc as u8,
                                });
                            } else {
                                // Intrinsic method — CallImport.
                                let import_idx = self
                                    .import_table
                                    .get(&(*type_def_id, method_name.name.clone()))
                                    .copied()
                                    .unwrap_or(0);
                                self.chunk.push_op(Op::CallImport {
                                    import_idx,
                                    argc: call_argc as u8,
                                });
                            }
                        }
                    }
                    _ => {
                        // Unknown func type — emit a no-op CallImport.
                        self.chunk.push_op(Op::CallImport {
                            import_idx: 0,
                            argc: call_argc as u8,
                        });
                    }
                }
                self.emit_store_place(destination);
                if let Some(target_bb) = target {
                    let op_idx = self.chunk.push_op(Op::Jump(0));
                    self.pending_jumps.push((op_idx, *target_bb));
                }
            }
            TerminatorKind::Abort | TerminatorKind::Unreachable => {
                self.chunk.push_op(Op::Unit);
                self.chunk.push_op(Op::Return);
            }
        }
    }

    fn emit_rvalue(&mut self, rv: &Rvalue) {
        match rv {
            Rvalue::Use(operand) => self.emit_operand(operand),
            Rvalue::Ref(_, place) => self.emit_ref_place(place),
            Rvalue::BinaryOp(op, operands) => {
                let (a, b) = operands.as_ref();
                self.emit_operand(a);
                self.emit_operand(b);
                self.emit_binary_op(op, a);
            }
            Rvalue::UnaryOp(op, operand) => {
                self.emit_operand(operand);
                self.emit_unary_op(op, operand);
            }
            Rvalue::Cast(operand, _ty) => self.emit_operand(operand),
            Rvalue::Aggregate(AggregateKind::Enum { variant_idx }, operands) => {
                // Layout: [u32 variant][payload slots, 8 bytes each at offset 4 + i*8].
                const ENUM_PAYLOAD_BASE: u16 = 4;
                const ENUM_SLOT_SIZE: u16 = 8;
                self.chunk.push_op(Op::EnumNew {
                    variant: *variant_idx,
                    payload_size: operands.len() as u16 * ENUM_SLOT_SIZE,
                });
                // Each store consumes a Dup'd copy of the base + the value,
                // leaving the base address on the stack as the rvalue result.
                for (i, op) in operands.iter().enumerate() {
                    self.chunk.push_op(Op::Dup);
                    self.emit_operand(op);
                    self.chunk.push_op(Op::MemStoreU64Off(
                        ENUM_PAYLOAD_BASE + i as u16 * ENUM_SLOT_SIZE,
                    ));
                }
            }
            Rvalue::Aggregate(kind, operands) => {
                for op in operands {
                    self.emit_operand(op);
                }
                match kind {
                    AggregateKind::Tuple => {
                        self.chunk.push_op(Op::TupleNew {
                            size: operands.len() as u16 * 8,
                        });
                    }
                    AggregateKind::Vec => {
                        self.chunk.push_op(Op::ArrayNew {
                            elem_size: 8,
                            len: operands.len() as u16,
                        });
                    }
                    AggregateKind::Map => {
                        self.chunk.push_op(Op::TupleNew {
                            size: operands.len() as u16 * 8,
                        });
                    }
                    AggregateKind::Enum { .. } => unreachable!("handled above"),
                }
            }
            Rvalue::StructLit(def_id, fields) => {
                // Compute TypeLayout from TypeMap's struct_fields.
                let layout = self.compute_struct_layout(def_id);
                let layout_idx = self.chunk.add_const(ConstValue::StructLayout {
                    field_types: layout.fields.iter().map(|(_, vt, _)| *vt).collect(),
                    field_offsets: layout.fields.iter().map(|(_, _, off)| *off).collect(),
                    total_size: layout.total_size,
                });
                self.chunk.push_op(Op::StructNew { layout_idx });
                // Store each field at its computed offset. `Dup` feeds the base
                // address to the store (which pops addr + value), leaving the
                // base on the stack as the rvalue result.
                for (name, op) in fields {
                    let offset = layout.field_offset(&name.name).unwrap_or(0);
                    let vt = layout.field_type(&name.name).unwrap_or(ValType::U32);
                    self.chunk.push_op(Op::Dup);
                    self.emit_operand(op);
                    self.chunk.push_op(self.mem_store_op(vt, offset));
                }
            }
            Rvalue::StringConcat(operands) => {
                for op in operands {
                    self.emit_operand(op);
                }
                self.chunk.push_op(Op::StringConcat {
                    count: operands.len() as u8,
                });
            }
            Rvalue::QueryIter { query_idx } => {
                self.chunk.push_op(Op::QueryIter {
                    query_idx: *query_idx,
                });
            }
            Rvalue::QueryNext(cursor) => {
                self.emit_operand(cursor);
                self.chunk.push_op(Op::QueryNext);
            }
            Rvalue::QueryRowField { cursor, field } => {
                self.emit_operand(cursor);
                self.chunk.push_op(Op::QueryRowField { field: *field });
            }
            Rvalue::QueryGet { query_idx, entity } => {
                self.emit_operand(entity);
                self.chunk.push_op(Op::QueryGet {
                    query_idx: *query_idx,
                });
            }
            // All deferred structured effects lower to one `HostEffect` opcode
            // (differing only by `EffectKind`). Operands are pushed in order;
            // the op pops `arity` of them and pushes its result (handle/unit).
            Rvalue::CmdSpawn {
                component_def,
                component,
                set_fields,
            } => {
                self.emit_operand(component);
                self.emit_host_effect_fields(
                    bs_vm::EffectKind::Spawn,
                    component_def.0,
                    Some(*component_def),
                    set_fields.as_deref(),
                );
            }
            Rvalue::CmdEntity { entity } => {
                self.emit_operand(entity);
                self.emit_host_effect(bs_vm::EffectKind::EntityRef, 0, None);
            }
            Rvalue::CmdInsert {
                handle,
                component_def,
                component,
                set_fields,
            } => {
                self.emit_operand(handle);
                self.emit_operand(component);
                self.emit_host_effect_fields(
                    bs_vm::EffectKind::Insert,
                    component_def.0,
                    Some(*component_def),
                    set_fields.as_deref(),
                );
            }
            Rvalue::CmdDespawn { handle } => {
                self.emit_operand(handle);
                self.emit_host_effect(bs_vm::EffectKind::Despawn, 0, None);
            }
            Rvalue::MsgWrite { message_def, value } => {
                self.emit_operand(value);
                self.emit_host_effect(
                    bs_vm::EffectKind::MsgWrite,
                    message_def.0,
                    Some(*message_def),
                );
            }
        }
    }

    /// Emit a `HostEffect` op: resolve `def`'s memory layout (empty if `None`)
    /// and push the op with `kind` + `key`. Operands must already be on the
    /// stack; the op pushes its `u64` result (handle or unit).
    fn emit_host_effect(&mut self, kind: bs_vm::EffectKind, key: u32, def: Option<DefId>) {
        self.emit_host_effect_fields(kind, key, def, None);
    }

    /// Like [`emit_host_effect`], but when `set_fields` is `Some`, restricts the
    /// component's memory layout to just those fields (a `..default()` literal
    /// only set some) — so the host reads and applies only what the script set,
    /// leaving the rest at the type's default.
    fn emit_host_effect_fields(
        &mut self,
        kind: bs_vm::EffectKind,
        key: u32,
        def: Option<DefId>,
        set_fields: Option<&[String]>,
    ) {
        let mut layout = def
            .and_then(|d| self.mem_layout_of(Some(d)))
            .unwrap_or_else(bs_vm::MemLayout::empty);
        if let Some(set) = set_fields {
            // Keep only the fields the literal set (offsets stay valid — the
            // memory struct is still full-size, we just don't read the rest).
            layout.fields.retain(|f| set.iter().any(|n| n == &f.name));
        }
        self.chunk.push_op(Op::HostEffect { kind, key, layout });
    }

    /// Emit an operand as a fat pointer for interface dispatch.
    ///
    /// 1. Push the operand's value (the concrete type's data address).
    /// 2. Look up `(interface_def_id, concrete_def_id)` in `vtable_map`.
    /// 3. Emit `Op::MakeFatPtr { vtable_idx }`.
    fn emit_fat_ptr_operand(&mut self, operand: &Operand, interface_def_id: DefId) {
        // Push the concrete value (its address in linear memory).
        self.emit_operand(operand);

        // Find the concrete type's DefId from the operand's place.
        let concrete_def_id = match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                let local_decl = &self.body.local_decls[place.local];
                match &local_decl.ty {
                    Ty::Named { def_id, .. } => Some(*def_id),
                    Ty::Ref { inner, .. } => match inner.as_ref() {
                        Ty::Named { def_id, .. } => Some(*def_id),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        };

        // Look up vtable_idx from vtable_map.
        let vtable_idx = concrete_def_id
            .and_then(|cid| self.vtable_map.get(&(interface_def_id, cid)).copied())
            .unwrap_or(0);

        self.chunk.push_op(Op::MakeFatPtr { vtable_idx });
    }

    /// Convert a literal to a constant, resolving unsuffixed float/int literals
    /// to the type the checker inferred for them (looked up by span).
    fn literal_to_const(&self, lit: &Literal) -> ConstValue {
        // Unsuffixed float: honor the checker's context-inferred type.
        if let Literal::Float(f) = lit
            && f.suffix.is_none()
            && let Some(tm) = self.type_map
            && let Some(Ty::Named { def_id, .. }) = tm.get(f.span)
            && let Some(def) = self.def_map.and_then(|dm| dm.get(*def_id))
            && def.name == "f32"
        {
            return ConstValue::F32(f.value as f32);
        }
        literal_to_const(lit)
    }

    fn emit_operand(&mut self, operand: &Operand) {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.emit_load_place(place),
            Operand::Constant(lit) => {
                let const_val = self.literal_to_const(lit);
                let idx = self.chunk.add_const(const_val);
                self.chunk.push_op(Op::Const(idx));
            }
            Operand::FnPtr(_) | Operand::Method { .. } => {
                self.chunk.push_op(Op::Unit);
            }
        }
    }

    /// Emit an operand as a VM string address in linear memory. A bare string
    /// constant is materialized via `StringNew`; anything else (a local already
    /// holding a string address) is loaded normally.
    fn emit_string_operand(&mut self, operand: &Operand) {
        if let Operand::Constant(lit) = operand
            && let ConstValue::String(s) = self.literal_to_const(lit)
        {
            let idx = self.chunk.add_const(ConstValue::String(s));
            self.chunk.push_op(Op::StringNew { const_idx: idx });
            return;
        }
        self.emit_operand(operand);
    }

    /// Emit ops to compute the address of a place (for `&expr`).
    ///
    /// For `Local(n)` → push `&locals[n]` (but locals are on the stack,
    /// not in linear memory, so we push the local's value as an address).
    ///
    /// For `Local(n).field(x)` → push `local_value + field_offset`.
    /// For `Local(n).field(a).field(b)` → push `local_value + offset_a + offset_b`.
    fn emit_ref_place(&mut self, place: &Place) {
        // Push the base local's value (which is an address for struct types).
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));

        // For each projection, add the offset (don't load the value).
        let mut current_def_id = self.place_struct_def_id(place);
        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    let (offset, _vt) = self.lookup_field_layout(current_def_id, &name.name);
                    // Add offset to the address.
                    let c = self.chunk.add_const(ConstValue::U32(offset as u32));
                    self.chunk.push_op(Op::Const(c));
                    self.chunk.push_op(Op::U32Add);
                    // Navigate to the next struct for nested fields.
                    current_def_id = self.field_struct_def_id(current_def_id, &name.name);
                }
                ProjectionElem::TupleIndex(i) => {
                    let offset = *i * 8;
                    let c = self.chunk.add_const(ConstValue::U32(offset));
                    self.chunk.push_op(Op::Const(c));
                    self.chunk.push_op(Op::U32Add);
                }
                ProjectionElem::Deref
                | ProjectionElem::Downcast { .. }
                | ProjectionElem::Index(_) => {}
            }
        }

        // The result is the address as a u64. For `&T` of a concrete type,
        // this is just the address (no vtable). For `&impl Interface`,
        // the caller would need to construct a fat pointer — but that's
        // handled at the call site, not here.
    }

    fn emit_load_place(&mut self, place: &Place) {
        let base_def_id = self.place_struct_def_id(place);
        if self.place_uses_host_access(place, base_def_id) {
            self.emit_host_load_place(place, base_def_id);
            return;
        }
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));
        let mut current_def_id = base_def_id;
        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    let (offset, vt) = self.lookup_field_layout(current_def_id, &name.name);
                    self.chunk.push_op(self.mem_load_op(vt, offset));
                    current_def_id = self.field_struct_def_id(current_def_id, &name.name);
                }
                ProjectionElem::TupleIndex(i) => {
                    self.chunk.push_op(Op::MemLoadU64Off((*i * 8) as u16));
                }
                ProjectionElem::Downcast { .. } => {
                    // Skip the enum tag: advance the address to the payload base.
                    self.emit_enum_payload_offset();
                }
                ProjectionElem::Deref => {}
                ProjectionElem::Index(_) => {}
            }
        }
    }

    /// Advance the address on the stack past an enum's `u32` tag to its payload
    /// base (offset 4).
    fn emit_enum_payload_offset(&mut self) {
        const ENUM_TAG_SIZE: u32 = 4;
        let c = self.chunk.add_const(ConstValue::U32(ENUM_TAG_SIZE));
        self.chunk.push_op(Op::Const(c));
        self.chunk.push_op(Op::U32Add);
    }

    /// Emit a host (reflect) field load: the base local holds a `HostRef`
    /// handle, each field projects via `HostFieldIdx`, and the final leaf is
    /// read via `HostReadLeaf`.
    fn emit_host_load_place(&mut self, place: &Place, base_def_id: Option<DefId>) {
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));
        // A host-backed local that is itself a leaf (no projection) — e.g. a
        // query row's `entity: Entity` binding — holds a `HostRef`; read it as
        // the leaf value.
        if place.projection.is_empty() {
            if let Some(ty) = self.local_leaf_type(place.local) {
                self.chunk.push_op(Op::HostReadLeaf { ty });
            }
            return;
        }
        let mut current_def_id = base_def_id;
        let last_idx = place.projection.len().saturating_sub(1);
        for (i, elem) in place.projection.iter().enumerate() {
            let ProjectionElem::Field(name) = elem else {
                // Non-field projections on host refs aren't supported yet
                // (tuple index / index / deref land in later rounds).
                continue;
            };
            let (index, leaf) = self.lookup_host_field(current_def_id, &name.name);
            let field = index.unwrap_or(0);
            let is_opaque = i == last_idx && self.field_is_opaque(current_def_id, &name.name);
            self.chunk.push_op(Op::HostFieldIdx { field });
            let field_def_id = self.field_struct_def_id(current_def_id, &name.name);
            if is_opaque {
                // An opaque field (asset handle): clone the reflect value into an
                // arena slot the script holds. No leaf/struct layout to read.
                self.chunk.push_op(Op::HostReadOpaque);
            } else if let Some(ty) = leaf {
                self.chunk.push_op(Op::HostReadLeaf { ty });
            } else if i == last_idx
                && let Some(layout) = self.mem_layout_of(field_def_id)
            {
                // Reading a whole nested struct out as a value: serialize the
                // reflect struct into linear memory; the ref handle on the stack
                // becomes the struct's address.
                self.chunk.push_op(Op::HostReadStruct { layout });
            }
            current_def_id = field_def_id;
        }
    }

    /// The [`LeafType`] of a local's own type, if it is a primitive leaf.
    fn local_leaf_type(&self, local: crate::mir::local::Local) -> Option<LeafType> {
        let Ty::Named { def_id, args } = &self.body.local_decls[local].ty else {
            return None;
        };
        if !args.is_empty() {
            return None;
        }
        let name = self.def_map?.get(*def_id)?.name.as_str();
        LeafType::from_name(name)
    }

    fn emit_store_place(&mut self, place: &Place) {
        if place.projection.is_empty() {
            self.chunk.push_op(Op::LocalSet(place.local.0 as u16));
            return;
        }
        let base_def_id = self.place_struct_def_id(place);
        if self.place_uses_host_access(place, base_def_id) {
            self.emit_host_store_place(place, base_def_id);
            return;
        }
        let temp = self.body.local_decls.len() as u16;
        self.chunk.push_op(Op::LocalSet(temp));
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));
        let struct_def_id = self.place_struct_def_id(place);
        let (last, rest) = place.projection.split_last().expect("non-empty projection");
        let mut current_def_id = struct_def_id;
        for elem in rest {
            match elem {
                ProjectionElem::Field(name) => {
                    let (offset, vt) = self.lookup_field_layout(current_def_id, &name.name);
                    self.chunk.push_op(self.mem_load_op(vt, offset));
                    current_def_id = self.field_struct_def_id(current_def_id, &name.name);
                }
                ProjectionElem::TupleIndex(i) => {
                    self.chunk.push_op(Op::MemLoadU64Off((*i * 8) as u16));
                }
                ProjectionElem::Downcast { .. } => {
                    self.emit_enum_payload_offset();
                }
                _ => {}
            }
        }
        self.chunk.push_op(Op::LocalGet(temp));
        match last {
            ProjectionElem::Field(name) => {
                let (offset, vt) = self.lookup_field_layout(struct_def_id, &name.name);
                self.chunk.push_op(self.mem_store_op(vt, offset));
            }
            ProjectionElem::TupleIndex(i) => {
                self.chunk.push_op(Op::MemStoreU64Off((*i * 8) as u16));
            }
            _ => {
                self.chunk.push_op(Op::Drop);
            }
        }
        self.chunk.push_op(Op::LocalSet(place.local.0 as u16));
    }

    /// Emit a host (reflect) field store. The value to write is already on top
    /// of the stack; stash it, build the projected `HostRef` from the base
    /// local, push the value back, then `HostWriteLeaf` (stack `[ref, value]`).
    fn emit_host_store_place(&mut self, place: &Place, base_def_id: Option<DefId>) {
        // Stash the value being assigned into a scratch local.
        let temp = self.body.local_decls.len() as u16;
        self.chunk.push_op(Op::LocalSet(temp));

        // Build the ref chain: base ref handle, then project each field.
        // The last field's leaf type drives the final `HostWriteLeaf`.
        self.chunk.push_op(Op::LocalGet(place.local.0 as u16));
        let last_idx = place.projection.len() - 1;
        let mut current_def_id = base_def_id;
        let mut leaf_ty = None;
        let mut last_is_opaque = false;
        for (i, elem) in place.projection.iter().enumerate() {
            let ProjectionElem::Field(name) = elem else {
                continue;
            };
            let (index, leaf) = self.lookup_host_field(current_def_id, &name.name);
            self.chunk.push_op(Op::HostFieldIdx {
                field: index.unwrap_or(0),
            });
            if i == last_idx {
                leaf_ty = leaf;
                last_is_opaque = self.field_is_opaque(current_def_id, &name.name);
            }
            current_def_id = self.field_struct_def_id(current_def_id, &name.name);
        }

        // Push the value back and write it.
        self.chunk.push_op(Op::LocalGet(temp));
        if last_is_opaque {
            // The value is an opaque slot handle (asset handle); clone it into
            // the destination field.
            self.chunk.push_op(Op::HostWriteOpaque);
        } else if let Some(ty) = leaf_ty {
            self.chunk.push_op(Op::HostWriteLeaf { ty });
        } else if let Some(layout) = self.mem_layout_of(current_def_id) {
            // Last projection is a nested struct: the pushed value is its
            // linear-memory address. The host reads the struct from memory.
            self.chunk.push_op(Op::HostWriteStruct { layout });
        } else {
            // Not a leaf and not a known struct — nothing sensible to write.
            self.chunk.push_op(Op::Drop);
        }
    }

    /// Build a [`MemLayout`] describing how a script struct `def_id` is laid out
    /// in linear memory, for host-side deserialization. Returns `None` if
    /// `def_id` isn't a struct with a known field layout.
    fn mem_layout_of(&self, def_id: Option<DefId>) -> Option<bs_vm::MemLayout> {
        let def_id = def_id?;
        let tm = self.type_map?;
        let fields = tm.struct_fields(def_id)?;
        let layout = self.compute_struct_layout(&def_id);
        let mut mem_fields = Vec::with_capacity(fields.len());
        for (name, ty) in fields {
            let offset = layout.field_offset(name)?;
            let kind = self.ty_mem_field_kind(ty)?;
            mem_fields.push(bs_vm::MemField {
                name: name.clone(),
                offset,
                kind,
            });
        }
        // Tuple structs record positional field names ("0", "1", …); named
        // structs use real identifiers, which can't start with a digit. So a
        // leading `"0"` field unambiguously marks a tuple struct.
        let kind = if fields.first().is_some_and(|(name, _)| name == "0") {
            bs_vm::StructKind::Tuple
        } else {
            bs_vm::StructKind::Named
        };
        Some(bs_vm::MemLayout {
            fields: mem_fields,
            total_size: layout.total_size,
            kind,
        })
    }

    /// Classify a field `Ty` as a leaf or nested struct for [`MemLayout`].
    /// Returns `None` for unsupported field types (enums, collections).
    fn ty_mem_field_kind(&self, ty: &Ty) -> Option<bs_vm::MemFieldKind> {
        // `Option<T>` field read from linear memory. The tag stored by `EnumNew`
        // uses the builtin order `Some`(0)/`None`(1), so the layout is indexed in
        // that order (not reflect's `None`(0)/`Some`(1)); the variant *name*
        // ("Some"/"None") is what selects the real reflect variant on apply.
        if let Ty::Option(inner) = ty {
            let some_slot = self.payload_slot_of_ty(inner)?;
            return Some(bs_vm::MemFieldKind::Enum(bs_vm::EnumFieldLayout {
                variants: vec!["Some".to_string(), "None".to_string()],
                payloads: vec![vec![some_slot], vec![]],
            }));
        }
        let Ty::Named { def_id, args } = ty else {
            return None;
        };
        let name = self.def_map?.get(*def_id)?.name.as_str();
        // An opaque field (asset `Handle[A]`, `SmolStr`, …): its linear-memory
        // word is a host arena slot, resolved to the real reflect value by the
        // host; the script holds it without inspecting its contents.
        if is_opaque_type_name(name) {
            return Some(bs_vm::MemFieldKind::Opaque);
        }
        // `String` is a variable-length "fat pointer" value, not a leaf.
        if name == "String" {
            return Some(bs_vm::MemFieldKind::Str);
        }
        if !args.is_empty() {
            return None;
        }
        if let Some(leaf) = LeafType::from_name(name) {
            return Some(bs_vm::MemFieldKind::Leaf(leaf));
        }
        // A script enum field: describe each variant's payload slots so the host
        // can read the `[tag][payload]` value back into a `DynamicEnum`.
        if let Some(layout) = self.enum_field_layout(*def_id) {
            return Some(bs_vm::MemFieldKind::Enum(layout));
        }
        // Nested struct: recurse into its layout.
        self.mem_layout_of(Some(*def_id))
            .map(bs_vm::MemFieldKind::Struct)
    }

    /// Build an [`EnumFieldLayout`] for a script enum `def_id` (its variants and
    /// each variant's payload slots), or `None` if it isn't a known enum.
    fn enum_field_layout(&self, def_id: DefId) -> Option<bs_vm::EnumFieldLayout> {
        let tm = self.type_map?;
        let variants = tm.enum_variants.get(&def_id)?;
        let mut names = Vec::with_capacity(variants.len());
        let mut payloads = Vec::with_capacity(variants.len());
        for v in variants {
            names.push(v.name.clone());
            let slots = v
                .fields
                .iter()
                .map(|f| self.payload_slot_of_ty(&f.ty))
                .collect::<Option<Vec<_>>>()?;
            payloads.push(slots);
        }
        Some(bs_vm::EnumFieldLayout {
            variants: names,
            payloads,
        })
    }

    /// The [`PayloadSlot`] for a value of type `ty` (a leaf's raw word, or a
    /// nested struct read by address).
    fn payload_slot_of_ty(&self, ty: &Ty) -> Option<bs_vm::PayloadSlot> {
        let Ty::Named { def_id, .. } = ty else {
            return None;
        };
        let name = self.def_map?.get(*def_id)?.name.as_str();
        if let Some(leaf) = LeafType::from_name(name) {
            return Some(bs_vm::PayloadSlot::Leaf(leaf));
        }
        if let Some(layout) = self.enum_field_layout(*def_id) {
            return Some(bs_vm::PayloadSlot::Enum(layout));
        }
        self.mem_layout_of(Some(*def_id))
            .map(bs_vm::PayloadSlot::Struct)
    }

    fn emit_binary_op(&mut self, op: &BinaryOp, lhs: &Operand) {
        let vt = self.operand_val_type(lhs);
        let vm_op = match (vt, op) {
            (ValType::I32, BinaryOp::Add) => Op::I32Add,
            (ValType::I32, BinaryOp::Sub) => Op::I32Sub,
            (ValType::I32, BinaryOp::Mul) => Op::I32Mul,
            (ValType::I32, BinaryOp::Div) => Op::I32DivS,
            (ValType::I32, BinaryOp::Rem) => Op::I32RemS,
            (ValType::I32, BinaryOp::Eq) => Op::I32Eq,
            (ValType::I32, BinaryOp::Ne) => Op::I32Ne,
            (ValType::I32, BinaryOp::Lt) => Op::I32LtS,
            (ValType::I32, BinaryOp::Le) => Op::I32LeS,
            (ValType::I32, BinaryOp::Gt) => Op::I32GtS,
            (ValType::I32, BinaryOp::Ge) => Op::I32GeS,
            (ValType::I64, BinaryOp::Add) => Op::I64Add,
            (ValType::I64, BinaryOp::Sub) => Op::I64Sub,
            (ValType::I64, BinaryOp::Mul) => Op::I64Mul,
            (ValType::I64, BinaryOp::Div) => Op::I64DivS,
            (ValType::I64, BinaryOp::Rem) => Op::I64RemS,
            (ValType::I64, BinaryOp::Eq) => Op::I64Eq,
            (ValType::I64, BinaryOp::Ne) => Op::I64Ne,
            (ValType::I64, BinaryOp::Lt) => Op::I64LtS,
            (ValType::I64, BinaryOp::Le) => Op::I64LeS,
            (ValType::I64, BinaryOp::Gt) => Op::I64GtS,
            (ValType::I64, BinaryOp::Ge) => Op::I64GeS,
            (ValType::U32, BinaryOp::Add) => Op::U32Add,
            (ValType::U32, BinaryOp::Sub) => Op::U32Sub,
            (ValType::U32, BinaryOp::Mul) => Op::U32Mul,
            (ValType::U32, BinaryOp::Div) => Op::U32DivU,
            (ValType::U32, BinaryOp::Rem) => Op::U32RemU,
            (ValType::U32, BinaryOp::Eq) => Op::U32Eq,
            (ValType::U32, BinaryOp::Ne) => Op::U32Ne,
            (ValType::U32, BinaryOp::Lt) => Op::U32LtU,
            (ValType::U32, BinaryOp::Le) => Op::U32LeU,
            (ValType::U32, BinaryOp::Gt) => Op::U32GtU,
            (ValType::U32, BinaryOp::Ge) => Op::U32GeU,
            (ValType::U64, BinaryOp::Add) => Op::U64Add,
            (ValType::U64, BinaryOp::Sub) => Op::U64Sub,
            (ValType::U64, BinaryOp::Mul) => Op::U64Mul,
            (ValType::U64, BinaryOp::Div) => Op::U64DivU,
            (ValType::U64, BinaryOp::Rem) => Op::U64RemU,
            (ValType::U64, BinaryOp::Eq) => Op::U64Eq,
            (ValType::U64, BinaryOp::Ne) => Op::U64Ne,
            (ValType::U64, BinaryOp::Lt) => Op::U64LtU,
            (ValType::U64, BinaryOp::Le) => Op::U64LeU,
            (ValType::U64, BinaryOp::Gt) => Op::U64GtU,
            (ValType::U64, BinaryOp::Ge) => Op::U64GeU,
            (ValType::F32, BinaryOp::Add) => Op::F32Add,
            (ValType::F32, BinaryOp::Sub) => Op::F32Sub,
            (ValType::F32, BinaryOp::Mul) => Op::F32Mul,
            (ValType::F32, BinaryOp::Div) => Op::F32Div,
            (ValType::F32, BinaryOp::Eq) => Op::F32Eq,
            (ValType::F32, BinaryOp::Ne) => Op::F32Ne,
            (ValType::F32, BinaryOp::Lt) => Op::F32Lt,
            (ValType::F32, BinaryOp::Le) => Op::F32Le,
            (ValType::F32, BinaryOp::Gt) => Op::F32Gt,
            (ValType::F32, BinaryOp::Ge) => Op::F32Ge,
            (ValType::F64, BinaryOp::Add) => Op::F64Add,
            (ValType::F64, BinaryOp::Sub) => Op::F64Sub,
            (ValType::F64, BinaryOp::Mul) => Op::F64Mul,
            (ValType::F64, BinaryOp::Div) => Op::F64Div,
            (ValType::F64, BinaryOp::Eq) => Op::F64Eq,
            (ValType::F64, BinaryOp::Ne) => Op::F64Ne,
            (ValType::F64, BinaryOp::Lt) => Op::F64Lt,
            (ValType::F64, BinaryOp::Le) => Op::F64Le,
            (ValType::F64, BinaryOp::Gt) => Op::F64Gt,
            (ValType::F64, BinaryOp::Ge) => Op::F64Ge,
            (_, BinaryOp::And | BinaryOp::Or) => Op::I32Eq,
            _ => Op::I32Add,
        };
        self.chunk.push_op(vm_op);
    }

    fn emit_unary_op(&mut self, op: &UnaryOp, operand: &Operand) {
        let vt = self.operand_val_type(operand);
        let vm_op = match (vt, op) {
            (ValType::I32, UnaryOp::Neg) => Op::I32Neg,
            (ValType::I64, UnaryOp::Neg) => Op::I64Neg,
            (ValType::F32, UnaryOp::Neg) => Op::F32Neg,
            (ValType::F64, UnaryOp::Neg) => Op::F64Neg,
            (_, UnaryOp::Not) => Op::Not,
            (_, UnaryOp::Deref | UnaryOp::Borrow | UnaryOp::BorrowMut) => return,
            #[allow(unreachable_patterns)]
            _ => Op::Not,
        };
        self.chunk.push_op(vm_op);
    }

    /// Whether an operand's type is an enum. Recognizes user enums (recorded in
    /// `enum_variants`) and builtin enums like `Option`/`Result` (which live in
    /// the `DefMap` as `DefKind::Enum` but aren't in `enum_variants`).
    fn operand_is_enum(&self, operand: &Operand) -> bool {
        let Some(id) = self.operand_def_id(operand) else {
            return false;
        };
        if self
            .type_map
            .is_some_and(|tm| tm.enum_variants.contains_key(&id))
        {
            return true;
        }
        self.def_map
            .and_then(|dm| dm.get(id))
            .is_some_and(|d| matches!(d.kind, bs_resolve::DefKind::Enum))
    }

    /// Whether an operand is an enum reached through host access — either a
    /// `#[host]` enum, or a script enum whose value sits behind a `HostRef`
    /// (e.g. read from an enum field of a queried component). In both cases the
    /// discriminant is read via `HostVariant`, not `EnumGetVariant`.
    fn operand_is_host_enum(&self, operand: &Operand) -> bool {
        let Some(id) = self.operand_def_id(operand) else {
            return false;
        };
        let Some(tm) = self.type_map else {
            return false;
        };
        if !tm.enum_variants.contains_key(&id) {
            return false;
        }
        tm.is_host_type(id) || self.operand_is_host_backed(operand)
    }

    /// Whether an operand's base local holds a `HostRef` at runtime.
    fn operand_is_host_backed(&self, operand: &Operand) -> bool {
        match operand {
            Operand::Copy(p) | Operand::Move(p) => self.body.local_decls[p.local].host_backed,
            _ => false,
        }
    }

    /// The type `DefId` of an operand's place — its final projected field's
    /// type if projected (`temp.state` → `State`), else the base local's type.
    fn operand_def_id(&self, operand: &Operand) -> Option<DefId> {
        let place = match operand {
            Operand::Copy(p) | Operand::Move(p) => p,
            _ => return None,
        };
        if place.projection.is_empty() {
            return match &self.body.local_decls[place.local].ty {
                Ty::Named { def_id, .. } => Some(*def_id),
                _ => None,
            };
        }
        self.place_final_def_id(place)
    }

    fn operand_val_type(&self, operand: &Operand) -> ValType {
        let place = match operand {
            Operand::Copy(p) | Operand::Move(p) => p,
            _ => return ValType::I32,
        };
        // No projection: the base local's own type.
        if place.projection.is_empty() {
            let local_decl = &self.body.local_decls[place.local];
            return ty_to_val_type(&local_decl.ty, self.def_map);
        }
        // Projected place (e.g. `p.x`): walk field projections to the leaf
        // field's ValType, so arithmetic on struct/enum fields picks the
        // correct typed opcode instead of defaulting to i32.
        let mut current_def_id = self.place_struct_def_id(place);
        let mut vt = ValType::I32;
        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    let (_, field_vt) = self.lookup_field_layout(current_def_id, &name.name);
                    vt = field_vt;
                    current_def_id = self.field_struct_def_id(current_def_id, &name.name);
                }
                // Tuple/enum-payload slots are stored as raw 64-bit words; the
                // element's own scalar type isn't tracked here, so leave the
                // running type as-is (callers that need it are field-based).
                ProjectionElem::TupleIndex(_)
                | ProjectionElem::Downcast { .. }
                | ProjectionElem::Deref
                | ProjectionElem::Index(_) => {}
            }
        }
        vt
    }

    /// Get the struct DefId of a place's base local.
    /// Returns None if the local is not a struct.
    fn place_struct_def_id(&self, place: &Place) -> Option<DefId> {
        let local_decl = &self.body.local_decls[place.local];
        match &local_decl.ty {
            Ty::Named { def_id, .. } => Some(*def_id),
            Ty::Ref { inner, .. } => match inner.as_ref() {
                Ty::Named { def_id, .. } => Some(*def_id),
                _ => None,
            },
            _ => None,
        }
    }

    /// Get the struct DefId of a field's type (for nested field access).
    fn field_struct_def_id(&self, struct_def_id: Option<DefId>, field_name: &str) -> Option<DefId> {
        let def_id = struct_def_id?;
        let type_map = self.type_map?;
        let fields = type_map.struct_fields.get(&def_id)?;
        let (_, field_ty) = fields.iter().find(|(n, _)| n == field_name)?;
        match field_ty {
            Ty::Named { def_id, .. } => Some(*def_id),
            _ => None,
        }
    }

    /// The `DefId` of a tuple-struct field at position `i` (tuple fields are
    /// recorded under name `"i"`; see the checker's `collect_struct_fields`).
    fn tuple_field_def_id(&self, struct_def_id: Option<DefId>, i: usize) -> Option<DefId> {
        self.field_struct_def_id(struct_def_id, &i.to_string())
    }

    /// Compute the TypeLayout for a struct.
    ///
    /// Resolves field `ValType`s by type name via the `DefMap` (correct),
    /// rather than the guessed builtin-`DefId` mapping in `TypeLayout::compute`.
    fn compute_struct_layout(&self, def_id: &DefId) -> bs_vm::TypeLayout {
        if let Some(type_map) = self.type_map
            && let Some(fields) = type_map.struct_fields.get(def_id)
        {
            let def_map = self.def_map;
            bs_vm::TypeLayout::compute_with(fields, |ty| ty_to_val_type_opt(ty, def_map))
        } else {
            bs_vm::TypeLayout {
                fields: vec![],
                total_size: 0,
            }
        }
    }

    /// Whether a type DefId was declared `#[host]`.
    fn is_host_type(&self, def_id: Option<DefId>) -> bool {
        matches!((def_id, self.type_map), (Some(id), Some(tm)) if tm.is_host_type(id))
    }

    /// Whether the field `field_name` of struct `struct_def_id` is an opaque
    /// value (e.g. an asset `Handle[A]`) — read/written as a whole reflect value
    /// via `HostReadOpaque`/`HostWriteOpaque` rather than a leaf or struct.
    fn field_is_opaque(&self, struct_def_id: Option<DefId>, field_name: &str) -> bool {
        let Some(def_id) = struct_def_id else {
            return false;
        };
        let Some(type_map) = self.type_map else {
            return false;
        };
        let Some(fields) = type_map.struct_fields.get(&def_id) else {
            return false;
        };
        let Some((_, ty)) = fields.iter().find(|(n, _)| n == field_name) else {
            return false;
        };
        let Ty::Named {
            def_id: field_def, ..
        } = ty
        else {
            return false;
        };
        self.def_map
            .and_then(|dm| dm.get(*field_def))
            .is_some_and(|d| is_opaque_type_name(&d.name))
    }

    /// Whether `func` is `AssetServer::load` — the special-cased method that
    /// lowers to `HostMethod { AssetLoad }` rather than a normal call.
    fn is_asset_load(&self, func: &Operand) -> bool {
        let Operand::Method {
            type_def_id,
            method_name,
        } = func
        else {
            return false;
        };
        method_name.name == "load"
            && self
                .def_map
                .and_then(|dm| dm.get(*type_def_id))
                .is_some_and(|d| d.name == "AssetServer")
    }

    /// Whether `func` is `Assets::add` — the special-cased method that lowers to
    /// `HostMethod { AssetAdd }` rather than a normal call.
    fn is_asset_add(&self, func: &Operand) -> bool {
        let Operand::Method {
            type_def_id,
            method_name,
        } = func
        else {
            return false;
        };
        method_name.name == "add"
            && self
                .def_map
                .and_then(|dm| dm.get(*type_def_id))
                .is_some_and(|d| d.name == "Assets")
    }

    /// If `func` is a `ButtonInput[T]` query (`pressed`/`just_pressed`/
    /// `just_released`), return its host-method id; else `None`. These lower to
    /// `HostMethod` (poll the input resource) rather than a normal call.
    fn button_input_method(&self, func: &Operand) -> Option<u32> {
        let Operand::Method {
            type_def_id,
            method_name,
        } = func
        else {
            return None;
        };
        let is_button_input = self
            .def_map
            .and_then(|dm| dm.get(*type_def_id))
            .is_some_and(|d| d.name == "ButtonInput");
        if !is_button_input {
            return None;
        }
        match method_name.name.as_str() {
            "pressed" => Some(crate::host_method::BUTTON_PRESSED),
            "just_pressed" => Some(crate::host_method::BUTTON_JUST_PRESSED),
            "just_released" => Some(crate::host_method::BUTTON_JUST_RELEASED),
            _ => None,
        }
    }

    /// The `DefId` of an operand's (named struct) type, following a place's base
    /// local declaration — used to key `Assets::add` by its source type.
    fn operand_type_def_id(&self, operand: &Operand) -> Option<DefId> {
        let place = match operand {
            Operand::Copy(place) | Operand::Move(place) => place,
            Operand::Constant(_) | Operand::FnPtr(_) | Operand::Method { .. } => return None,
        };
        match &self.body.local_decls[place.local].ty {
            Ty::Named { def_id, .. } => Some(*def_id),
            _ => None,
        }
    }

    /// The asset type key for a `load` whose result is stored in `place`: the
    /// `A` in the destination's `Handle[A]` type, as a `DefId`.
    fn asset_key_of(&self, place: &Place) -> Option<u32> {
        match &self.body.local_decls[place.local].ty {
            Ty::Named { args, .. } => match args.first()? {
                Ty::Named { def_id, .. } => Some(def_id.0),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether field access on `place` must use host reflect opcodes: either
    /// the base local is a World-backed system param (holds a `HostRef`), or
    /// the base type is a `#[host]` type.
    fn place_uses_host_access(&self, place: &Place, base_def_id: Option<DefId>) -> bool {
        self.body.local_decls[place.local].host_backed || self.is_host_type(base_def_id)
    }

    /// Look up a field's declaration index and leaf type within a struct.
    ///
    /// The index is the field's position in `struct_fields` (declaration order),
    /// which matches the reflect `field_at` index on the host side. Returns
    /// `None` for the index if the struct/field is unknown; the `LeafType` is
    /// `None` when the field is a nested aggregate rather than a leaf scalar.
    fn lookup_host_field(
        &self,
        struct_def_id: Option<DefId>,
        field_name: &str,
    ) -> (Option<u16>, Option<LeafType>) {
        let Some(def_id) = struct_def_id else {
            return (None, None);
        };
        let Some(type_map) = self.type_map else {
            return (None, None);
        };
        let Some(fields) = type_map.struct_fields.get(&def_id) else {
            return (None, None);
        };
        let Some(pos) = fields.iter().position(|(n, _)| n == field_name) else {
            return (None, None);
        };
        let leaf = ty_to_leaf_type(&fields[pos].1, self.def_map);
        (Some(pos as u16), leaf)
    }

    /// Look up a field's (offset, ValType) from TypeLayout.
    fn lookup_field_layout(
        &self,
        struct_def_id: Option<DefId>,
        field_name: &str,
    ) -> (u16, ValType) {
        let def_id = match struct_def_id {
            Some(id) => id,
            None => return (0, ValType::U32),
        };
        let layout = self.compute_struct_layout(&def_id);
        let offset = layout.field_offset(field_name).unwrap_or(0);
        let vt = layout.field_type(field_name).unwrap_or(ValType::U32);
        (offset, vt)
    }

    /// Select the correct MemLoad op for a ValType + offset.
    fn mem_load_op(&self, vt: ValType, offset: u16) -> Op {
        match vt {
            ValType::I8 | ValType::U8 | ValType::Bool => Op::MemLoadU8Off(offset),
            ValType::I16 | ValType::U16 => Op::MemLoadU16Off(offset),
            ValType::I32 | ValType::U32 | ValType::F32 => Op::MemLoadU32Off(offset),
            ValType::I64 | ValType::U64 | ValType::F64 => Op::MemLoadU64Off(offset),
        }
    }

    /// Select the correct MemStore op for a ValType + offset.
    fn mem_store_op(&self, vt: ValType, offset: u16) -> Op {
        match vt {
            ValType::I8 | ValType::U8 | ValType::Bool => Op::MemStoreU8Off(offset),
            ValType::I16 | ValType::U16 => Op::MemStoreU16Off(offset),
            ValType::I32 | ValType::U32 | ValType::F32 => Op::MemStoreU32Off(offset),
            ValType::I64 | ValType::U64 | ValType::F64 => Op::MemStoreU64Off(offset),
        }
    }

    fn patch_jumps(&mut self) {
        for (op_idx, target_bb) in &self.pending_jumps {
            let target_offset = self.block_offsets[target_bb.index()];
            match &mut self.chunk.ops[*op_idx] {
                Op::Jump(t)
                | Op::JumpIf(t)
                | Op::JumpIfNot(t)
                | Op::BranchIf(t)
                | Op::BranchIfNot(t) => {
                    *t = target_offset;
                }
                _ => panic!("expected jump op at index {op_idx}"),
            }
        }
    }
}

fn literal_to_const(lit: &Literal) -> ConstValue {
    use bs_ast::literal::IntSuffix;
    match lit {
        Literal::Int(int_lit) => match int_lit.suffix {
            Some(IntSuffix::I32) => ConstValue::I32(int_lit.value as i32),
            Some(IntSuffix::I64) => ConstValue::I64(int_lit.value as i64),
            Some(IntSuffix::U32) => ConstValue::U32(int_lit.value as u32),
            Some(IntSuffix::U64) => ConstValue::U64(int_lit.value as u64),
            Some(IntSuffix::I8) | Some(IntSuffix::I16) => ConstValue::I32(int_lit.value as i32),
            Some(IntSuffix::U8) | Some(IntSuffix::U16) => ConstValue::U32(int_lit.value as u32),
            None => ConstValue::I32(int_lit.value as i32),
        },
        Literal::Float(float_lit) => match float_lit.suffix {
            Some(bs_ast::literal::FloatSuffix::F32) => ConstValue::F32(float_lit.value as f32),
            Some(bs_ast::literal::FloatSuffix::F64) | None => ConstValue::F64(float_lit.value),
        },
        Literal::Bool { value, .. } => ConstValue::Bool(*value),
        // A char's raw word is its `u32` scalar value (matches how the host
        // reads/writes a `char` leaf).
        Literal::Char { value, .. } => ConstValue::U32(*value as u32),
        Literal::Str { value, .. } => ConstValue::String(value.clone()),
        Literal::FStr { .. } => ConstValue::String(String::new()),
    }
}

fn ty_to_val_type(ty: &Ty, def_map: Option<&bs_resolve::DefMap>) -> ValType {
    ty_to_val_type_opt(ty, def_map).unwrap_or(ValType::I32)
}

/// Whether a type name denotes an opaque value — held by the script as an arena
/// slot (a whole reflect value) rather than read field-by-field or as a leaf.
/// Covers asset handles and foreign string newtypes (`SmolStr`) whose internals
/// the script can't yet inspect.
fn is_opaque_type_name(name: &str) -> bool {
    matches!(name, "Handle" | "SmolStr")
}

/// Resolve a numeric type's [`ValType`] by type name via the `DefMap`.
/// Returns `None` for non-numeric types (structs, arrays, handles, …).
fn ty_to_val_type_opt(ty: &Ty, def_map: Option<&bs_resolve::DefMap>) -> Option<ValType> {
    let Ty::Named { def_id, .. } = ty else {
        return None;
    };
    let dm = def_map?;
    let name = dm.get(*def_id)?.name.as_str();
    ValType::from_name(name)
}

/// Map a field's type to a [`LeafType`] for host leaf access.
///
/// Returns `None` if the type is not a leaf scalar (e.g. a nested aggregate),
/// in which case the caller should keep projecting rather than read a leaf.
fn ty_to_leaf_type(ty: &Ty, def_map: Option<&bs_resolve::DefMap>) -> Option<LeafType> {
    let Ty::Named { def_id, .. } = ty else {
        return None;
    };
    let dm = def_map?;
    let def = dm.get(*def_id)?;
    LeafType::from_name(def.name.as_str())
}
