//! MIR lowering — 从 AST 构建 MIR。
//!
//! 这是两步 lowering 的第二步：
//! 1. `CfgBuilder` 已经构建了 CFG 结构（基本块 + 边）
//! 2. `MirBuilder` 在此基础上将 AST 表达式 desugar 为：
//!    - 临时变量 + `Rvalue` 赋值
//!    - `Call` terminator（函数调用）
//!    - `SwitchInt` terminator（if/match）
//!
//! # 核心 lowering 模式
//!
//! 每个复杂表达式 lowering 为一个临时变量赋值：
//! ```text
//! // AST:  let x = a + b;
//! // MIR:
//! //   StorageLive(x)
//! //   x = BinaryOp(Add, Copy(a), Copy(b))
//! ```
//!
//! 嵌套表达式递归 lowering，每个中间结果存入临时变量。
//!
//! # Lowering 上下文
//!
//! - `current_block` — 当前正在生成语句的基本块
//! - `loop_stack` — break/continue 的跳转目标栈
//! - `local_decls` — 局部变量声明（包含临时变量）

use bs_ast::expr::{AssignOp, BinaryOp, Expr, IfCond, PostfixOp, UnaryOp};
use bs_ast::ident::Ident;
use bs_ast::item::FnDecl;
use bs_ast::literal::Literal;
use bs_ast::pattern::{Pattern, PatternBase};
use bs_ast::span::Span;
use bs_ast::stmt::{Block, Stmt, StmtKind};

use bs_resolve::DefId;
use bs_types::ty::Ty;

use super::body::{BasicBlockData, Body};
use super::index_vec::IndexVec;
use super::local::{Local, LocalDecl, RETURN_PLACE};
use super::place::{Place, ProjectionElem};
use super::rvalue::{AggregateKind, BorrowKind, Operand, Rvalue};
use super::statement::{SourceInfo, Statement, StatementKind};
use super::terminator::{BasicBlock, Terminator, TerminatorKind};

/// MIR 构建器 — 从 AST FnDecl 构建 MIR Body。
pub struct MirBuilder {
    body: Body,
    /// 当前基本块 ID — 语句追加到此块。
    current_block: BasicBlock,
    /// break/continue 的跳转目标栈。
    loop_stack: Vec<LoopScope>,
    /// 变量名 → Local ID 映射。
    name_map: std::collections::HashMap<String, Local>,
    /// 变量名 → Ty 映射 — 用于判定 Copy/Move。
    /// 从 TypeMap 的 LocalTy 提取，或者从 FnDecl 的类型注解解析。
    var_types: std::collections::HashMap<String, Ty>,
    /// DefMap — 用于 Ty::is_copy 判定。
    def_map: Option<bs_resolve::DefMap>,
    /// TypeMap — 用于查找表达式类型（填入临时变量的 LocalDecl::ty）。
    type_map: Option<bs_types::TypeMap>,
    /// query 绑定名 → 该 query 在参数中的序号（只数 query 参数，声明顺序）。
    /// 这个序号就是 `QueryIter { query_idx }` 里的 `query_idx`，与运行时按
    /// query 序号注册 cursor source 的约定对齐。
    query_indices: std::collections::HashMap<String, u16>,
    /// 尾表达式的目标 place 栈。
    /// `lower_tail_expr` 将结果写入栈顶的 place。
    /// 栈空时（顶层函数体）写入 `RETURN_PLACE`。
    /// 当 if/match/loop 作为子表达式时，push 一个 result_temp，
    /// lower 完后 pop。
    tail_target: Vec<Place>,
    /// The module this body's declaration lives in — path lookups resolve from
    /// here (with parent-walk), so a type/fn referenced in a sub-module body
    /// resolves against that module's scope. Root for single-file modules.
    module: bs_resolve::ModuleId,
}

/// 循环作用域 — break 跳到 `break_target`，continue 跳到 `continue_target`。
struct LoopScope {
    continue_target: BasicBlock,
    break_target: BasicBlock,
    /// `break value` 的结果写入此 place。
    /// `None` 表示 void 循环（break 不带值）。
    result_place: Option<Local>,
}

impl MirBuilder {
    /// 从 AST FnDecl 构建 MIR Body（无类型信息，默认所有操作为 Copy）。
    pub fn build(fn_decl: &FnDecl) -> Body {
        Self::build_impl(fn_decl, None, None, None, bs_resolve::DefMap::root_module())
    }

    /// 从 AST FnDecl 构建 MIR Body，带有类型信息。
    ///
    /// `var_types` — 变量名 → Ty 映射，用于判定 Copy/Move。
    /// `def_map` — 用于 Ty::is_copy 判定。
    pub fn build_with_types(
        fn_decl: &FnDecl,
        var_types: Option<&std::collections::HashMap<String, Ty>>,
        def_map: Option<&bs_resolve::DefMap>,
    ) -> Body {
        Self::build_impl(
            fn_decl,
            var_types,
            def_map,
            None,
            bs_resolve::DefMap::root_module(),
        )
    }

    /// 从 AST FnDecl 构建 MIR Body，使用 TypeMap 的类型信息。
    ///
    /// 从 TypeMap 中提取当前函数的变量类型，用于判定 Copy/Move。
    /// 同时从 TypeMap 查询表达式类型，填入临时变量的 LocalDecl::ty。
    pub fn build_typed(
        fn_decl: &FnDecl,
        type_map: &bs_types::TypeMap,
        def_map: &bs_resolve::DefMap,
    ) -> Body {
        Self::build_typed_in(
            fn_decl,
            type_map,
            def_map,
            bs_resolve::DefMap::root_module(),
        )
    }

    /// Build MIR for a free function declared in module `module` — path lookups
    /// in the body resolve from that module's scope.
    pub fn build_typed_in(
        fn_decl: &FnDecl,
        type_map: &bs_types::TypeMap,
        def_map: &bs_resolve::DefMap,
        module: bs_resolve::ModuleId,
    ) -> Body {
        let var_types = type_map.fn_var_types(&fn_decl.name.name);
        Self::build_impl(
            fn_decl,
            var_types,
            Some(def_map),
            Some(type_map.clone()),
            module,
        )
    }

    /// Build MIR for a `system` declaration.
    ///
    /// A system is a function whose parameters are `SystemParam`s: each
    /// parameter occupies an entry local slot (in declaration order), and the
    /// host fills those slots each frame. There is no return value.
    ///
    /// Parameter binding types come from the type checker's `fn_var_types`
    /// (keyed by system name), which already resolved resource bindings to
    /// `&T`/`&mut T`, query bindings to `QueryRow`, etc.
    pub fn build_system(
        system_decl: &bs_ast::system::SystemDecl,
        type_map: &bs_types::TypeMap,
        def_map: &bs_resolve::DefMap,
    ) -> Body {
        Self::build_system_in(
            system_decl,
            type_map,
            def_map,
            bs_resolve::DefMap::root_module(),
        )
    }

    /// Build MIR for a `system` declared in module `module` — path lookups in
    /// the body resolve from that module's scope (see [`MirBuilder::module`]).
    pub fn build_system_in(
        system_decl: &bs_ast::system::SystemDecl,
        type_map: &bs_types::TypeMap,
        def_map: &bs_resolve::DefMap,
        module: bs_resolve::ModuleId,
    ) -> Body {
        let var_types = type_map.fn_var_types(&system_decl.name.name);
        let param_names: Vec<String> = system_decl
            .params
            .iter()
            .map(system_param_binding)
            .collect();

        // Map each query binding to its ordinal among query params (declaration
        // order), matching the runtime's per-query cursor-source registration.
        // Query and reader bindings share the query-source ordinal space: both
        // iterate via `QueryIter { query_idx }` (queries over archetype rows,
        // readers over message rows). Assign in declaration order.
        let mut query_indices = std::collections::HashMap::new();
        let mut next_query_idx: u16 = 0;
        for param in &system_decl.params {
            match &param.kind {
                bs_ast::system::ParamKind::Query(q) => {
                    query_indices.insert(q.name.name.clone(), next_query_idx);
                    next_query_idx += 1;
                }
                bs_ast::system::ParamKind::Reader { name, .. } => {
                    query_indices.insert(name.name.clone(), next_query_idx);
                    next_query_idx += 1;
                }
                _ => {}
            }
        }

        let mut builder = MirBuilder {
            body: Body {
                blocks: IndexVec::new(),
                local_decls: IndexVec::new(),
                arg_count: system_decl.params.len(),
                entry: BasicBlock(0),
                span: system_decl.span,
            },
            current_block: BasicBlock(0),
            loop_stack: Vec::new(),
            name_map: std::collections::HashMap::new(),
            var_types: var_types.cloned().unwrap_or_default(),
            def_map: Some(def_map.clone()),
            type_map: Some(type_map.clone()),
            query_indices,
            tail_target: Vec::new(),
            module,
        };

        // Local(0) = return slot — systems return unit.
        builder.body.local_decls.push(LocalDecl {
            name: "_return".to_string(),
            ty: Ty::Unit,
            mutable: true,
            is_param: false,
            host_backed: false,
            span: system_decl.span,
        });

        // Each parameter becomes an entry local, in declaration order (= slot).
        // World-backed params (resource / non-send / query) hold a HostRef at
        // runtime, so field access on them compiles to host reflect opcodes.
        for (param, name) in system_decl.params.iter().zip(&param_names) {
            let mut decl = LocalDecl::param(name.clone(), system_decl.span);
            if let Some(ty) = builder.var_types.get(name).cloned() {
                decl.ty = ty;
            }
            decl.host_backed = system_param_is_host_backed(param);
            let local = builder.body.local_decls.push(decl);
            builder.name_map.insert(name.clone(), local);
        }

        builder.current_block = builder.new_block();
        builder.lower_block(&system_decl.body);
        builder.set_terminator(
            builder.current_block,
            Terminator {
                source_info: SourceInfo::new(system_decl.span),
                kind: TerminatorKind::Return,
            },
        );

        if builder.type_map.is_some() {
            builder.assert_no_unknown_types();
        }
        builder.body
    }

    fn build_impl(
        fn_decl: &FnDecl,
        var_types: Option<&std::collections::HashMap<String, Ty>>,
        def_map: Option<&bs_resolve::DefMap>,
        type_map: Option<bs_types::TypeMap>,
        module: bs_resolve::ModuleId,
    ) -> Body {
        let mut builder = MirBuilder {
            body: Body {
                blocks: IndexVec::new(),
                local_decls: IndexVec::new(),
                arg_count: fn_decl.params.len(),
                entry: BasicBlock(0),
                span: fn_decl.span,
            },
            current_block: BasicBlock(0),
            loop_stack: Vec::new(),
            name_map: std::collections::HashMap::new(),
            var_types: var_types.cloned().unwrap_or_default(),
            def_map: def_map.cloned(),
            type_map,
            query_indices: std::collections::HashMap::new(),
            tail_target: Vec::new(),
            module,
        };

        // Local(0) = 返回值位置。
        // 没有 `-> T` 的函数返回 Unit。
        let ret_ty = if let Some(dm) = &builder.def_map
            && let Some(ret_spec) = &fn_decl.ret
        {
            bs_types::ty::typespec_to_ty_in(ret_spec, dm, module, None, &[])
        } else {
            bs_types::ty::Ty::Unit
        };
        builder.body.local_decls.push(LocalDecl {
            name: "_return".to_string(),
            ty: ret_ty,
            mutable: true,
            is_param: false,
            host_backed: false,
            span: fn_decl.span,
        });

        // 注册函数参数。
        for param in &fn_decl.params {
            let mut decl = LocalDecl::param(param.name.name.clone(), param.name.span);
            // 从参数类型注解或 var_types 解析 Ty。
            if let Some(def_map) = &builder.def_map {
                let ty = bs_types::ty::typespec_to_ty_in(&param.ty, def_map, module, None, &[]);
                builder
                    .var_types
                    .insert(param.name.name.clone(), ty.clone());
                decl.ty = ty;
            } else if let Some(ty) = builder.var_types.get(&param.name.name).cloned() {
                decl.ty = ty;
            }
            let local = builder.body.local_decls.push(decl);
            builder.name_map.insert(param.name.name.clone(), local);
        }

        // 创建入口块。
        builder.current_block = builder.new_block();

        // Lowering 函数体。
        builder.lower_block(&fn_decl.body);

        // 函数体末尾：返回。
        builder.set_terminator(
            builder.current_block,
            Terminator {
                source_info: SourceInfo::new(fn_decl.span),
                kind: TerminatorKind::Return,
            },
        );

        // 如果有 TypeMap，所有局部变量类型必须已知 — 不允许 Unknown 进入代码生成。
        if builder.type_map.is_some() {
            builder.assert_no_unknown_types();
        }

        builder.body
    }

