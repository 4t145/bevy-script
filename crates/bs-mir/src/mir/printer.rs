//! MIR pretty printer — 以可读格式打印 Body。
//!
//! 格式参考 rustc 的 `-Zunpretty=mir`。

use std::fmt::Write;

use super::body::Body;
use super::local::RETURN_PLACE;
use super::place::{Place, ProjectionElem};
use super::rvalue::{AggregateKind, BorrowKind, Operand, Rvalue};

/// 打印 MIR Body 为可读字符串。
pub fn pretty_print(body: &Body) -> String {
    let mut out = String::new();

    // 局部变量声明
    writeln!(out, "fn({} args) {{", body.arg_count).unwrap();
    for (local, decl) in body.local_decls.iter_enumerated() {
        let kind = if local == RETURN_PLACE {
            "return"
        } else if decl.is_param {
            "param"
        } else if decl.name.is_empty() {
            "temp"
        } else {
            "user"
        };
        let name = if decl.name.is_empty() {
            format!("{local}")
        } else {
            format!("{} ({local})", decl.name)
        };
        writeln!(out, "  {kind:>6} {name}: {:?}", decl.ty).unwrap();
    }
    writeln!(out).unwrap();

    // 基本块
    for (bb_id, bb) in body.iter_blocks() {
        let entry_marker = if bb_id == body.entry { " (entry)" } else { "" };
        writeln!(out, "{bb_id}{entry_marker}:").unwrap();

        for (i, stmt) in bb.statements.iter().enumerate() {
            write!(out, "  [{i}] ").unwrap();
            match &stmt.kind {
                super::statement::StatementKind::Assign(pair) => {
                    let (place, rvalue) = &**pair;
                    write!(out, "{} = {}", fmt_place(place), fmt_rvalue(rvalue)).unwrap();
                }
                super::statement::StatementKind::StorageLive(l) => {
                    write!(out, "StorageLive({l})").unwrap();
                }
                super::statement::StatementKind::StorageDead(l) => {
                    write!(out, "StorageDead({l})").unwrap();
                }
                super::statement::StatementKind::Nop => {
                    write!(out, "Nop").unwrap();
                }
            }
            writeln!(out).unwrap();
        }

        write!(out, "  -> ").unwrap();
        fmt_terminator(&mut out, &bb.terminator.kind);
        writeln!(out).unwrap();
    }

    write!(out, "}}").unwrap();
    out
}

fn fmt_place(place: &Place) -> String {
    let mut s = format!("_{}", place.local.0);
    for elem in &place.projection {
        match elem {
            ProjectionElem::Deref => s = format!("*{s}"),
            ProjectionElem::Field(name) => s = format!("{s}.{}", name.name),
            ProjectionElem::TupleIndex(i) => s = format!("{s}.{i}"),
            ProjectionElem::Index(local) => s = format!("{s}[_{}]", local.0),
            ProjectionElem::Downcast { variant_idx, .. } => {
                s = format!("{s}(as variant {variant_idx})")
            }
        }
    }
    s
}

fn fmt_operand(operand: &Operand) -> String {
    match operand {
        Operand::Copy(place) => format!("copy({})", fmt_place(place)),
        Operand::Move(place) => format!("move({})", fmt_place(place)),
        Operand::Constant(lit) => match lit {
            bs_ast::literal::Literal::Int(i) => format!("{}", i.value),
            bs_ast::literal::Literal::Float(f) => format!("{}", f.value),
            bs_ast::literal::Literal::Bool { value, .. } => format!("{value}"),
            bs_ast::literal::Literal::Str { value, .. } => format!("\"{value}\""),
            bs_ast::literal::Literal::FStr { segments, .. } => {
                let parts: Vec<String> = segments
                    .iter()
                    .map(|seg| match seg {
                        bs_ast::literal::FStrSegment::Text(t) => t.clone(),
                        bs_ast::literal::FStrSegment::Interp(_) => "{...}".to_string(),
                    })
                    .collect();
                format!("f\"{}\"", parts.join(""))
            }
            bs_ast::literal::Literal::Char { value, .. } => format!("'{value}'"),
        },
        Operand::FnPtr(def_id) => format!("fn_ptr({def_id:?})"),
        Operand::Method {
            type_def_id,
            method_name,
        } => format!("method({type_def_id:?}::{})", method_name.name),
    }
}

fn fmt_rvalue(rvalue: &Rvalue) -> String {
    match rvalue {
        Rvalue::Use(operand) => fmt_operand(operand),
        Rvalue::Ref(kind, place) => {
            let kind = if *kind == BorrowKind::Mutable {
                "&mut"
            } else {
                "&"
            };
            format!("{kind} {}", fmt_place(place))
        }
        Rvalue::BinaryOp(op, operands) => {
            format!(
                "{op:?}({}, {})",
                fmt_operand(&operands.0),
                fmt_operand(&operands.1)
            )
        }
        Rvalue::UnaryOp(op, operand) => {
            format!("{op:?}({})", fmt_operand(operand))
        }
        Rvalue::Cast(operand, ty) => {
            format!("{} as {:?}", fmt_operand(operand), ty)
        }
        Rvalue::Aggregate(kind, operands) => {
            let k = match kind {
                AggregateKind::Tuple => "tuple".to_string(),
                AggregateKind::Vec => "vec".to_string(),
                AggregateKind::Map => "map".to_string(),
                AggregateKind::Enum { variant_idx } => format!("enum#{variant_idx}"),
            };
            let ops: Vec<String> = operands.iter().map(fmt_operand).collect();
            format!("{k}({})", ops.join(", "))
        }
        Rvalue::StructLit(def_id, fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(name, op)| format!("{}: {}", name.name, fmt_operand(op)))
                .collect();
            format!("Struct {def_id:?} {{ {} }}", fields.join(", "))
        }
        Rvalue::StringConcat(operands) => {
            let ops: Vec<String> = operands.iter().map(fmt_operand).collect();
            format!("concat({})", ops.join(", "))
        }
        Rvalue::QueryIter { query_idx } => format!("query_iter({query_idx})"),
        Rvalue::QueryNext(cursor) => format!("query_next({})", fmt_operand(cursor)),
        Rvalue::QueryRowField { cursor, field } => {
            format!("query_row_field({}, {field})", fmt_operand(cursor))
        }
        Rvalue::QueryGet { query_idx, entity } => {
            format!("query_get({query_idx}, {})", fmt_operand(entity))
        }
        Rvalue::CmdSpawn {
            component_def,
            component,
            ..
        } => {
            format!("cmd_spawn({component_def:?}, {})", fmt_operand(component))
        }
        Rvalue::MsgWrite { message_def, value } => {
            format!("msg_write({message_def:?}, {})", fmt_operand(value))
        }
        Rvalue::CmdEntity { entity } => format!("cmd_entity({})", fmt_operand(entity)),
        Rvalue::CmdInsert {
            handle,
            component_def,
            component,
            ..
        } => format!(
            "cmd_insert({}, {component_def:?}, {})",
            fmt_operand(handle),
            fmt_operand(component)
        ),
        Rvalue::CmdDespawn { handle } => format!("cmd_despawn({})", fmt_operand(handle)),
    }
}

fn fmt_terminator(out: &mut String, kind: &super::terminator::TerminatorKind) {
    match kind {
        super::terminator::TerminatorKind::Goto { target } => {
            write!(out, "goto {target}").unwrap();
        }
        super::terminator::TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } => {
            write!(out, "switchInt({}) -> ", fmt_operand(discr)).unwrap();
            for (val, target) in targets {
                write!(out, "{val} -> {target}, ").unwrap();
            }
            write!(out, "otherwise -> {otherwise}").unwrap();
        }
        super::terminator::TerminatorKind::Return => {
            write!(out, "return").unwrap();
        }
        super::terminator::TerminatorKind::Break { target } => {
            write!(out, "break -> {target}").unwrap();
        }
        super::terminator::TerminatorKind::Continue { target } => {
            write!(out, "continue -> {target}").unwrap();
        }
        super::terminator::TerminatorKind::Call {
            func,
            args,
            destination,
            target,
        } => {
            let args: Vec<String> = args.iter().map(fmt_operand).collect();
            let tgt = target
                .map(|t| format!(" -> {t}"))
                .unwrap_or_else(|| " (noreturn)".to_string());
            write!(
                out,
                "{}({}) -> {}{}",
                fmt_operand(func),
                args.join(", "),
                fmt_place(destination),
                tgt
            )
            .unwrap();
        }
        super::terminator::TerminatorKind::Abort => {
            write!(out, "abort").unwrap();
        }
        super::terminator::TerminatorKind::Unreachable => {
            write!(out, "unreachable").unwrap();
        }
    }
}