    /// 断言所有局部变量的类型都不是 Unknown。
    ///
    /// 这是类型信息流入代码生成的最后一道防线。如果有 Unknown，
    /// 说明 TypeChecker 没有覆盖到某个表达式。
    ///
    /// # Panics
    ///
    /// 如果任何 LocalDecl 的类型是 Error，panic 并给出变量名和 span。
    fn assert_no_unknown_types(&self) {
        for (i, decl) in self.body.local_decls.iter().enumerate() {
            if matches!(decl.ty, bs_types::ty::Ty::Error) {
                panic!(
                    "Local({i}) `{}` has Error type at span {:?} — \
                     TypeChecker missed this expression",
                    decl.name, decl.span
                );
            }
        }
    }

    /// 分配一个新基本块，返回其 ID。
    fn new_block(&mut self) -> BasicBlock {
        let id = self.body.blocks.next_index();
        self.body.blocks.push(BasicBlockData::new(id));
        id
    }

    /// 设置块的终止器。
    fn set_terminator(&mut self, block: BasicBlock, terminator: Terminator) {
        self.body.blocks[block].terminator = terminator;
    }

    /// 追加一条语句到当前块。
    fn emit(&mut self, block: BasicBlock, stmt: Statement) {
        self.body.blocks[block].statements.push(stmt);
    }

    /// 创建一个临时变量。
    /// 如果有 TypeMap，从 span 查询表达式类型填入 LocalDecl::ty。
    fn new_temp(&mut self, span: Span) -> Local {
        let ty = self
            .type_map
            .as_ref()
            .and_then(|tm| tm.types.get(&span))
            .cloned()
            .unwrap_or(bs_types::ty::Ty::Error);
        let mut decl = LocalDecl::temp(span);
        decl.ty = ty;
        self.body.local_decls.push(decl)
    }

    /// 查找变量名对应的 Local。
    fn lookup_local(&self, name: &str) -> Option<Local> {
        self.name_map.get(name).copied()
    }

    /// 判断一个 Local 对应的变量类型是否 Copy。
    ///
    /// 查找变量名 → Ty → Ty::is_copy。
    /// 如果没有类型信息（无 TypeMap），默认为 Copy。
    fn is_local_copy(&self, local: Local) -> bool {
        let Some(def_map) = &self.def_map else {
            return true;
        };
        let name = &self.body.local_decls[local].name;
        if name.is_empty() {
            return true; // 临时变量默认 Copy
        }
        let Some(ty) = self.var_types.get(name) else {
            return true;
        };
        ty.is_copy(def_map)
    }

    /// 从 place 创建 Operand — 根据类型决定 Copy 或 Move。
    fn operand_from_place(&self, place: Place) -> Operand {
        if self.is_local_copy(place.local) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    /// Lowering 一个 block。
    fn lower_block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            self.lower_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.lower_tail_expr(tail);
        }
    }

    /// Lowering 一条语句。
    fn lower_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let { pattern, value, .. } => {
                self.lower_let(pattern, value, stmt.span);
            }
            StmtKind::Expr(expr) => {
                self.lower_expr_to_void(expr);
            }
            StmtKind::Tail(expr) => {
                self.lower_tail_expr(expr);
            }
            StmtKind::While { cond, body } => {
                self.lower_while(cond, body, stmt.span);
            }
            StmtKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.lower_for(pattern, iterable, body, stmt.span);
            }
            StmtKind::Return(value) => {
                self.lower_return(value.as_ref(), stmt.span);
            }
            StmtKind::Break(value) => {
                self.lower_break(value.as_ref(), stmt.span);
            }
            StmtKind::Continue => {
                self.lower_continue(stmt.span);
            }
        }
    }

    /// Lowering `let pattern = value;`
    fn lower_let(&mut self, pattern: &Pattern, value: &Expr, span: Span) {
        // 注册 pattern 中的变量。
        self.register_pattern_locals(pattern);

        // 特殊处理 `let r = &expr` / `let r = &mut expr` — 直接赋值 Ref，
        // 不经过临时变量，否则借用检查器的 origin 会指向临时变量而非 r。
        if let PatternBase::Path(path) = &pattern.base
            && path.segments.len() == 1
            && let Some(local) = self.lookup_local(&path.segments[0].name)
            && let Expr::Unary { op, operand, .. } = value
            && matches!(op, UnaryOp::Borrow | UnaryOp::BorrowMut)
        {
            let is_mut = matches!(op, UnaryOp::BorrowMut);
            let place = self.lower_expr_to_place(operand);
            let kind = if is_mut {
                BorrowKind::Mutable
            } else {
                BorrowKind::Shared
            };
            self.emit_storage_live(local, span);
            self.emit_assign(Place::local(local), Rvalue::Ref(kind, place), span);
            return;
        }

        // 一般情况：lowering RHS 到 place，然后赋值。
        let rhs_place = self.lower_expr_to_place(value);
        self.assign_pattern(pattern, rhs_place, span);
    }

    /// 注册 pattern 中引入的局部变量。
    fn register_pattern_locals(&mut self, pattern: &Pattern) {
        match &pattern.base {
            // A single-segment path that resolves to a unit variant (`None`,
            // `State::Running` written unqualified) binds nothing — it's matched
            // by discriminant, not captured. Only a non-variant path is a binding.
            PatternBase::Path(path)
                if path.segments.len() == 1 && self.resolve_variant_idx(path).is_none() =>
            {
                let ident = &path.segments[0];
                if !self.name_map.contains_key(&ident.name) {
                    let mut decl = LocalDecl::user(ident.name.clone(), pattern.mutable, ident.span);
                    // 从 var_types 填充类型
                    if let Some(ty) = self.var_types.get(&ident.name).cloned() {
                        decl.ty = ty;
                    }
                    let local = self.body.local_decls.push(decl);
                    self.name_map.insert(ident.name.clone(), local);
                }
            }
            PatternBase::Tuple { elems, .. } => {
                for elem in elems {
                    self.register_pattern_locals(elem);
                }
            }
            PatternBase::Struct { fields, .. } => {
                for field in fields {
                    if let Some(sub) = &field.sub {
                        self.register_pattern_locals(sub);
                    } else if !self.name_map.contains_key(&field.name.name) {
                        let mut decl = LocalDecl::user(
                            field.name.name.clone(),
                            pattern.mutable,
                            field.name.span,
                        );
                        if let Some(ty) = self.var_types.get(&field.name.name).cloned() {
                            decl.ty = ty;
                        }
                        let local = self.body.local_decls.push(decl);
                        self.name_map.insert(field.name.name.clone(), local);
                    }
                }
            }
            PatternBase::Constructor { args, .. } => {
                for arg in args {
                    self.register_pattern_locals(arg);
                }
            }
            PatternBase::Wildcard(_) | PatternBase::Literal(_) | PatternBase::Path(_) => {}
        }
    }

    /// 将 RHS place 赋值到 pattern 中的变量。
    fn assign_pattern(&mut self, pattern: &Pattern, rhs: Place, span: Span) {
        match &pattern.base {
            PatternBase::Path(path) if path.segments.len() == 1 => {
                if let Some(local) = self.lookup_local(&path.segments[0].name) {
                    self.emit_storage_live(local, span);
                    self.emit_assign(
                        Place::local(local),
                        Rvalue::Use(self.operand_from_place(rhs)),
                        span,
                    );
                }
            }
            // `(a, b) = rhs` — 逐元素投影提取。
            PatternBase::Tuple { elems, .. } => {
                for (i, elem) in elems.iter().enumerate() {
                    let field_place = rhs.project(ProjectionElem::TupleIndex(i as u32));
                    self.assign_pattern(elem, field_place, span);
                }
            }
            // `Point { x, y } = rhs` — 逐字段投影提取。
            PatternBase::Struct { fields, .. } => {
                for field in fields {
                    let field_place = rhs.project(ProjectionElem::Field(field.name.clone()));
                    if let Some(sub_pat) = &field.sub {
                        self.assign_pattern(sub_pat, field_place, span);
                    } else {
                        // 简写 `x` 等价于 `x: x` — 绑定到同名变量。
                        if let Some(local) = self.lookup_local(&field.name.name) {
                            self.emit_storage_live(local, span);
                            self.emit_assign(
                                Place::local(local),
                                Rvalue::Use(self.operand_from_place(field_place)),
                                span,
                            );
                        }
                    }
                }
            }
            // `Some(x) = rhs` — downcast 到变体，再提取 payload。
            PatternBase::Constructor { path, args, .. } => {
                // Resolve the variant index from DefMap.
                if let Some(def_map) = &self.def_map
                    && let Some(bs_resolve::PathResolution::Resolved(variant_def_id)) =
                        def_map.resolve_path_from(bs_resolve::Namespace::Value, path, self.module)
                    && let Some(variant_idx) = def_map.variant_idx(variant_def_id)
                {
                    // Find the enum's DefId.
                    let enum_def_id = def_map.get(variant_def_id).and_then(|d| {
                        if let bs_resolve::DefKind::EnumVariant { enum_id, .. } = &d.kind {
                            Some(*enum_id)
                        } else {
                            None
                        }
                    });
                    if let Some(enum_def_id) = enum_def_id {
                        let payload_place = rhs.project(ProjectionElem::Downcast {
                            enum_def_id,
                            variant_idx,
                        });
                        // Payload fields are uniform 8-byte slots after the tag;
                        // each arg is a tuple index into the downcast payload,
                        // including single-field variants (`Some(x)` → index 0).
                        for (i, arg) in args.iter().enumerate() {
                            let elem_place = payload_place
                                .clone()
                                .project(ProjectionElem::TupleIndex(i as u32));
                            self.assign_pattern(arg, elem_place, span);
                        }
                        return;
                    }
                }
                // Fallback: bind the whole rhs to the first sub-pattern.
                if let Some(first) = args.first() {
                    self.assign_pattern(first, rhs.clone(), span);
                }
            }
            PatternBase::Wildcard(_) | PatternBase::Literal(_) => {}
            PatternBase::Path(_) => {}
        }
    }

    /// Lowering 尾表达式 — 结果写入 RETURN_PLACE。
    /// 获取当前尾表达式的目标 place。
    fn current_tail_target(&self) -> Place {
        self.tail_target
            .last()
            .cloned()
            .unwrap_or(Place::local(RETURN_PLACE))
    }

    /// Lowering 尾表达式 — 结果写入当前 tail_target。
    fn lower_tail_expr(&mut self, expr: &Expr) {
        let target = self.current_tail_target();
        match expr {
            Expr::If(if_expr) => {
                self.lower_if_impl(if_expr, Some(target.local));
            }
            Expr::Match(match_expr) => {
                self.lower_match_impl(
                    &match_expr.scrutinee,
                    &match_expr.arms,
                    match_expr.span,
                    Some(target.local),
                );
            }
            Expr::Loop(body) => {
                self.lower_loop_impl(body, Some(target.local), body.span);
            }
            Expr::Block(block) => {
                self.tail_target.push(target);
                self.lower_block(block);
                self.tail_target.pop();
            }
            _ => {
                let place = self.lower_expr_to_place(expr);
                self.emit(
                    self.current_block,
                    Statement {
                        source_info: SourceInfo::new(expr_span(expr)),
                        kind: StatementKind::Assign(Box::new((
                            target,
                            Rvalue::Use(self.operand_from_place(place)),
                        ))),
                    },
                );
            }
        }
    }

    /// Lowering 表达式为 void — 丢弃结果。
    fn lower_expr_to_void(&mut self, expr: &Expr) {
        match expr {
            Expr::If(if_expr) => {
                self.lower_if_void(if_expr);
            }
            Expr::Match(match_expr) => {
                self.lower_match_void(&match_expr.scrutinee, &match_expr.arms, match_expr.span);
            }
            Expr::Loop(body) => {
                self.lower_loop_void(body, body.span);
            }
            Expr::Block(block) => {
                self.lower_block(block);
            }
            // 变量引用 — 生成一个 dummy read 以标记变量使用（NLL liveness 需要）。
            Expr::PathCall(pc) if pc.args.is_none() && pc.path.segments.len() == 1 => {
                let ident = &pc.path.segments[0];
                if let Some(local) = self.lookup_local(&ident.name) {
                    let temp = self.new_temp(ident.span);
                    self.emit_storage_live(temp, ident.span);
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::Use(Operand::Copy(Place::local(local))),
                        ident.span,
                    );
                }
            }
            _ => {
                // Void context: evaluate the expression for side effects,
                // discard the result. The temporary created by
                // lower_expr_to_place will be cleaned up by StorageDead.
                let _place = self.lower_expr_to_place(expr);
            }
        }
    }

    /// Lowering 表达式为 place — 结果存入临时变量。
    ///
    /// 这是核心 lowering 函数 — 把任意表达式拆解为 MIR 语句，
    /// 最终返回一个指向结果的 place。
    fn lower_expr_to_place(&mut self, expr: &Expr) -> Place {
        match expr {
            Expr::Literal(lit) => {
                let span = expr_span(expr);
                // f-string 需要 desugar 成字符串拼接。
                if let Literal::FStr { segments, .. } = lit {
                    let temp = self.new_temp(span);
                    self.emit_storage_live(temp, span);
                    let mut operands = Vec::new();
                    for seg in segments {
                        match seg {
                            bs_ast::literal::FStrSegment::Text(text) => {
                                operands.push(Operand::Constant(Literal::Str {
                                    value: text.clone(),
                                    span,
                                }));
                            }
                            bs_ast::literal::FStrSegment::Interp(expr) => {
                                let place = self.lower_expr_to_place(expr);
                                operands.push(self.operand_from_place(place));
                            }
                        }
                    }
                    self.emit_assign(Place::local(temp), Rvalue::StringConcat(operands), span);
                    return Place::local(temp);
                }
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::Use(Operand::Constant(lit.clone())),
                    span,
                );
                Place::local(temp)
            }
            Expr::Self_(_) => {
                // `self` — 查找名为 "self" 的 local。
                self.lookup_local("self")
                    .map(Place::local)
                    .unwrap_or_else(|| Place::local(RETURN_PLACE))
            }
            Expr::PathCall(pc) if pc.args.is_none() && pc.path.segments.len() == 1 => {
                // 变量引用 — 直接返回 place。
                let ident = &pc.path.segments[0];
                self.lookup_local(&ident.name)
                    .map(Place::local)
                    .unwrap_or_else(|| Place::local(RETURN_PLACE))
            }
            Expr::PathCall(pc) => {
                // 函数调用
                self.lower_call(pc, expr_span(expr))
            }
            Expr::Unary {
                op: UnaryOp::Borrow,
                operand,
                ..
            } => {
                // `&expr` — 创建共享借用。
                let place = self.lower_expr_to_place(operand);
                let temp = self.new_temp(expr_span(expr));
                self.emit_storage_live(temp, expr_span(expr));
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::Ref(BorrowKind::Shared, place),
                    expr_span(expr),
                );
                Place::local(temp)
            }
            Expr::Unary {
                op: UnaryOp::BorrowMut,
                operand,
                ..
            } => {
                // `&mut expr` — 创建可变借用。
                let place = self.lower_expr_to_place(operand);
                let temp = self.new_temp(expr_span(expr));
                self.emit_storage_live(temp, expr_span(expr));
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::Ref(BorrowKind::Mutable, place),
                    expr_span(expr),
                );
                Place::local(temp)
            }
            Expr::Unary {
                op: UnaryOp::Deref,
                operand,
                ..
            } => {
                // `*expr` — 解引用。
                let place = self.lower_expr_to_place(operand);
                place.project(ProjectionElem::Deref)
            }
            Expr::Unary {
                op: UnaryOp::Not | UnaryOp::Neg,
                operand,
                ..
            } => {
                // `!expr` / `-expr`
                let operand_place = self.lower_expr_to_place(operand);
                let operand = self.operand_from_place(operand_place);
                let temp = self.new_temp(expr_span(expr));
                self.emit_storage_live(temp, expr_span(expr));
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::UnaryOp(
                        if matches!(
                            expr,
                            Expr::Unary {
                                op: UnaryOp::Not,
                                ..
                            }
                        ) {
                            UnaryOp::Not
                        } else {
                            UnaryOp::Neg
                        },
                        operand,
                    ),
                    expr_span(expr),
                );
                Place::local(temp)
            }
            Expr::Binary {
                left, right, op, ..
            } => {
                let span = expr_span(expr);
                // 短路操作符需要控制流。
                if matches!(op, BinaryOp::Or | BinaryOp::And) {
                    let temp = self.new_temp(span);
                    self.emit_storage_live(temp, span);
                    self.lower_short_circuit(*op, left, right, temp, span);
                    return Place::local(temp);
                }
                // `a + b` — 二元运算。
                let left_place = self.lower_expr_to_place(left);
                let right_place = self.lower_expr_to_place(right);
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::BinaryOp(
                        *op,
                        Box::new((
                            self.operand_from_place(left_place),
                            self.operand_from_place(right_place),
                        )),
                    ),
                    span,
                );
                Place::local(temp)
            }
            Expr::Assign {
                target, op, value, ..
            } => {
                // `target op= value` — 赋值。
                self.lower_assign(target, *op, value, expr_span(expr))
            }
            Expr::Cast {
                operand, target, ..
            } => {
                // `expr as Ty` — 类型转换。
                let operand_place = self.lower_expr_to_place(operand);
                let span = expr_span(expr);
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                // 优先用 TypeMap 的类型；如果没有，从 target TypeBase 解析。
                let ty = if !matches!(self.body.local_decls[temp].ty, Ty::Error) {
                    self.body.local_decls[temp].ty.clone()
                } else if let Some(def_map) = &self.def_map {
                    bs_types::ty::type_base_to_ty_in(target, def_map, self.module, None, &[])
                } else {
                    Ty::Error
                };
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::Cast(self.operand_from_place(operand_place), ty),
                    span,
                );
                Place::local(temp)
            }
            Expr::Range {
                start,
                end,
                inclusive,
                span,
            } => {
                // Range 表达式 — lower 成对应的 Range struct 值。
                //   a..b    → Range { start: a, end: b }
                //   a..=b   → RangeInclusive { start: a, end: b }
                //   a..     → RangeFrom { start: a }
                //   ..b     → RangeTo { end: b }
                //   ..=b    → RangeToInclusive { end: b }
                //   ..      → RangeFull {}
                let span = *span;
                let (struct_name, fields) = match (start, end, *inclusive) {
                    (Some(s), Some(e), false) => {
                        let sp = self.lower_expr_to_place(s);
                        let ep = self.lower_expr_to_place(e);
                        (
                            "Range",
                            vec![
                                (Ident::new("start", span), self.operand_from_place(sp)),
                                (Ident::new("end", span), self.operand_from_place(ep)),
                            ],
                        )
                    }
                    (Some(s), Some(e), true) => {
                        let sp = self.lower_expr_to_place(s);
                        let ep = self.lower_expr_to_place(e);
                        (
                            "RangeInclusive",
                            vec![
                                (Ident::new("start", span), self.operand_from_place(sp)),
                                (Ident::new("end", span), self.operand_from_place(ep)),
                            ],
                        )
                    }
                    (Some(s), None, _) => {
                        let sp = self.lower_expr_to_place(s);
                        (
                            "RangeFrom",
                            vec![(Ident::new("start", span), self.operand_from_place(sp))],
                        )
                    }
                    (None, Some(e), false) => {
                        let ep = self.lower_expr_to_place(e);
                        (
                            "RangeTo",
                            vec![(Ident::new("end", span), self.operand_from_place(ep))],
                        )
                    }
                    (None, Some(e), true) => {
                        let ep = self.lower_expr_to_place(e);
                        (
                            "RangeToInclusive",
                            vec![(Ident::new("end", span), self.operand_from_place(ep))],
                        )
                    }
                    (None, None, _) => ("RangeFull", vec![]),
                };

                // 解析 struct 的 DefId。
                let def_id = self
                    .def_map
                    .as_ref()
                    .and_then(|dm| {
                        dm.resolve_path_from(
                            bs_resolve::Namespace::Type,
                            &bs_ast::ident::Path::single(struct_name, span),
                            self.module,
                        )
                        .map(|r| match r {
                            bs_resolve::PathResolution::Resolved(id) => id,
                        })
                    })
                    .unwrap_or(DefId(0));

                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                self.emit_assign(Place::local(temp), Rvalue::StructLit(def_id, fields), span);
                Place::local(temp)
            }
            Expr::Postfix { operand, ops, .. } => {
                // 链式后缀操作 — 逐个处理。
                let mut place = self.lower_expr_to_place(operand);
                for op in ops {
                    place = self.lower_postfix_op(place, op, expr_span(expr));
                }
                place
            }
            Expr::Paren(p) => match &**p {
                bs_ast::expr::ParenExpr::Group { inner, .. } => self.lower_expr_to_place(inner),
                bs_ast::expr::ParenExpr::Tuple { elems, .. } => {
                    // 元组构造
                    let elem_places: Vec<Place> =
                        elems.iter().map(|e| self.lower_expr_to_place(e)).collect();
                    let temp = self.new_temp(expr_span(expr));
                    self.emit_storage_live(temp, expr_span(expr));
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::Aggregate(
                            AggregateKind::Tuple,
                            elem_places
                                .iter()
                                .map(|p| self.operand_from_place(p.clone()))
                                .collect(),
                        ),
                        expr_span(expr),
                    );
                    Place::local(temp)
                }
                bs_ast::expr::ParenExpr::Unit(_) => {
                    // `()` — unit 值，lowering 为空元组
                    let temp = self.new_temp(expr_span(expr));
                    self.emit_storage_live(temp, expr_span(expr));
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::Aggregate(AggregateKind::Tuple, Vec::new()),
                        expr_span(expr),
                    );
                    Place::local(temp)
                }
            },
            Expr::CollectionLit(cl) => {
                // 集合字面量
                let elem_places: Vec<Place> = cl
                    .args
                    .iter()
                    .map(|e| self.lower_expr_to_place(e))
                    .collect();
                let temp = self.new_temp(expr_span(expr));
                self.emit_storage_live(temp, expr_span(expr));
                let kind = match cl.kind {
                    bs_ast::expr::CollectionKind::Vec => AggregateKind::Vec,
                    bs_ast::expr::CollectionKind::Map => AggregateKind::Map,
                    bs_ast::expr::CollectionKind::Format => AggregateKind::Tuple,
                };
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::Aggregate(
                        kind,
                        elem_places
                            .iter()
                            .map(|p| self.operand_from_place(p.clone()))
                            .collect(),
                    ),
                    expr_span(expr),
                );
                Place::local(temp)
            }
            Expr::StructLit(sl) => {
                // 结构体字面量 `Type { field: val, ... }`
                let field_places: Vec<(Ident, Place)> = sl
                    .fields
                    .iter()
                    .map(|f| {
                        let place = self.lower_expr_to_place(&f.value);
                        (f.name.clone(), place)
                    })
                    .collect();
                let span = expr_span(expr);
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);

                // 命名变体字面量 `Shape::Line { x, y }` —— 展开成 enum aggregate。
                // payload 操作数按变体声明的字段顺序排列。
                //
                // 只有**命名字段变体**用花括号语法;tuple 变体 `Srgba(Srgba)` 用
                // 调用语法 `Srgba(x)`。所以当路径既解析到一个变体、又能解析到一个
                // 同名 struct 时(如 `struct Srgba` 与 `Color::Srgba` 变体同名),
                // 花括号字面量 `Srgba { .. }` 必须是 struct 字面量,除非该变体本身
                // 是命名字段变体。
                if let Some(variant_idx) = self.resolve_variant_idx(&sl.path)
                    && self.variant_path_is_named(&sl.path)
                {
                    let ordered = self.order_named_variant_payload(&sl.path, &field_places);
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::Aggregate(AggregateKind::Enum { variant_idx }, ordered),
                        span,
                    );
                    return Place::local(temp);
                }

                // 解析 struct 的 DefId。
                let def_id = self
                    .def_map
                    .as_ref()
                    .and_then(|dm| {
                        dm.resolve_path_from(bs_resolve::Namespace::Type, &sl.path, self.module)
                            .map(|r| match r {
                                bs_resolve::PathResolution::Resolved(id) => id,
                            })
                    })
                    .unwrap_or(DefId(0));
                self.emit_assign(
                    Place::local(temp),
                    Rvalue::StructLit(
                        def_id,
                        field_places
                            .iter()
                            .map(|(name, p)| (name.clone(), self.operand_from_place(p.clone())))
                            .collect(),
                    ),
                    span,
                );
                Place::local(temp)
            }
            Expr::If(if_expr) => {
                // if 表达式 — 结果存入临时变量。
                self.lower_if_expr(if_expr)
            }
            Expr::Match(match_expr) => {
                // match 表达式 — 结果存入临时变量。
                self.lower_match_expr(&match_expr.scrutinee, &match_expr.arms, match_expr.span)
            }
            Expr::Loop(body) => {
                // loop 表达式 — 结果存入临时变量。
                self.lower_loop_expr(body, expr_span(expr))
            }
            Expr::Block(block) => {
                // 块表达式 — lowering 内部语句，tail 存入临时变量。
                self.lower_block_expr(block)
            }
        }
    }

    /// If `place` is a query/message row and `field` names one of its fields
    /// (by name, or by position `"0"`/`"1"`/… for tuple-struct rows), emit a
    /// `QueryRowField` producing that field's `HostRef`. Returns the temp place,
    /// or `None` if `place` isn't a row / `field` isn't a row field.
    fn lower_query_row_field(&mut self, place: &Place, field: &str, span: Span) -> Option<Place> {
        let field_idx = self.query_row_field_index(place, field)?;
        let field_ty = self.query_row_field_ty(place, field);
        let cursor = self.operand_from_place(place.clone());
        let temp = self.new_temp(span);
        if let Some(ty) = field_ty {
            self.body.local_decls[temp].ty = ty;
        }
        // The temp holds a component `HostRef`, so field access on it (`.value`)
        // must use host reflect opcodes.
        self.body.local_decls[temp].host_backed = true;
        self.emit_storage_live(temp, span);
        self.emit_assign(
            Place::local(temp),
            Rvalue::QueryRowField {
                cursor,
                field: field_idx,
            },
            span,
        );
        Some(Place::local(temp))
    }

    /// Lowering 后缀操作。
    fn lower_postfix_op(&mut self, place: Place, op: &PostfixOp, span: Span) -> Place {
        match op {
            PostfixOp::Field(name) => {
                // Row field access on a query cursor (`p.hp`): resolve the
                // field's declaration index and project the row via a
                // `QueryRowField` rvalue producing that component's HostRef.
                if let Some(row) = self.lower_query_row_field(&place, &name.name, span) {
                    return row;
                }
                place.project(ProjectionElem::Field(name.clone()))
            }
            PostfixOp::TupleIndex(idx) => {
                // A tuple index on a query/message row (`m.0`) addresses the row
                // field recorded under that position's name ("0", "1", …) — same
                // path as a named row field, not a linear-memory tuple projection.
                if let Some(row) = self.lower_query_row_field(&place, &idx.to_string(), span) {
                    return row;
                }
                place.project(ProjectionElem::TupleIndex(*idx))
            }
            PostfixOp::Index(idx_expr) => {
                // `place[idx]` — lowering idx 到临时变量，然后创建 Index projection。
                let idx_place = self.lower_expr_to_place(idx_expr);
                place.project(ProjectionElem::Index(idx_place.local))
            }
            PostfixOp::MethodCall { name, args, .. } => {
                // Deferred commands on a `Commands` value:
                // - `cmds.spawn(component)` → `CmdSpawn` (returns a handle)
                // - `cmds.entity(e)` → `CmdEntity` (returns a handle)
                if self.place_is_commands(&place) {
                    if name.name == "spawn"
                        && args.len() == 1
                        && let Some(component_def) = self.expr_type_def_id(&args[0])
                    {
                        let set_fields = Self::rest_default_set_fields(&args[0]);
                        let comp_place = self.lower_expr_to_place(&args[0]);
                        let component = self.operand_from_place(comp_place);
                        return self.emit_handle_rvalue(
                            Rvalue::CmdSpawn {
                                component_def,
                                component,
                                set_fields,
                            },
                            span,
                        );
                    }
                    if name.name == "entity" && args.len() == 1 {
                        let e_place = self.lower_expr_to_place(&args[0]);
                        let entity = self.operand_from_place(e_place);
                        return self.emit_handle_rvalue(Rvalue::CmdEntity { entity }, span);
                    }
                }
                // Deferred commands on an `EntityCommands` handle:
                // - `ec.insert(component)` → `CmdInsert` (returns the handle)
                // - `ec.despawn()` → `CmdDespawn` (unit)
                if self.place_is_entity_commands(&place) {
                    let handle = self.operand_from_place(place.clone());
                    if name.name == "insert"
                        && args.len() == 1
                        && let Some(component_def) = self.expr_type_def_id(&args[0])
                    {
                        let set_fields = Self::rest_default_set_fields(&args[0]);
                        let comp_place = self.lower_expr_to_place(&args[0]);
                        let component = self.operand_from_place(comp_place);
                        return self.emit_handle_rvalue(
                            Rvalue::CmdInsert {
                                handle,
                                component_def,
                                component,
                                set_fields,
                            },
                            span,
                        );
                    }
                    if name.name == "despawn" && args.is_empty() {
                        let temp = self.new_temp(span);
                        self.emit_storage_live(temp, span);
                        self.emit_assign(Place::local(temp), Rvalue::CmdDespawn { handle }, span);
                        return Place::local(temp);
                    }
                }
                // Message send: `writer.write(msg)` on a `#[message]`-typed
                // writer binding lowers to a `MsgWrite`, not a method call.
                if name.name == "write"
                    && args.len() == 1
                    && self.place_is_message(&place)
                    && let Some(message_def) = self.place_type_def_id(&place)
                {
                    let val_place = self.lower_expr_to_place(&args[0]);
                    let value = self.operand_from_place(val_place);
                    let temp = self.new_temp(span);
                    self.emit_storage_live(temp, span);
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::MsgWrite { message_def, value },
                        span,
                    );
                    return Place::local(temp);
                }
                // Cross-entity random access: `query.get(entity)` on a query-row
                // binding lowers to a `QueryGet` producing an `Option` row-view,
                // not a method call.
                if (name.name == "get" || name.name == "get_mut")
                    && args.len() == 1
                    && let Some(query_idx) = self.query_row_local_query_idx(&place)
                {
                    let row_ty = self.body.local_decls[place.local].ty.clone();
                    let entity_place = self.lower_expr_to_place(&args[0]);
                    let entity = self.operand_from_place(entity_place);
                    let temp = self.new_temp(span);
                    // The result is `Option<row>`: an enum in linear memory whose
                    // Some-payload is the target row's cursor handle. Use the
                    // `Named { Option, [row] }` form so the enum machinery (tag
                    // read, downcast) recognizes it.
                    self.body.local_decls[temp].ty = self.option_ty(row_ty);
                    self.emit_storage_live(temp, span);
                    self.emit_assign(
                        Place::local(temp),
                        Rvalue::QueryGet { query_idx, entity },
                        span,
                    );
                    return Place::local(temp);
                }
                // 方法调用 `receiver.name(args)` — lowering 为 Call terminator。
                // 先从 receiver place 提取类型 DefId（place 会被 move 进 operands）。
                let type_def_id = self.place_type_def_id(&place).unwrap_or(DefId(0));
                // receiver 作为第一个参数。
                let mut operands = vec![self.operand_from_place(place)];
                // `AssetServer::load(path)` keeps its path arg as a direct
                // operand (not lowered to a temp), so codegen sees the string
                // literal and materializes it into linear memory via `StringNew`
                // (a temp would only hold the string's const index).
                let is_asset_load = name.name == "load"
                    && self
                        .def_map
                        .as_ref()
                        .and_then(|dm| dm.get(type_def_id))
                        .is_some_and(|d| d.name == "AssetServer");
                for arg in args {
                    if is_asset_load && let Some(op) = self.direct_operand(arg) {
                        operands.push(op);
                        continue;
                    }
                    let arg_place = self.lower_expr_to_place(arg);
                    operands.push(self.operand_from_place(arg_place));
                }
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);

                let next_block = self.new_block();
                self.set_terminator(
                    self.current_block,
                    Terminator {
                        source_info: SourceInfo::new(span),
                        kind: TerminatorKind::Call {
                            func: Operand::Method {
                                type_def_id,
                                method_name: name.clone(),
                            },
                            args: operands,
                            destination: Place::local(temp),
                            target: Some(next_block),
                        },
                    },
                );
                self.current_block = next_block;
                Place::local(temp)
            }
            PostfixOp::Call(args) => {
                // 函数调用 `func(args)`
                let mut operands = Vec::new();
                for arg in args {
                    let arg_place = self.lower_expr_to_place(arg);
                    operands.push(self.operand_from_place(arg_place));
                }
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                let next_block = self.new_block();
                self.set_terminator(
                    self.current_block,
                    Terminator {
                        source_info: SourceInfo::new(span),
                        kind: TerminatorKind::Call {
                            func: self.operand_from_place(place),
                            args: operands,
                            destination: Place::local(temp),
                            target: Some(next_block),
                        },
                    },
                );
                self.current_block = next_block;
                Place::local(temp)
            }
        }
    }

    /// 短路求值 `a && b` / `a || b`。
    ///
    /// `a && b`:
    ///   eval a → if false, result=false, goto join; if true, eval b → result=b, goto join
    /// `a || b`:
    ///   eval a → if true, result=true, goto join; if false, eval b → result=b, goto join
    fn lower_short_circuit(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        result: Local,
        span: Span,
    ) {
        let left_place = self.lower_expr_to_place(left);
        let eval_right = self.new_block();
        let short_block = self.new_block();
        let join_block = self.new_block();

        let (short_value, short_target, long_target) = match op {
            // a && b: a==false → result=false, goto join; a==true → eval b
            BinaryOp::And => (
                Operand::Constant(Literal::Bool { value: false, span }),
                short_block,
                eval_right,
            ),
            // a || b: a==true → result=true, goto join; a==false → eval b
            BinaryOp::Or => (
                Operand::Constant(Literal::Bool { value: true, span }),
                short_block,
                eval_right,
            ),
            _ => unreachable!("lower_short_circuit only for And/Or"),
        };

        // 当前块: switch on left
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::SwitchInt {
                    discr: self.operand_from_place(left_place),
                    targets: vec![(1, long_target)],
                    otherwise: short_target,
                },
            },
        );

        // short_block: result = short_value, goto join
        self.current_block = short_block;
        self.emit_assign(Place::local(result), Rvalue::Use(short_value), span);
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: join_block },
            },
        );

        // eval_right: result = right, goto join
        self.current_block = eval_right;
        let right_place = self.lower_expr_to_place(right);
        self.emit_assign(
            Place::local(result),
            Rvalue::Use(self.operand_from_place(right_place)),
            span,
        );
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: join_block },
            },
        );

        // join
        self.current_block = join_block;
    }

    /// Lowering 赋值表达式。
    fn lower_assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span) -> Place {
        let target_place = self.lower_expr_to_place(target);
        match op {
            AssignOp::Assign => {
                // Assigning an enum variant literal into a host-backed enum
                // place (`p.u.state = State::Running`, `p.a.dmg = Damage::Flat(x)`)
                // must reach `mir_to_vm`'s host-enum rewrite, which fires on
                // `Aggregate(Enum)` assigned directly to a host place. Building
                // the enum in a temp first would hide it behind a `Use`, so emit
                // the aggregate (with any payload operands) straight into the
                // target place.
                if self.target_is_host_backed(&target_place)
                    && let Some((variant_idx, operands)) = self.enum_variant_literal_operands(value)
                {
                    self.emit_assign(
                        target_place.clone(),
                        Rvalue::Aggregate(AggregateKind::Enum { variant_idx }, operands),
                        span,
                    );
                    return target_place;
                }
                let value_place = self.lower_expr_to_place(value);
                self.emit_assign(
                    target_place.clone(),
                    Rvalue::Use(self.operand_from_place(value_place)),
                    span,
                );
                target_place
            }
            _ => {
                // 复合赋值 `a += b` → `a = a + b`
                let value_place = self.lower_expr_to_place(value);
                let bin_op = match op {
                    AssignOp::AddAssign => bs_ast::expr::BinaryOp::Add,
                    AssignOp::SubAssign => bs_ast::expr::BinaryOp::Sub,
                    AssignOp::MulAssign => bs_ast::expr::BinaryOp::Mul,
                    AssignOp::DivAssign => bs_ast::expr::BinaryOp::Div,
                    AssignOp::RemAssign => bs_ast::expr::BinaryOp::Rem,
                    AssignOp::Assign => unreachable!(),
                };
                self.emit_assign(
                    target_place.clone(),
                    Rvalue::BinaryOp(
                        bin_op,
                        Box::new((
                            self.operand_from_place(target_place.clone()),
                            self.operand_from_place(value_place),
                        )),
                    ),
                    span,
                );
                target_place
            }
        }
    }

    /// Lowering if 表达式（结果存入临时变量）。
    fn lower_if_expr(&mut self, if_expr: &bs_ast::expr::IfExpr) -> Place {
        let result_temp = self.new_temp(if_expr.span);
        self.emit_storage_live(result_temp, if_expr.span);
        self.lower_if_impl(if_expr, Some(result_temp));
        Place::local(result_temp)
    }

    /// Lowering if 为 void。
    fn lower_if_void(&mut self, if_expr: &bs_ast::expr::IfExpr) {
        self.lower_if_impl(if_expr, None);
    }

    /// Lowering if 的核心实现。
    ///
    /// `result_place = if cond { then } else { else_ }`
    /// 如果 `result_place` 为 `None`，则结果丢弃。
    fn lower_if_impl(&mut self, if_expr: &bs_ast::expr::IfExpr, result_place: Option<Local>) {
        // Lowering 条件到临时变量。
        let cond_place = match &if_expr.cond {
            IfCond::Bool(e) => self.lower_expr_to_place(e),
            IfCond::Let { value, .. } => self.lower_expr_to_place(value),
        };
        let cond_span = if_expr.span;

        let then_block = self.new_block();
        let else_block = self.new_block();
        let join_block = self.new_block();

        // The discriminant to match on. A plain `if cond` matches bool-true (1).
        // An `if let Ctor(..) = value` matches the constructor's variant index
        // (the `SwitchInt` codegen reads the enum tag via `EnumGetVariant`).
        let mut match_value: u128 = 1;
        if let IfCond::Let { pattern, .. } = &if_expr.cond
            && let PatternBase::Constructor { path, .. } = &pattern.base
            && let Some(idx) = self.resolve_variant_idx(path)
        {
            match_value = idx as u128;
        }

        // 当前块: SwitchInt
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(cond_span),
                kind: TerminatorKind::SwitchInt {
                    discr: self.operand_from_place(cond_place.clone()),
                    targets: vec![(match_value, then_block)],
                    otherwise: else_block,
                },
            },
        );

        // Push result_place 到 tail_target 栈，让 then/else 内部的
        // lower_tail_expr 写到正确位置。
        if let Some(rp) = result_place {
            self.tail_target.push(Place::local(rp));
        }

        // then block
        self.current_block = then_block;
        // if let pattern 绑定 — 注册变量并从 scrutinee 提取 payload。
        if let IfCond::Let { pattern, .. } = &if_expr.cond {
            self.register_pattern_locals(pattern);
            // 对 Constructor pattern，用 Downcast 提取 payload。
            if let PatternBase::Constructor { path, args, .. } = &pattern.base
                && let Some(idx) = self.resolve_variant_idx(path)
            {
                let enum_def_id = self
                    .def_map
                    .as_ref()
                    .and_then(|dm| {
                        dm.get(
                            dm.resolve_path_from(bs_resolve::Namespace::Value, path, self.module)
                                .map(|r| {
                                    let bs_resolve::PathResolution::Resolved(id) = r;
                                    id
                                })?,
                        )
                        .and_then(|d| {
                            if let bs_resolve::DefKind::EnumVariant { enum_id, .. } = &d.kind {
                                Some(*enum_id)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or(DefId(0));
                let payload_place = cond_place.clone().project(ProjectionElem::Downcast {
                    enum_def_id,
                    variant_idx: idx,
                });
                for (i, arg) in args.iter().enumerate() {
                    let elem_place = payload_place
                        .clone()
                        .project(ProjectionElem::TupleIndex(i as u32));
                    self.assign_pattern(arg, elem_place, if_expr.span);
                }
            }
        }
        self.lower_block(&if_expr.then);
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(if_expr.span),
                kind: TerminatorKind::Goto { target: join_block },
            },
        );

        // else block
        self.current_block = else_block;
        if let Some(else_branch) = &if_expr.else_ {
            use bs_ast::expr::ElseBranch;
            match &**else_branch {
                ElseBranch::Block(b) => self.lower_block(b),
                ElseBranch::If(inner) => {
                    self.lower_if_impl(inner, result_place);
                }
            }
        }

        if result_place.is_some() {
            self.tail_target.pop();
        }

        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(if_expr.span),
                kind: TerminatorKind::Goto { target: join_block },
            },
        );

        // join block
        self.current_block = join_block;
    }

    /// Lowering while 循环。
    fn lower_while(&mut self, cond: &Expr, body: &Block, span: Span) {
        let header = self.new_block();
        let body_block = self.new_block();
        let exit_block = self.new_block();

        // 当前块 → header
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        // header: 求值条件，分支
        self.current_block = header;
        let cond_place = self.lower_expr_to_place(cond);
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(expr_span(cond)),
                kind: TerminatorKind::SwitchInt {
                    discr: self.operand_from_place(cond_place),
                    targets: vec![(1, body_block)],
                    otherwise: exit_block,
                },
            },
        );

        // body
        self.current_block = body_block;
        self.loop_stack.push(LoopScope {
            continue_target: header,
            break_target: exit_block,
            result_place: None,
        });
        self.lower_block(body);
        self.loop_stack.pop();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        // exit
        self.current_block = exit_block;
    }

    /// Lower `for p in query` into the query-cursor protocol:
    /// ```text
    ///   cursor = QueryIter { query_idx }
    /// header:
    ///   has = QueryNext(cursor)
    ///   switch has { 1 => body, else => exit }
    /// body:
    ///   p = cursor            // the row-view binding; p.field → QueryRowField
    ///   <body>
    ///   goto header
    /// exit:
    /// ```
    /// The row's `HostRef`s are dropped by `QueryNext` (borrow scope = one row).
    fn lower_query_for(&mut self, pattern: &Pattern, iterable: &Expr, body: &Block, span: Span) {
        let query_idx = self.query_idx_of(iterable);
        let row_ty = self
            .type_map
            .as_ref()
            .and_then(|tm| tm.get(expr_span(iterable)).cloned())
            .unwrap_or(Ty::Error);

        // cursor = QueryIter { query_idx }
        let cursor = self.new_temp(span);
        self.body.local_decls[cursor].ty = Ty::Unit; // cursor handle is opaque
        self.emit_storage_live(cursor, span);
        self.emit_assign(Place::local(cursor), Rvalue::QueryIter { query_idx }, span);

        let header = self.new_block();
        let body_block = self.new_block();
        let exit_block = self.new_block();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        // header: has = QueryNext(cursor); switch
        self.current_block = header;
        let has_temp = self.new_temp(span);
        self.body.local_decls[has_temp].ty = self.bool_ty();
        self.emit_storage_live(has_temp, span);
        self.emit_assign(
            Place::local(has_temp),
            Rvalue::QueryNext(self.operand_from_place(Place::local(cursor))),
            span,
        );
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::SwitchInt {
                    discr: self.operand_from_place(Place::local(has_temp)),
                    targets: vec![(1, body_block)],
                    otherwise: exit_block,
                },
            },
        );

        // body: bind `p` = cursor (as the row view), run body, loop back.
        self.current_block = body_block;
        if let PatternBase::Path(path) = &pattern.base
            && path.segments.len() == 1
        {
            let name = &path.segments[0].name;
            let local = self.lookup_local(name).unwrap_or_else(|| {
                let decl = LocalDecl::user(name.clone(), pattern.mutable, span);
                let l = self.body.local_decls.push(decl);
                self.name_map.insert(name.clone(), l);
                l
            });
            // The binding is a row view over the cursor.
            self.body.local_decls[local].ty = row_ty;
            self.emit_storage_live(local, span);
            self.emit_assign(
                Place::local(local),
                Rvalue::Use(self.operand_from_place(Place::local(cursor))),
                span,
            );
        }
        self.loop_stack.push(LoopScope {
            continue_target: header,
            break_target: exit_block,
            result_place: None,
        });
        self.lower_block(body);
        self.loop_stack.pop();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        self.current_block = exit_block;
    }

    /// The `Option<inner>` type in `Named { Option, [inner] }` form, so it flows
    /// through the enum machinery. Falls back to `Ty::Option` if `Option` isn't
    /// resolvable (shouldn't happen — it's a builtin).
    fn option_ty(&self, inner: Ty) -> Ty {
        match self
            .def_map
            .as_ref()
            .and_then(|dm| dm.lookup(bs_resolve::Namespace::Type, "Option"))
        {
            Some(def_id) => Ty::Named {
                def_id,
                args: vec![inner],
            },
            None => Ty::Option(Box::new(inner)),
        }
    }

    /// Emit an rvalue whose result is an `EntityCommands` handle into a fresh
    /// temp typed `EntityCommands`, returning the temp place.
    fn emit_handle_rvalue(&mut self, rvalue: Rvalue, span: Span) -> Place {
        let temp = self.new_temp(span);
        if let Some(dm) = self.def_map.as_ref()
            && let Some(def_id) = dm.lookup(bs_resolve::Namespace::Type, "EntityCommands")
        {
            self.body.local_decls[temp].ty = Ty::named(def_id);
        }
        self.emit_storage_live(temp, span);
        self.emit_assign(Place::local(temp), rvalue, span);
        Place::local(temp)
    }

    /// Whether `place`'s type is the builtin `EntityCommands` handle.
    fn place_is_entity_commands(&self, place: &Place) -> bool {
        let Ty::Named { def_id, .. } = &self.body.local_decls[place.local].ty else {
            return false;
        };
        self.def_map
            .as_ref()
            .and_then(|dm| dm.get(*def_id))
            .is_some_and(|d| d.name == "EntityCommands")
    }

    /// Whether `place`'s type is a `#[message]` struct (a writer binding).
    fn place_is_message(&self, place: &Place) -> bool {
        let Ty::Named { def_id, .. } = &self.body.local_decls[place.local].ty else {
            return false;
        };
        self.def_map
            .as_ref()
            .and_then(|dm| dm.get(*def_id))
            .is_some_and(|d| {
                matches!(
                    d.kind,
                    bs_resolve::DefKind::Struct(bs_resolve::StructKind::Message)
                )
            })
    }

    /// A literal expression as a direct constant operand, so it isn't lowered
    /// into a temp (used for `AssetServer::load`'s path, which codegen must see
    /// as a literal to materialize into linear memory).
    fn direct_operand(&self, expr: &Expr) -> Option<Operand> {
        match expr {
            Expr::Literal(lit) => Some(Operand::Constant(lit.clone())),
            _ => None,
        }
    }

    /// Whether `place`'s type is the builtin `Commands`.
    fn place_is_commands(&self, place: &Place) -> bool {
        let Ty::Named { def_id, .. } = &self.body.local_decls[place.local].ty else {
            return false;
        };
        self.def_map
            .as_ref()
            .and_then(|dm| dm.get(*def_id))
            .is_some_and(|d| d.name == "Commands")
    }

    /// The named-type `DefId` of an expression's type (via the type map).
    fn expr_type_def_id(&self, expr: &Expr) -> Option<DefId> {
        let tm = self.type_map.as_ref()?;
        match tm.get(expr_span(expr))? {
            Ty::Named { def_id, .. } => Some(*def_id),
            _ => None,
        }
    }

    /// If `expr` is a struct literal ending in `..default()`, the names of the
    /// fields it *does* set (so the host applies only those onto the default).
    /// `None` for a full literal — every field is present.
    fn rest_default_set_fields(expr: &Expr) -> Option<Vec<String>> {
        match expr {
            Expr::StructLit(sl) if sl.rest_default => {
                Some(sl.fields.iter().map(|f| f.name.name.clone()).collect())
            }
            _ => None,
        }
    }

    /// If `place` is a bare query-row binding local, return its `query_idx`
    /// (for `query.get(entity)` random access). Only bare bindings (the query
    /// param itself, no projection) are random-accessible.
    fn query_row_local_query_idx(&self, place: &Place) -> Option<u16> {
        if !place.projection.is_empty() {
            return None;
        }
        if !matches!(self.body.local_decls[place.local].ty, Ty::QueryRow(_)) {
            return None;
        }
        let name = &self.body.local_decls[place.local].name;
        self.query_indices.get(name).copied()
    }

    /// The `query_idx` for a query iterable (`for p in <query>`): the query
    /// binding's ordinal among query params, resolved through `query_indices`.
    /// Falls back to 0 if the iterable isn't a recognized bare query binding.
    fn query_idx_of(&self, iterable: &Expr) -> u16 {
        self.iterable_binding_name(iterable)
            .and_then(|name| self.query_indices.get(name).copied())
            .unwrap_or(0)
    }

    /// The single-segment binding name of a bare-path iterable (`for p in q` →
    /// `"q"`), or `None` if the iterable isn't a plain path reference.
    fn iterable_binding_name<'a>(&self, iterable: &'a Expr) -> Option<&'a str> {
        let Expr::PathCall(call) = iterable else {
            return None;
        };
        if call.args.is_some() || call.path.segments.len() != 1 {
            return None;
        }
        Some(&call.path.segments[0].name)
    }

    /// The `bool` type, for synthesized condition temps.
    fn bool_ty(&self) -> Ty {
        self.def_map
            .as_ref()
            .and_then(|dm| {
                dm.resolve_path_from(
                    bs_resolve::Namespace::Type,
                    &bs_ast::ident::Path::single("bool", bs_ast::span::Span::zero()),
                    self.module,
                )
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => Ty::named(id),
                })
            })
            .unwrap_or(Ty::Error)
    }

    /// Whether the for-loop iterable is a query binding (a `QueryRow` type).
    fn iterable_is_query_row(&self, iterable: &Expr) -> bool {
        let Some(tm) = &self.type_map else {
            return false;
        };
        matches!(tm.get(expr_span(iterable)), Some(Ty::QueryRow(_)))
    }

    /// If `place`'s local is a query-row cursor, return `field`'s declaration
    /// index within the row (the index `QueryRowField` uses).
    fn query_row_field_index(&self, place: &Place, field: &str) -> Option<u16> {
        if !place.projection.is_empty() {
            return None;
        }
        let Ty::QueryRow(fields) = &self.body.local_decls[place.local].ty else {
            return None;
        };
        fields
            .iter()
            .position(|(n, _)| n == field)
            .map(|i| i as u16)
    }

    /// The type of a query-row field (`&T` / `&mut T` / `Option<&T>` / `Entity`).
    fn query_row_field_ty(&self, place: &Place, field: &str) -> Option<Ty> {
        let Ty::QueryRow(fields) = &self.body.local_decls[place.local].ty else {
            return None;
        };
        fields
            .iter()
            .find(|(n, _)| n == field)
            .map(|(_, ty)| ty.clone())
    }

    /// Lowering for 循环 — `for pat in iterable { body }`。
    ///
    /// 使用迭代器协议：
    /// 1. `iter = iterable.into_iter()`
    /// 2. 循环：`opt = iter.next()`
    /// 3. `switch opt` — Some → body, None → exit
    /// 4. body 中从 opt 提取值绑定到 pattern
    fn lower_for(&mut self, pattern: &Pattern, iterable: &Expr, body: &Block, span: Span) {
        // Query iteration (`for p in query`) lowers to World-side query
        // iteration (a `query_iter`/`query_next` host protocol producing a
        // per-row HostRef). That runtime doesn't exist yet — fail loudly rather
        // than mis-desugar to `into_iter()`/`next()` (queries have no such
        // methods, which would produce untyped MIR).
        if self.iterable_is_query_row(iterable) {
            self.lower_query_for(pattern, iterable, body, span);
            return;
        }
        // 1. Lowering iterable，然后调用 into_iter() 得到迭代器。
        let recv_place = self.lower_expr_to_place(iterable);
        let recv_def_id = self.place_type_def_id(&recv_place).unwrap_or(DefId(0));
        let iter_temp = self.new_temp(span);
        self.emit_storage_live(iter_temp, span);
        let into_iter_next = self.new_block();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Call {
                    func: Operand::Method {
                        type_def_id: recv_def_id,
                        method_name: Ident::new("into_iter", span),
                    },
                    args: vec![self.operand_from_place(recv_place)],
                    destination: Place::local(iter_temp),
                    target: Some(into_iter_next),
                },
            },
        );

        // 2. header: 调用 next() 得到 Option[Item]
        self.current_block = into_iter_next;
        let header = self.new_block();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        self.current_block = header;
        let iter_def_id = self
            .place_type_def_id(&Place::local(iter_temp))
            .unwrap_or(DefId(0));
        let opt_temp = self.new_temp(span);
        self.emit_storage_live(opt_temp, span);
        let body_block = self.new_block();
        let exit_block = self.new_block();
        // next(&mut iter) — receiver 是可变引用
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Call {
                    func: Operand::Method {
                        type_def_id: iter_def_id,
                        method_name: Ident::new("next", span),
                    },
                    args: vec![self.operand_from_place(Place::local(iter_temp))],
                    destination: Place::local(opt_temp),
                    target: Some(body_block),
                },
            },
        );

        // 3. body_block: switch on Option discriminant
        //    Some (1) → execute body, None (0) → exit
        self.current_block = body_block;
        let some_block = self.new_block();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::SwitchInt {
                    discr: Operand::Copy(Place::local(opt_temp)),
                    targets: vec![(1, some_block)],
                    otherwise: exit_block,
                },
            },
        );

        // 4. some_block: 提取值，绑定 pattern，执行 body，跳回 header
        self.current_block = some_block;
        // 从 Option::Some 中提取 payload。
        // Some 是 Option 的第 0 个变体（builtins 中先注册 Some）。
        let option_def_id = self
            .def_map
            .as_ref()
            .and_then(|dm| {
                dm.resolve_path_from(
                    bs_resolve::Namespace::Type,
                    &bs_ast::ident::Path::single("Option", span),
                    self.module,
                )
                .map(|r| match r {
                    bs_resolve::PathResolution::Resolved(id) => id,
                })
            })
            .unwrap_or(DefId(0));
        let item_place = Place::local(opt_temp).project(ProjectionElem::Downcast {
            enum_def_id: option_def_id,
            variant_idx: 0,
        });
        // 绑定到 pattern 变量。
        if let PatternBase::Path(path) = &pattern.base
            && path.segments.len() == 1
        {
            let name = &path.segments[0].name;
            if let Some(local) = self.lookup_local(name) {
                self.emit_storage_live(local, span);
                self.emit_assign(
                    Place::local(local),
                    Rvalue::Use(self.operand_from_place(item_place)),
                    span,
                );
            } else {
                // 变量未注册 — 直接映射到 opt_temp 的 downcast。
                self.name_map.insert(name.clone(), opt_temp);
            }
        } else {
            // 复杂 pattern — 尝试解构。
            self.assign_pattern(pattern, item_place, span);
        }
        self.loop_stack.push(LoopScope {
            continue_target: header,
            break_target: exit_block,
            result_place: None,
        });
        self.lower_block(body);
        self.loop_stack.pop();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        // exit
        self.current_block = exit_block;
    }

    /// Lowering loop 表达式（结果存入临时变量）。
    fn lower_loop_expr(&mut self, body: &Block, span: Span) -> Place {
        let result_temp = self.new_temp(span);
        self.emit_storage_live(result_temp, span);
        self.lower_loop_impl(body, Some(result_temp), span);
        Place::local(result_temp)
    }

    /// Lowering loop 为 void。
    fn lower_loop_void(&mut self, body: &Block, span: Span) {
        self.lower_loop_impl(body, None, span);
    }

    /// Lowering loop 的核心实现。
    fn lower_loop_impl(&mut self, body: &Block, result_place: Option<Local>, span: Span) {
        let header = self.new_block();
        let exit_block = self.new_block();

        // 当前块 → header
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        // Push result_place 到 tail_target 栈（body 内部尾表达式写入它）。
        if let Some(rp) = result_place {
            self.tail_target.push(Place::local(rp));
        }

        // body
        self.current_block = header;
        self.loop_stack.push(LoopScope {
            continue_target: header,
            break_target: exit_block,
            result_place,
        });
        self.lower_block(body);
        self.loop_stack.pop();
        // body 末尾跳回 header
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Goto { target: header },
            },
        );

        if result_place.is_some() {
            self.tail_target.pop();
        }

        // exit block — break 的跳转目标
        self.current_block = exit_block;
    }

    /// Lowering return。
    fn lower_return(&mut self, value: Option<&Expr>, span: Span) {
        if let Some(e) = value {
            let place = self.lower_expr_to_place(e);
            self.emit_assign(
                Place::local(RETURN_PLACE),
                Rvalue::Use(self.operand_from_place(place)),
                span,
            );
        }
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Return,
            },
        );
        // Return 是死端 — 创建新块继续生成。
        self.current_block = self.new_block();
    }

    /// Lowering break。
    fn lower_break(&mut self, value: Option<&Expr>, span: Span) {
        if let Some(e) = value {
            let place = self.lower_expr_to_place(e);
            // 写入 loop scope 的 result_place。
            if let Some(scope) = self.loop_stack.last()
                && let Some(result) = scope.result_place
            {
                self.emit_assign(
                    Place::local(result),
                    Rvalue::Use(self.operand_from_place(place)),
                    span,
                );
            }
        }
        let target = self
            .loop_stack
            .last()
            .map(|s| s.break_target)
            .unwrap_or(self.current_block);
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Break { target },
            },
        );
        self.current_block = self.new_block();
    }

    /// Lowering continue。
    fn lower_continue(&mut self, span: Span) {
        let target = self
            .loop_stack
            .last()
            .map(|s| s.continue_target)
            .unwrap_or(self.current_block);
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Continue { target },
            },
        );
        self.current_block = self.new_block();
    }

    /// Lowering match 表达式（结果存入临时变量）。
    fn lower_match_expr(
        &mut self,
        scrutinee: &Expr,
        arms: &[bs_ast::expr::MatchArm],
        span: Span,
    ) -> Place {
        let result_temp = self.new_temp(span);
        self.emit_storage_live(result_temp, span);
        self.lower_match_impl(scrutinee, arms, span, Some(result_temp));
        Place::local(result_temp)
    }

    /// Lowering match 为 void。
    fn lower_match_void(&mut self, scrutinee: &Expr, arms: &[bs_ast::expr::MatchArm], span: Span) {
        self.lower_match_impl(scrutinee, arms, span, None);
    }

    /// Lowering match 的核心实现。
    fn lower_match_impl(
        &mut self,
        scrutinee: &Expr,
        arms: &[bs_ast::expr::MatchArm],
        span: Span,
        result_place: Option<Local>,
    ) {
        // Lowering scrutinee 到临时变量。
        let scrut_place = self.lower_expr_to_place(scrutinee);

        let join_block = self.new_block();
        let mut arm_blocks = Vec::new();
        let mut targets = Vec::new();
        let mut otherwise_block = join_block;

        for arm in arms.iter() {
            let arm_block = self.new_block();
            arm_blocks.push(arm_block);

            match &arm.pattern.base {
                // 字面量模式 — 用于 SwitchInt。
                PatternBase::Literal(lit) => {
                    if let Some(val) = literal_to_u128(lit) {
                        targets.push((val, arm_block));
                        continue;
                    }
                    // 非整数字面量 — 作为 otherwise。
                    otherwise_block = arm_block;
                }
                // `_` — 总是匹配，作为 otherwise。
                PatternBase::Wildcard(_) => {
                    otherwise_block = arm_block;
                }
                // 路径模式 — 可能是绑定（`x`）或枚举单元变体（`None`）。
                // 单段路径且是已知枚举变体 → 判别式分支。
                // 否则作为绑定（otherwise）。
                PatternBase::Path(path) => {
                    if let Some(idx) = self.resolve_variant_idx(path) {
                        targets.push((idx as u128, arm_block));
                        continue;
                    }
                    // 绑定模式 — 作为 otherwise。
                    otherwise_block = arm_block;
                }
                // 构造器模式 `Some(x)` / `Shape::Circle(r)` —
                // 判别式分支 + payload 提取。
                PatternBase::Constructor { path, .. } => {
                    if let Some(idx) = self.resolve_variant_idx(path) {
                        targets.push((idx as u128, arm_block));
                        continue;
                    }
                    otherwise_block = arm_block;
                }
                // 结构体模式 `Point { x, y }` — 暂时作为 otherwise。
                PatternBase::Struct { .. } => {
                    otherwise_block = arm_block;
                }
                // 元组模式 `(a, b)` — 暂时作为 otherwise。
                PatternBase::Tuple { .. } => {
                    otherwise_block = arm_block;
                }
            }
        }

        // 当前块: SwitchInt
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::SwitchInt {
                    discr: self.operand_from_place(scrut_place.clone()),
                    targets,
                    otherwise: otherwise_block,
                },
            },
        );

        // Push result_place 到 tail_target 栈。
        if let Some(rp) = result_place {
            self.tail_target.push(Place::local(rp));
        }

        // Lowering 每个 arm 的 body。
        for (i, arm) in arms.iter().enumerate() {
            self.current_block = arm_blocks[i];
            self.register_pattern_locals(&arm.pattern);
            // 对 Constructor pattern，从 scrutinee downcast 提取 payload。
            // `Some(x)` → x = scrutinee.downcast(variant_idx)
            if let PatternBase::Constructor { path, args, .. } = &arm.pattern.base
                && let Some(idx) = self.resolve_variant_idx(path)
            {
                let enum_def_id = self
                    .def_map
                    .as_ref()
                    .and_then(|dm| {
                        // 从变体 DefId 查所属枚举的 DefId。
                        dm.get(
                            dm.resolve_path_from(bs_resolve::Namespace::Value, path, self.module)
                                .map(|r| {
                                    let bs_resolve::PathResolution::Resolved(id) = r;
                                    id
                                })?,
                        )
                        .and_then(|d| {
                            if let bs_resolve::DefKind::EnumVariant { enum_id, .. } = &d.kind {
                                Some(*enum_id)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or(DefId(0));
                let payload_place = scrut_place.clone().project(ProjectionElem::Downcast {
                    enum_def_id,
                    variant_idx: idx,
                });
                for (i, arg) in args.iter().enumerate() {
                    let elem_place = payload_place
                        .clone()
                        .project(ProjectionElem::TupleIndex(i as u32));
                    self.assign_pattern(arg, elem_place, arm.span);
                }
            }
            // 对命名变体 Struct pattern `Shape::Line { x, y }`，按字段声明顺序
            // 从 downcast payload 的 tuple slot 提取。
            if let PatternBase::Struct { path, fields, .. } = &arm.pattern.base
                && let Some(idx) = self.resolve_variant_idx(path)
                && let Some(enum_def_id) = self.enum_def_id_of_variant_path(path)
            {
                let payload_place = scrut_place.clone().project(ProjectionElem::Downcast {
                    enum_def_id,
                    variant_idx: idx,
                });
                let order = self.named_variant_field_order(path);
                for field in fields {
                    let slot = order
                        .iter()
                        .position(|n| n == &field.name.name)
                        .unwrap_or(0);
                    let elem_place = payload_place
                        .clone()
                        .project(ProjectionElem::TupleIndex(slot as u32));
                    if let Some(sub) = &field.sub {
                        self.assign_pattern(sub, elem_place, arm.span);
                    } else {
                        self.emit_assign(
                            Place::local(
                                self.lookup_local(&field.name.name).unwrap_or(RETURN_PLACE),
                            ),
                            Rvalue::Use(self.operand_from_place(elem_place)),
                            arm.span,
                        );
                    }
                }
            }
            // 对 Path pattern（枚举单元变体，如 `None`），无 payload 提取。
            use bs_ast::expr::MatchBody;
            match &arm.body {
                MatchBody::Block(b) => self.lower_block(b),
                MatchBody::Expr(e) => {
                    let place = self.lower_expr_to_place(e);
                    if let Some(result) = result_place {
                        self.emit_assign(
                            Place::local(result),
                            Rvalue::Use(self.operand_from_place(place)),
                            arm.span,
                        );
                    }
                }
            }
            self.set_terminator(
                self.current_block,
                Terminator {
                    source_info: SourceInfo::new(arm.span),
                    kind: TerminatorKind::Goto { target: join_block },
                },
            );
        }

        if result_place.is_some() {
            self.tail_target.pop();
        }

        // join block
        self.current_block = join_block;
    }

    /// Lowering 块表达式 — 结果存入临时变量。
    fn lower_block_expr(&mut self, block: &Block) -> Place {
        // Lowering 语句
        for stmt in &block.stmts {
            self.lower_stmt(stmt);
        }
        // 尾表达式存入临时变量
        if let Some(tail) = &block.tail {
            self.lower_expr_to_place(tail)
        } else {
            // 无尾表达式 — 构造 unit 值。
            let span = block.span;
            let temp = self.new_temp(span);
            self.emit_storage_live(temp, span);
            self.emit_assign(
                Place::local(temp),
                Rvalue::Aggregate(AggregateKind::Tuple, Vec::new()),
                span,
            );
            Place::local(temp)
        }
    }

    /// Lowering 函数调用。
    fn lower_call(&mut self, pc: &bs_ast::expr::PathCall, span: Span) -> Place {
        // Lowering 参数
        let mut operands = Vec::new();
        if let Some(args) = &pc.args {
            for arg in args {
                let arg_place = self.lower_expr_to_place(arg);
                operands.push(self.operand_from_place(arg_place));
            }
        }

        // 枚举变体构造 —— `Shape::Circle(r)` / `Faction::Player`。
        // 直接展开成 enum aggregate，不生成 Call terminator（变体没有函数体）。
        if let Some(variant_idx) = self.resolve_variant_idx(&pc.path) {
            let temp = self.new_temp(span);
            self.emit_storage_live(temp, span);
            self.emit_assign(
                Place::local(temp),
                Rvalue::Aggregate(AggregateKind::Enum { variant_idx }, operands),
                span,
            );
            return Place::local(temp);
        }

        // 元组结构体构造 —— `Mesh3d(handle)` / `Health(75.0)`。构造器没有函数体,
        // 直接展开成 StructLit(字段按位置命名 "0"/"1"/…,与 tuple-index 投影一致),
        // 否则会 fallthrough 到 Call terminator 去调一个不存在的函数体(自调死循环)。
        if let Some(struct_def_id) = self.resolve_tuple_struct_ctor(&pc.path) {
            let fields = operands
                .into_iter()
                .enumerate()
                .map(|(i, op)| (bs_ast::ident::Ident::new(&i.to_string(), span), op))
                .collect();
            let temp = self.new_temp(span);
            self.emit_storage_live(temp, span);
            self.emit_assign(
                Place::local(temp),
                Rvalue::StructLit(struct_def_id, fields),
                span,
            );
            return Place::local(temp);
        }

        // 检查是否是 intrinsic 调用。
        // intrinsic 在 lowering 时直接展开成 Rvalue，不生成 Call terminator。
        if pc.path.segments.len() == 1 {
            let name = &pc.path.segments[0].name;
            if let Some(expansion) = crate::intrinsic::lookup(name) {
                let temp = self.new_temp(span);
                self.emit_storage_live(temp, span);
                let rvalue = match expansion {
                    crate::intrinsic::IntrinsicExpansion::BinaryOp(op) => {
                        let lhs = operands
                            .first()
                            .cloned()
                            .unwrap_or(Operand::Constant(Literal::Bool { value: false, span }));
                        let rhs = operands
                            .get(1)
                            .cloned()
                            .unwrap_or(Operand::Constant(Literal::Bool { value: false, span }));
                        Rvalue::BinaryOp(op, Box::new((lhs, rhs)))
                    }
                    crate::intrinsic::IntrinsicExpansion::UnaryOp(op) => {
                        let operand = operands
                            .first()
                            .cloned()
                            .unwrap_or(Operand::Constant(Literal::Bool { value: false, span }));
                        Rvalue::UnaryOp(op, operand)
                    }
                };
                self.emit_assign(Place::local(temp), rvalue, span);
                return Place::local(temp);
            }
        }

        // 关联函数(无 receiver 的 `impl` 方法),如 `Transform::from_translation(v)`:
        // 路径前缀解析为类型,末段是该类型 `method_sigs` 里的方法名。发成
        // `Operand::Method`,好让 mir→vm 走 intrinsic import 分派(而不是当普通
        // 自由函数去查不存在的函数体)。有 receiver 的方法走 postfix `.method()`
        // 路径,不经过这里。
        let func = self
            .associated_method_operand(&pc.path)
            .unwrap_or_else(|| self.resolve_func(&pc.path, span));

        let temp = self.new_temp(span);
        self.emit_storage_live(temp, span);

        let next_block = self.new_block();
        self.set_terminator(
            self.current_block,
            Terminator {
                source_info: SourceInfo::new(span),
                kind: TerminatorKind::Call {
                    func,
                    args: operands,
                    destination: Place::local(temp),
                    target: Some(next_block),
                },
            },
        );
        self.current_block = next_block;
        Place::local(temp)
    }

    /// If `path` names an associated function (a no-receiver `impl` method like
    /// `Transform::from_translation`) — its prefix resolves to a type that has a
    /// method by the path's last segment — return the `Operand::Method` for it.
    /// Returns `None` for free functions and receiver methods.
    fn associated_method_operand(&self, path: &bs_ast::ident::Path) -> Option<Operand> {
        use bs_resolve::{Namespace, PathResolution};

        if path.segments.len() < 2 {
            return None;
        }
        let def_map = self.def_map.as_ref()?;
        let type_map = self.type_map.as_ref()?;
        let method_name = path.segments.last()?;
        // The prefix (all but the last segment) must resolve to a type.
        let mut prefix = path.clone();
        prefix.segments.pop();
        let PathResolution::Resolved(type_def_id) =
            def_map.resolve_path_from(Namespace::Type, &prefix, self.module)?;
        type_map
            .method_sigs
            .contains_key(&(type_def_id, method_name.name.clone()))
            .then(|| Operand::Method {
                type_def_id,
                method_name: method_name.clone(),
            })
    }

    /// 解析函数路径得到 `Operand::FnPtr(DefId)`。
    ///
    /// 如果 DefMap 可用，通过 `resolve_path` 查找函数的 DefId。
    /// 如果不可用或找不到，回退到 `FnPtr(DefId(0))` 占位符。
    fn resolve_func(&self, path: &bs_ast::ident::Path, span: Span) -> Operand {
        use bs_resolve::{Namespace, PathResolution};

        if let Some(def_map) = &self.def_map
            && let Some(PathResolution::Resolved(def_id)) =
                def_map.resolve_path_from(Namespace::Value, path, self.module)
        {
            return Operand::FnPtr(def_id);
        }

        // 回退 — 无类型信息或找不到函数。
        Operand::Constant(Literal::Bool { value: false, span })
    }

    /// 解析枚举变体路径得到变体索引。
    /// `None` → Some(idx), `Some` → Some(idx), `Faction::Player` → Some(idx)。
    /// 非变体路径返回 None。
    ///
    /// tuple/unit 变体在 value ns 解析为其 ctor（ctor 带 `variant_id`）；
    /// named 变体无 ctor，在 type ns 直接解析为 `EnumVariant` def。
    fn resolve_variant_idx(&self, path: &bs_ast::ident::Path) -> Option<u32> {
        let dm = self.def_map.as_ref()?;
        let variant_id = self.resolve_variant_def_id(path)?;
        dm.variant_idx(variant_id)
    }

    /// Whether `path` resolves to a **named-field** enum variant (`Line { x, y }`),
    /// as opposed to a tuple/unit variant. Only named-field variants use brace
    /// literal syntax, so this disambiguates `Foo { .. }` between a struct
    /// literal and a variant literal when a struct and a variant share a name.
    fn variant_path_is_named(&self, path: &bs_ast::ident::Path) -> bool {
        let Some(dm) = self.def_map.as_ref() else {
            return false;
        };
        let Some(tm) = self.type_map.as_ref() else {
            return false;
        };
        let Some(variant_id) = self.resolve_variant_def_id(path) else {
            return false;
        };
        let Some(bs_resolve::DefKind::EnumVariant {
            enum_id,
            variant_idx,
        }) = dm.get(variant_id).map(|d| &d.kind)
        else {
            return false;
        };
        tm.enum_variants
            .get(enum_id)
            .and_then(|variants| variants.get(*variant_idx as usize))
            .is_some_and(|v| v.fields.iter().any(|f| f.field_name.is_some()))
    }

    /// Whether an assignment target place holds a `HostRef` at runtime (its base
    /// local is host-backed) — a store into it must use host reflect opcodes.
    fn target_is_host_backed(&self, place: &Place) -> bool {
        self.body.local_decls[place.local].host_backed
    }

    /// If `value` is an enum variant literal — unit (`State::Running`), tuple
    /// (`Damage::Flat(x)`), or named (`Damage::Scaled { base, mult }`) — return
    /// its variant index and lowered payload operands (in variant field order).
    /// Used to route enum stores into host places through the host-variant
    /// rewrite. Lowers payload exprs as a side effect.
    fn enum_variant_literal_operands(&mut self, value: &Expr) -> Option<(u32, Vec<Operand>)> {
        match value {
            Expr::PathCall(call) => {
                let variant_idx = self.resolve_variant_idx(&call.path)?;
                let operands = call
                    .args
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|arg| {
                        let p = self.lower_expr_to_place(arg);
                        self.operand_from_place(p)
                    })
                    .collect();
                Some((variant_idx, operands))
            }
            Expr::StructLit(sl) => {
                let variant_idx = self.resolve_variant_idx(&sl.path)?;
                let field_places: Vec<(Ident, Place)> = sl
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), self.lower_expr_to_place(&f.value)))
                    .collect();
                let operands = self.order_named_variant_payload(&sl.path, &field_places);
                Some((variant_idx, operands))
            }
            _ => None,
        }
    }

    /// If `path` resolves to a **tuple/unit struct constructor** (`Mesh3d(h)`,
    /// `Health(75.0)`), return the *struct's* type-namespace `DefId` (not the
    /// value-ns ctor's). `None` for enum-variant ctors (handled separately) and
    /// non-ctor paths. The struct shares the ctor's name, so we look it up in the
    /// type namespace.
    fn resolve_tuple_struct_ctor(&self, path: &bs_ast::ident::Path) -> Option<DefId> {
        let dm = self.def_map.as_ref()?;
        let bs_resolve::PathResolution::Resolved(ctor_id) =
            dm.resolve_path_from(bs_resolve::Namespace::Value, path, self.module)?;
        // Only struct ctors (not enum variants — those have `variant_id: Some`).
        if !matches!(
            dm.get(ctor_id)?.kind,
            bs_resolve::DefKind::Ctor {
                of: bs_resolve::CtorOf::Struct,
                ..
            }
        ) {
            return None;
        }
        // The struct type shares the ctor's name; resolve it in the type ns.
        let bs_resolve::PathResolution::Resolved(struct_id) =
            dm.resolve_path_from(bs_resolve::Namespace::Type, path, self.module)?;
        Some(struct_id)
    }

    /// 解析变体路径得到其 `EnumVariant` DefId（跨 value/type 两个 ns）。
    fn resolve_variant_def_id(&self, path: &bs_ast::ident::Path) -> Option<DefId> {
        let dm = self.def_map.as_ref()?;
        for ns in [bs_resolve::Namespace::Value, bs_resolve::Namespace::Type] {
            let Some(bs_resolve::PathResolution::Resolved(id)) =
                dm.resolve_path_from(ns, path, self.module)
            else {
                continue;
            };
            match &dm.get(id)?.kind {
                bs_resolve::DefKind::Ctor {
                    variant_id: Some(vid),
                    ..
                } => return Some(*vid),
                bs_resolve::DefKind::EnumVariant { .. } => return Some(id),
                _ => {}
            }
        }
        None
    }

    /// 变体路径所属枚举的 DefId。
    fn enum_def_id_of_variant_path(&self, path: &bs_ast::ident::Path) -> Option<DefId> {
        let dm = self.def_map.as_ref()?;
        let variant_id = self.resolve_variant_def_id(path)?;
        match &dm.get(variant_id)?.kind {
            bs_resolve::DefKind::EnumVariant { enum_id, .. } => Some(*enum_id),
            _ => None,
        }
    }

    /// 把命名变体字面量的字段按变体声明顺序排成 payload 操作数。
    fn order_named_variant_payload(
        &self,
        path: &bs_ast::ident::Path,
        field_places: &[(Ident, Place)],
    ) -> Vec<Operand> {
        let field_order = self.named_variant_field_order(path);
        if field_order.is_empty() {
            // 无布局信息 — 退回字面量顺序，保持行为可预测。
            return field_places
                .iter()
                .map(|(_, p)| self.operand_from_place(p.clone()))
                .collect();
        }
        field_order
            .iter()
            .map(|fname| {
                field_places
                    .iter()
                    .find(|(n, _)| &n.name == fname)
                    .map(|(_, p)| self.operand_from_place(p.clone()))
                    .unwrap_or(Operand::Constant(Literal::Bool {
                        value: false,
                        span: bs_ast::span::Span::zero(),
                    }))
            })
            .collect()
    }

    /// 命名变体的字段名声明顺序（来自 TypeMap.enum_variants）。
    fn named_variant_field_order(&self, path: &bs_ast::ident::Path) -> Vec<String> {
        let Some(tm) = self.type_map.as_ref() else {
            return Vec::new();
        };
        let Some(variant_id) = self.resolve_variant_def_id(path) else {
            return Vec::new();
        };
        let Some(dm) = self.def_map.as_ref() else {
            return Vec::new();
        };
        let Some(bs_resolve::DefKind::EnumVariant {
            enum_id,
            variant_idx,
        }) = dm.get(variant_id).map(|d| &d.kind)
        else {
            return Vec::new();
        };
        tm.enum_variants
            .get(enum_id)
            .and_then(|vs| vs.get(*variant_idx as usize))
            .map(|vi| {
                vi.fields
                    .iter()
                    .filter_map(|f| f.field_name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The `DefId` of a place's *value* type, following `Field` projections into
    /// nested struct fields. Used to key a method call by its receiver's type —
    /// e.g. `s.pitch.cos()` must resolve to `f32`, not `s`'s type `S`, so the
    /// intrinsic `(f32, cos)` is found rather than looked up under `S`.
    fn place_type_def_id(&self, place: &Place) -> Option<DefId> {
        let mut current = named_def_id(&self.body.local_decls[place.local].ty)?;
        for elem in &place.projection {
            let ProjectionElem::Field(name) = elem else {
                // Tuple index / index / deref / downcast don't carry a named
                // field type to follow here; stop at the last resolvable type.
                continue;
            };
            let field_ty = self
                .type_map
                .as_ref()?
                .struct_fields(current)?
                .iter()
                .find_map(|(n, ty)| (*n == name.name).then_some(ty))?;
            current = named_def_id(field_ty)?;
        }
        Some(current)
    }

    // ===== 辅助方法 =====

    fn emit_storage_live(&mut self, local: Local, span: Span) {
        self.emit(
            self.current_block,
            Statement {
                source_info: SourceInfo::new(span),
                kind: StatementKind::StorageLive(local),
            },
        );
    }

    fn emit_assign(&mut self, place: Place, rvalue: Rvalue, span: Span) {
        self.emit(
            self.current_block,
            Statement {
                source_info: SourceInfo::new(span),
                kind: StatementKind::Assign(Box::new((place, rvalue))),
            },
        );
    }
}

/// The `DefId` of a `Named` type (unwrapping a leading `&`/`&mut`). `None` for
/// non-nominal types (tuples, refs-to-non-named, etc.).
fn named_def_id(ty: &bs_types::ty::Ty) -> Option<DefId> {
    match ty {
        bs_types::ty::Ty::Named { def_id, .. } => Some(*def_id),
        bs_types::ty::Ty::Ref { inner, .. } => named_def_id(inner),
        _ => None,
    }
}

/// Whether a system parameter is backed by World reflect data — i.e. its
/// binding holds a `HostRef` at runtime and field access compiles to host
/// reflect opcodes. Resource / non-send / query bindings are; writer / reader /
/// local / generic params are plain SystemParams handled by host functions.
fn system_param_is_host_backed(param: &bs_ast::system::ParamDecl) -> bool {
    use bs_ast::system::ParamKind;
    matches!(
        param.kind,
        ParamKind::Resource { .. } | ParamKind::NonSend { .. } | ParamKind::Query(_)
    )
}

/// The binding name of a system parameter (the name used in the body).
fn system_param_binding(param: &bs_ast::system::ParamDecl) -> String {
    use bs_ast::system::ParamKind;
    match &param.kind {
        ParamKind::Query(q) => q.name.name.clone(),
        ParamKind::Resource { name, .. }
        | ParamKind::Writer { name, .. }
        | ParamKind::Reader { name, .. }
        | ParamKind::Local { name, .. }
        | ParamKind::NonSend { name, .. }
        | ParamKind::Generic { name, .. } => name.name.clone(),
    }
}

/// 获取表达式的 span。
fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Literal(lit) => match lit {
            Literal::Int(i) => i.span,
            Literal::Float(f) => f.span,
            Literal::Bool { span, .. } => *span,
            Literal::Str { span, .. } => *span,
            Literal::FStr { span, .. } => *span,
            Literal::Char { span, .. } => *span,
        },
        Expr::Assign { span, .. }
        | Expr::Range { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Cast { span, .. }
        | Expr::Postfix { span, .. } => *span,
        Expr::If(if_expr) => if_expr.span,
        Expr::Match(m) => m.span,
        Expr::Block(b) => b.span,
        Expr::Loop(b) => b.span,
        Expr::PathCall(pc) => pc.span,
        Expr::Paren(p) => match &**p {
            bs_ast::expr::ParenExpr::Unit(s) => *s,
            bs_ast::expr::ParenExpr::Tuple { span, .. } => *span,
            bs_ast::expr::ParenExpr::Group { span, .. } => *span,
        },
        Expr::CollectionLit(cl) => cl.span,
        Expr::StructLit(sl) => sl.span,
        Expr::Self_(s) => *s,
    }
}

/// 将字面量转换为 u128（用于 SwitchInt）。
fn literal_to_u128(lit: &Literal) -> Option<u128> {
    match lit {
        Literal::Int(i) => Some(i.value),
        Literal::Bool { value, .. } => Some(if *value { 1 } else { 0 }),
        Literal::Char { value, .. } => Some(*value as u128),
        _ => None,
    }
}
