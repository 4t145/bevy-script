# BevyScript Runtime Backlog

自我迭代飞轮(flywheel)过程中积累的已知缺口与下一步。每轮飞轮:写更复杂的脚本 → 测试暴露缺口 → 补编译器/运行时 → 再写更复杂的脚本。

本文件是"已知但未做"的落盘,避免待办堆积到遗忘。做完一项就从表里移除(或标 done 并注明测试)。

## 图例
- 优先级:P1 高(游戏逻辑刚需) / P2 中 / P3 低
- 每项注明:缺口、涉及层、依赖

---

## 未完成

### 组件字段类型
- **P2 `Vec<T>` / 集合组件字段** —— 全新的动态数组序列化(inventory / status 列表刚需)。
  涉及:`field_kind_of` 加 `Vec` kind;`dynamic.rs` 建 `DynamicList`;copy-in/out 递归到列表元素;`MemLayout` 加变长表示。
- **P3 `Map<K,V>` 组件字段** —— 同上,`DynamicMap`。

### enum 深化
- **P2 enum payload 嵌 enum** —— payload slot 目前支持 leaf(循环4)+ struct(循环6),还差嵌 enum。
  涉及:`PayloadSlot` 加 `Enum` kind;host `set_variant_payload` 递归建 `DynamicEnum`。
- **P2 enum 整体读回赋值**(`let e = p.state;` 把 host enum 整体读进脚本局部)—— 目前 enum 字段的 match/switch/写回完整,但"整体读出成值"没做(对比循环7 的 struct 读回)。
  涉及:`HostReadEnum` 对应 opcode + host 把 `DynamicEnum` 序列化进线性内存。

### 跨实体 / Commands
- **P2 `cmds.entity(e).remove(C)`** —— 对已有实体延迟移除组件。现有 `HostEffect` 机制加一个 `EffectKind::Remove` 变体 + host match 臂即可(O(1),不加 opcode)。
- **P3 `EntityCommands.id()`** —— 拿到(未来)spawn 的实体 id。deferred 模型下需 eager reserve entity id(Bevy 的做法),当前 handle 是 pending 索引不是真 Entity。

### 系统间通信
- **P3 message 帧清理仅由 `ScriptPlugin` 驱动** —— 双缓冲 `update` 系统只在 `ScriptPlugin::build` 里加进 `First`。裸 `Schedule`(无 plugin)用消息时缓冲不清理会累积。若支持无 plugin 的 message,需另一条挂载路径。

### leaf 白名单
- **P3 `usize` / `isize` 组件字段** —— `LeafType` 有,但没端到端测过(Entity/char 已验证,循环8/9)。

### 数学类型
- **P3 向量/矩阵算术 / 工厂方法** —— `v + v`、`v * f32`、`dot`/`length`/`normalize`、`m * v`、`Vec3::ZERO`、`Mat3::IDENTITY` 等。走 `#[intrinsic]`(仿 `std/primitives.bs` 的 f32 方法)+ host fn。语义需跟 glam 1:1。

### typed(原生)组件互通
- **P3 typed 组件 `cmds.entity(e).insert` 端到端验证** —— `apply_entity_command` 的组件插入已按 `storage_of` 分叉(spawn 和 insert 共用 `insert_typed`),所以 typed insert 理论上已通,但只端到端测了 spawn(`typed_spawn`)。补一个 `cmds.entity(e).insert(TypedComp)` 的测试锁定。

### asset handle
- **P3 泛型 native 绑定** —— `NativeTypeRegistry::bind::<T>(name)` 键是裸名、只支持单态;`register` 语法用 `path` 不带 type_args。`Handle[Mesh]`/`Handle[Image]` 现在靠单态特化(host 各 `bind::<Handle<Mesh>>` 一次)绕过,但脚本侧 `register component X[A]` 还写不出来。真要参数化绑定需:register 语法收 `type_path`、`NativeTypeRegistry` 键带 args、bind 支持类型构造器。等真实多 asset 类型用例拉动。
- **P3 typed 组件字段结构校验** —— 现在脚本声明的字段布局必须跟 `T` 的 reflect 字段结构对齐才能 `try_apply`,不匹配时是运行时 `apply` 错误。可在 `register_typed_component` 时用 TypeRegistration 校验字段名/类型,提前报错。
- **P3 typed 组件的 `usize`/enum/嵌套** 等非平凡字段跨 reflect 边界 —— 目前只端到端验证了 glam 平坦 f32 字段(Transform)。
- **P3 opaque(handle)字段反向读回脚本内存** —— `write_struct_to_memory` 的 `MemFieldKind::Opaque` 臂现在返回 Err(`read_struct_into_memory` 走 `&self`,而把 handle park 进 arena 存 slot 需要 `&mut self`)。即"把带 `Handle` 字段的 typed 组件整体读进脚本局部"不支持;spawn 方向(写进 World)已通,脚本读单个 handle 字段走 `HostReadOpaque` 也已通,只差"整体读回含 handle 的 struct"。需 read path 改 `&mut self` 或加 handle 暂存区。**顺带**:`write_struct_to_memory` 硬编码 `ReflectRef::Struct`,tuple struct 整体读回也会失败(方案 B 的反方向),一起修。当前无用例拉动。

### runner / 宿主
- **P2 runner observability** —— `bs-run` 现在跑完是沉默的(只 stderr 报帧数)。要能在跑完/每帧 dump 组件/资源状态,或让脚本侧有 print/log 能力(VM 里有 `print`/`println` host fn,但脚本侧还没暴露成可调用的自由函数/intrinsic)。
- **P2 带 `Handle`/`Anchor` 等字段的完整 Sprite** —— 纯色 Sprite(`color`/`custom_size`)已通(见已完成 37);spawn 带 opaque handle 字段已通(见已完成 39)。剩余:`Handle<Image>`(纹理 sprite,机制已通,待端到端)、`Option<TextureAtlas>`(Option 嵌 typed struct)、`Anchor`(独立 enum 字段)。
- **P3 runner CLI 完善** —— 现在只有 `<script> [frames]` 位置参数。要 `--loop`(无限跑)、`--schedule`、错误行号定位等。
- **环境限制:软件渲染跑不动 3D PBR** —— `examples/rotating_cube.bs` 代码完整(headless 逻辑通、无 panic、造的 mesh 数据带 position/normal/uv、`Cuboid→Mesh` 等价 bevy 标准路径),但在 llvmpipe 软件渲染(WSL2 无 GPU 直通)下 **PBR 管线首帧前卡死、窗口不出现**。诊断已锁定:纯 `Camera3d` 场景能开窗、所有 2D 场景能开窗,只要一 spawn PBR mesh 就卡。**不是代码 bug,是环境**——需真 GPU(Vulkan ICD / D3D12 后端 / 非 WSL)才能看到立方体。别再当代码问题查。

## 已完成(飞轮 1–12,留档参考)
1. 多 query 系统(query_idx 按序号)
2. enum 组件字段(DynamicEnum + match 写回)
3. enum 经变量中转写回(`HostSetVariantDyn`)
4. enum payload variant(tuple/struct/多字段 leaf)
5. 嵌套 struct 写(方向 B:host 读线性内存 `read_struct_from_memory`)
6. enum payload 嵌 struct(复用方向 B)
7. 嵌套 struct 读回(方向 B 反向 `write_struct_to_memory`)
8. `Entity` 组件字段 + query `entity` 绑定
9. `char` 字面量(修 stub bug:曾恒编译为 0)
10. 跨实体只读 `query.get(entity)`(路线 C;顺带修 `if let` 硬编码 target=1 + `operand_is_enum` 漏内置 enum)
11. 跨实体可变 `query.get_mut(entity)`(别名冲突沿用 access set)
12. `Commands` spawn(单组件,deferred + `apply_deferred`)
13. message / event(`writer.write` + `for m in reader`,同帧投递;`DEFERRED` flag 触发同步点)
14. message 完整语义(per-reader cursor 只读新消息 + 双缓冲两帧保留 + `First` update 系统;顺带修 side-effect rvalue 非末尾语句的 StackUnderflow)
15. Commands spawn 链式 + despawn（`spawn(A).insert(B)` / `entity(e).despawn()`），**并把 Cmd/Msg 家族收敛成单一 `HostEffect` opcode + `EffectKind` 枚举**——新命令 = 加一个枚举变体 + host 一个 match 臂,不再动 opcode/trait/4 个 match 站点
16. 数学类型 `Vec2`/`Vec3`/`Vec4`/`Quat` 落地(声明进 `std/math.bs`,字段仿 glam 1:1,从 builtins 移除名字登记)——复用已跑通的嵌套-struct 机制,脚本端 `Vec3 { x, y, z }` / `v.x` / `v.x = ..` / 当组件字段照 Rust 那样用,零新基建
17. **typed(原生)组件互通第一刀**:脚本读写真 `bevy_transform::Transform` 的 glam 字段。`ComponentRegistry::TypeEntry` 加 `Storage` 维度(`Dynamic` 走 `ScriptComponent` 老路 / `Typed(ReflectFromPtr)` 走原生真值);`register_typed_component::<T>` 泛型注册拿真 `ComponentId` + clone `ReflectFromPtr`;`driver.rs` read/write copy-in/out 按 storage 分叉。脚本端 `Vec3{x,y,z}` 字面量经 `DynamicStruct` `try_apply` 到真 `glam::Vec3`(字段名同构桥接)。窄切片=只读+写回单 typed 组件;spawn/insert typed、声明式注册路径见未完成项
18. 矩阵类型 `Mat2`/`Mat3`/`Mat4` 落地(声明进 `std/math.bs`,struct-of-vector 仿 glam 1:1)——验证**三层嵌套**(组件→Mat3→Vec3→f32)+ typed 互通(脚本写真 `glam::Mat3`),证明嵌套-struct 机制递归任意深度成立,零新基建
19. **headless 逻辑 runner**:`bs_runtime::compile_module`(整模块编译入口,提炼 e2e 的 fn_table/import_table/vtable_map + plugin 组装,消除测试各自手抄)+ `CompiledModule::type_def_id`(host seeding 用);新 `crates/bs-run` binary 用 `ScheduleRunnerPlugin` headless 主循环跑固定帧。端到端测试证明脚本 Startup 自 spawn → Update decay → 观测 World 状态变化。`examples/decay.bs` 是可跑 demo。observability/多文件/可视 runner 见未完成项
20. **多 .bs 文件串联**:`compile_loaded(&LoadedModule)` 编译整棵模块树(root + `mod foo;` 子模块),`compile_module` 变成单文件 wrapper。**暴露并修复了 checker + MIR 的多模块基建缺失**——`check_loaded_with_std` 从未被端到端测过,checker(`current_module` 线程化 + `resolve_path_from`/`typespec_to_ty_in`)和 MIR lowering(`MirBuilder.module` + `build_system_in`/`build_typed_in`)此前都硬编码 root 作用域,子模块类型/系统全解析失败。全部走 parent-walk,单文件行为不变(root 的 parent-walk 就是 root)。`CompiledModule::type_def_id` 支持 `::` 路径。端到端测试:root plugin 调度 `physics::setup`/`physics::decay`,跨模块 spawn+decay 正确
21. **runner 从文件系统加载**:`bs_runtime::compile_path(root)` = `bs_resolve::load(root)` 递归读 `mod foo;` 子文件 + `compile_loaded`。`bs-run <root.bs>` 现在能跑真实多文件项目。`examples/game/{main,physics}.bs` 是可跑 demo;测试 `runner_loads_multi_file_from_disk` 用真实文件锁定磁盘加载路径
22. **`use plugin X;` 依赖组装**:`ScriptPlugin` 记录 `use plugin` 依赖(`dependencies()`),`compile_loaded` 拓扑排序让被依赖 plugin 先于依赖者(检测环 + 未知 plugin),host 顺序 `add_plugins` 即满足。**顺带修共享 registry 覆盖 bug**——`ScriptPlugin::build` 现在从 World 里已有的 `ComponentRegistry` 继承扩展(而非每个 plugin 新建覆盖),否则后 build 的 plugin 会清空前者的 component ids。端到端测试:`Game` 声明在前但 `use plugin Core`,拓扑序后 Core 先 build,Game 系统正常读到 Core 注册的组件
23. **typed 组件声明式注册**(`NativeTypeRegistry`):host 侧 `natives.bind::<Transform>("Transform")` 一次性声明脚本名→真 Rust 组件的绑定(类型擦除闭包,存 World Resource),脚本 `register component Transform;` 在 `ScriptPlugin::build` 时查表,命中则走 typed(`register_typed_component::<T>`)否则 dynamic。脚本源码完全 agnostic——同一脚本既能独立跑(dynamic)也能绑真 bevy(typed),纯 host 决定。端到端测试:host bind Transform → 脚本 Update 改 `p.t.translation` 反映到真 `glam::Vec3`。这是"脚本用上 bevy 内置能力"的前置
24. **asset handle opaque 字段地基**:builtin `Handle` + `FieldKind::Opaque`——带 `Handle[A]` 字段的原生组件能注册且 typed copy-in/out 原样保留 handle(探针 `handle_field_probe` 证 reflect 层 `to_dynamic`/`try_apply` 对 handle 字段免费:未提及字段保持不变)。`field_kind_of` 把 `Handle` 名的字段归 Opaque(不再因带 args 拒绝整个组件),`empty_dynamic_struct` 跳过 opaque(仅 typed 有效)。端到端 `handle_opaque_field`:脚本改 sibling `tint`,`Handle[Mesh]` 字段存活
25. **脚本持有/传递 opaque handle**:新 opcode `HostReadOpaque`(读 opaque 字段 → clone reflect 值进 arena slot,脚本持有 slot,仿 entity 字段)+ `HostWriteOpaque`(把持有的 slot clone 回目标字段);`HostAccess::read_opaque`/`write_opaque` trait 方法 + `HostArena::read_opaque_value`/`write_opaque_value`(walk 到字段、`to_dynamic`/`try_apply`);mir_to_vm 的 `field_is_opaque` 检测(字段类型名为 `Handle`),`emit_host_load_place`/`emit_host_store_place` 命中则走 opaque op。端到端 `handle_hold_pass`:`let h = p.s.from; p.s.to = h;` 把真 `Handle::Uuid` 从一字段搬到另一字段,脚本全程不窥探内部
26. **脚本 spawn 原生 typed 组件**:`cmds.spawn(Transform {..})` 现在能在 World 放下真 `bevy_transform::Transform`。`register_typed_component::<T>` 改用 World 的 `AppTypeRegistry`(bevy 标准反射入口,不再自建临时 `TypeRegistry`);`apply_entity_command` 的组件插入按 `storage_of` 分叉:dynamic 走 `ScriptComponent`+`insert_by_id` 老路,typed 走 `insert_typed`——照抄 bevy `insert_reflect` 命令(`registry.get(type_id).data::<ReflectComponent>().insert(entity, dynamic, registry)`),脚本的裸 `DynamicStruct` 先 `set_represented_type`(type_id 来自 `Storage::Typed` 的 `ReflectFromPtr::type_id`)再经 `from_reflect` 变真 `T`。端到端 `typed_spawn`:脚本 Startup spawn 出的实体带真 Transform,translation/scale 正确。**可视程序的第一颗扣子**(渲染器认得的 typed 组件)
27. **带返回值的同步 host 方法通路**(asset load 的通用基建):新 `Op::HostMethod { kind, key }` + `HostMethodKind` 枚举(首个变体 `AssetLoad`)+ `HostAccess::host_method` trait 方法 + `HostArena::host_method_impl`。区别于 `CallImport`(纯线性内存 fn,够不到 World)和 `HostEffect`(无返回的延迟命令)——这是同步、带返回值、需 World/host 状态的方法调用。`HostArena` 加注入式 `asset_loader` hook(`Fn(key, path) -> Handle reflect 值`,由 runtime 捕获 `AssetServer` + key→TypeId 装入),保持 HostArena 不硬依赖 bevy_asset。返回值(opaque handle)存 arena slot,脚本持有。端到端 `host_method_asset_load`:手搭 chunk `StringNew ; HostMethod{AssetLoad,key} ; Return` + 真 bevy `AssetServer` hook → 真 `Handle<Mesh>` 落 slot。**通用**:任何"调 bevy API 拿返回值"加个 `HostMethodKind` 变体即可
28. **完整 `assets.load(path)`**:脚本 `let h: Handle[Mesh] = assets.load("cube.obj"); p.m.handle = h;` 端到端加载真 asset。串起:builtin `AssetServer`(token param,同 `Commands` 走 `Generic`,脚本不读它的值——难点 1 因此坍缩,无需 typed 资源接入)+ checker 双向推断(`infer_method_return` 收 `expected`,从 `let` 标注的 `Handle[A]` 定 `A`,无标注报 `AssetLoadNeedsType`)+ mir codegen(`is_asset_load` 识别 `AssetServer.load` → `Op::HostMethod{AssetLoad, key=A的DefId}`;路径 arg 作为直接 `Constant` 保留、经 `StringNew` 材化进线性内存,否则 string const 只是 const-index)+ `NativeAssetRegistry`(host `bind::<Mesh>("Mesh")`,per-type 单态 loader 产 `Handle<A>`)+ `ScriptSystem::install_asset_loader`(run_unsafe 时读 World 的 `AssetServer`+registry,装 `HostArena` 的 `asset_loader` hook)。端到端 `asset_load_script`。**注**:`spawn(MeshRef{handle:h})` 这种 struct 字面量含 opaque 字段的 typed spawn 尚不支持(见未完成 P2),测试改走写进 queried 实体字段
29. **脚本启动真窗口**:`bs-run --window <script.bs>` 在 `DefaultPlugins` 上开真 Bevy 窗口(winit 驱动事件循环)。完整 bevy stack 走 `bs-run` 的 `window` feature 隔离(`bevy` optional dep + `wayland` feature),默认 workspace 构建/测试不受影响、保持 headless 轻量。WSL2 关键:`XDG_RUNTIME_DIR=/mnt/wslg/runtime-dir`(wayland socket 实际位置,否则 winit `NoCompositor`)。已确认窗口打开 + 渲染器起来(Vulkan via llvmpipe 软件渲染)。**画面为空**(脚本还没相机/可渲染实体,见未完成"出画面")。`examples/window.bs` 是可跑 demo
30. **脚本 spawn 相机激活渲染**:脚本 `cmds.spawn(Camera2d {})`(unit struct,bind 到真 `bevy::Camera2d`)产真相机组件,**且触发其 `#[require(Camera, Projection, Frustum)]`**——关键发现:`ReflectComponent::insert` 内部走 `entity.insert(component)`,即 bevy 正常 bundle 路径,所以 required components 自动补齐(不用手动插依赖)。headless 测试 `camera_spawn`(仅 `--features window`)断言 spawn 出的实体同时带 `Camera2d` + `Camera`。`bs-run --window` 挂 `DefaultPlugins` 时 host 预 `bind` Camera2d/Transform。`examples/camera.bs` 可跑,渲染管线激活。**出真画面还差可渲染实体**(Sprite,字段复杂,见未完成)
31. **typed 资源接入 + 脚本改窗口背景色(ClearColor)**:三层地基串起来——(1) **typed 资源**:`register_typed_resource::<R>` + `driver` 的 `extract_scalar_params`/`apply_resource_from_arena` 按 `Storage` 分叉(dynamic `ScriptComponent` 老路 / typed `ReflectFromPtr`),资源侧对称组件侧,`NativeTypeRegistry::bind_resource` + `ScriptPlugin` 的 `register_resource_directive`;测试 `typed_resource`(脚本改真 bevy Resource)。(2) **tuple struct**:checker `collect_struct_fields` 记 `StructBody::Tuple` 字段为位置名 "0"/"1",`TupleIndex` 推断认 named tuple struct;mir `emit_host_ref`/`place_final_def_id` 加 `TupleIndex` 投影(host walk 早已支持 `TupleStruct`)。(3) **typed enum payload 构造**:`clear.0 = Color::SrgbaC(Srgba{..})` 走 `HostSetVariantPayload`(早已按 index 解析 typed enum 真变体名,但从没端到端跑过——dynamic 侧走 VM enum 不经此路);测试 `typed_enum_resource`。合体:`clear_color` 测试(仅 window feature)脚本设真 `ClearColor(Color)`,`examples/clear_color.bs` 窗口变橙红背景
32. **Bevy 类型写进标准库 + 修 struct/变体名冲突两处 bug**:`std/color.bs` 声明 `Color` enum(10 变体,顺序精确对齐 `bevy_color`)+ `Srgba`/`Hsla`/… payload struct,进 std prelude(lib.bs re-export)。脚本不再手抄 Color,直接 `clear.0 = Color::Srgba(Srgba{..})`。**顺带修两处被 `SrgbaC` 改名绕开的真实 bug**——`struct Srgba` 与 `Color::Srgba` 变体同名时:(a) lowering 把 `Srgba{..}` brace 字面量误判为变体构造(`variant_path_is_named` 守卫:只有命名字段变体才用 brace 语法,tuple/unit 同名优先 struct);(b) checker `struct_lit_field_types` 把字段类型解析成变体(空),导致 `0.8` 等 literal 默认 f64 却存进 f32 slot → 垃圾值(同一守卫修)。示例/测试改用 std Color。math.bs 是先例
33. **typed 组件/资源的 `Option<T>` 字段**:`Option<T>` 在 reflect 里就是个 enum(`None`(0)/`Some(T)`(1)),所以复用已有的 host enum payload 机制(`HostSetVariantPayload`)——**不造平行逻辑**。改动:(a) `field_kind_of` 认 `Ty::Option`(记为 enum,不再拒绝组件);(b) mir `place_is_host_enum` + 新 `place_final_ty` 认 `Ty::Option` 字段为 host enum;(c) **变体索引重映射**——builtin `Option` 是 `Some`(0)/`None`(1),reflect 是 `None`(0)/`Some`(1),host `Option` 目标处 `1 - idx` 对齐(否则 `Some` 写成 `None`)。端到端 `typed_option_field`:脚本 `p.s.size = Some(Vec2{3,4})` 写进真 `Option<Vec2>`。解锁 Sprite 的 `custom_size`/`rect` 等 Option 字段
34. **`usize`/`isize` leaf 字段全链路**:host `read_leaf`/`write_leaf` 早已正确 downcast(reflect 边界要精确类型,不能当 u64);缺的是三处外围——(a) builtin prelude 加 `usize`/`isize` 类型名(否则 resolver 报 Unresolved);(b) checker `is_numeric_type`/`is_copy_type` + 数值兼容表加它们(否则算术报 InvalidBinaryOp);(c) `ValType::from_name` 映射 `usize→U64`/`isize→I64`(VM 用 64 位算术,否则按 i32 32 位截断出错)。**分两层**:VM 算术层 64 位,reflect 边界层保留真 `usize`/`isize`。端到端 `typed_usize_field`(index: usize + order: isize)。解锁 `TextureAtlas::index`、`Camera::order`
35. **命名字段 enum 变体 payload 构造**:`p.s.mode = Mode::Tiled { stretch, count }`。`set_variant_payload` 之前只建 `DynamicVariant::Tuple`,对 named-field 变体 `try_apply` 报 `MissingEnumField`。修:typed 分支按 `VariantInfo::Struct` 用真字段名把位置 payload 重组成 `DynamicVariant::Struct`。端到端 `typed_named_variant`。解锁 `SpriteImageMode::Tiled{..}` 等
36. **`..default()` 部分字段 spawn**:`cmds.spawn(Settings { volume: 0.9, ..default() })` — 只填部分字段,其余走类型 `Default`(Rust `..default()` 语义),让脚本 spawn 真 Bevy 组件时不用列出每个字段(Sprite 一堆字段)。链路:(a) pest `struct_rest = { t_dot2 ~ "default" ~ () }`,AST `StructLit.rest_default`;(b) lowering 从 `rest_default` 提取"已设字段名"存进 `CmdSpawn/CmdInsert.set_fields`;(c) codegen `emit_host_effect_fields` 按 set_fields **裁剪 MemLayout**(只读已设字段,内存 struct 仍全尺寸、偏移不变);(d) `insert_typed` 若类型注册了 `ReflectDefault`,先建 default 再 `try_apply` 已设字段(否则退回 `from_reflect` 要全字段)。端到端 `typed_partial_spawn`:只设 volume,muted/label 走 Default。**Sprite spawn 的关键前置**
37. **spawn 带 enum 字段的 struct 字面量(`MemFieldKind::Enum` 基建)+ 纯色 Sprite**:`cmds.spawn(Sprite { color: Color::Srgba(..), custom_size: Some(Vec2{..}), ..default() })` 现在能在 World 放下真 `bevy::Sprite`。此前 `MemFieldKind` 只有 `Leaf`/`Struct`,enum 类型字段(`Color`、`Option<Vec2>`)在 `ty_mem_field_kind` 返回 `None`,导致整个 `MemLayout` 坍缩、字段被丢弃(color 停在默认白)。补:(a) `MemFieldKind::Enum(EnumFieldLayout{variants, payloads})`——描述每个变体的 payload slots,让 host 能在 `read_struct_from_memory` 把 `[u32 tag][payload]` 读回 `DynamicEnum`;(b) mir `ty_mem_field_kind` 加 enum 臂 + `enum_field_layout`/`payload_slot_of_ty`(script enum 走 `type_map.enum_variants`,`Ty::Option` 手工建 `Some`(0)/`None`(1) **builtin 内存序**——read 路径按内存 tag 索引 variants,变体名再选真 reflect 变体);(c) host `read_enum_from_memory`(tag 选变体名 + payload slot 逐个读,建 `DynamicVariant::Tuple`/`Unit`)+ 反向 `write_enum_to_memory`。端到端 `sprite_spawn`(仅 window feature):脚本 spawn 出真 Sprite,`color`/`custom_size` 由脚本设,`flip_x` 走 `..default()`。**屏幕上画出可渲染物体的最后一块地基**
38. **脚本驱动动画(旋转 2D 方块)+ 修相机-Transform 抵消 bug**:`examples/rotating_square.bs` 每帧改 Sprite 的 `Transform.rotation`(绕 Z 轴四元数 `(0,0,sin(θ/2),cos(θ/2))`,`f32::sin/cos` intrinsic + typed `Quat` 字段写入),窗口里方块旋转。**顺带发现并修真 bug**:`query { t: &mut Transform }` 会匹配所有带 Transform 的实体——包括相机(spawn `Camera2d` 时 `#[require]` 补的 Transform),相机跟着转 +θ = 视图转 -θ,和方块 +θ 抵消,屏幕上纹丝不动。修:query 加 `s: &Sprite` 只匹配方块。测试 `sprite_rotate`(spawn 相机 + 断言方块角度逐帧累加 + 相机留 identity),原来漏掉是因为没 spawn 相机
39. **现造 asset(`assets.add`)+ spawn 带 handle 字段 + 3D 旋转立方体 + 场景类型进 std**。三块地基串起来画出 3D 立方体:
    - **`Assets[A]::add(value)` 现造 asset**:新 `HostMethodKind::AssetAdd`(`Op::HostMethod` 加 `layout` 维度读源 struct)。难点=`Assets::add` 需 `&mut World` 但 VM 执行中途只有只读 cell,且脚本要当场拿 handle 去 spawn。**用 bevy `reserve_handle()`(只需只读 provider)mid-run 预留 handle 立即返回,真值插入延迟到 `apply_deferred`**(对齐 `pending_commands`,不破坏"执行中途不改 World"不变式)。`NativeAssetRegistry::add_via::<Src, Asset>` 注册源类型→asset 的转换闭包(`Src: FromReflect + Into<A>`),**支持非恒等**(`Cuboid → Mesh`)也支持恒等(material)。端到端 `asset_add_script`
    - **spawn 带 opaque handle 字段的组件**:新 `MemFieldKind::Opaque`——handle 字段的线性内存 word 是 arena slot,`read_struct_from_memory` 加 `entries` 参数,Opaque 臂从 arena clone 出真 reflect handle。此前 `ty_mem_field_kind` 对 `Handle[A]`(带 args)返回 `None` → 整个 layout 坍缩、组件字段全丢。端到端 `spawn_handle_field`(named struct)。**注**:tuple struct(`Mesh3d(h)`)当时只验证了编译、没端到端跑,实际有死循环 bug,见已完成 40
    - **3D 场景类型进 std**:`std/{transform,camera,light,mesh,pbr,sprite}.bs` 镜像 bevy 的 `Transform`/`Camera2d`/`Camera3d`/`PointLight`/`DirectionalLight`/`Mesh`/`Cuboid`/`Mesh3d`/`StandardMaterial`/`MeshMaterial3d`/`Sprite`(仿 `std/color.bs`/`math.bs` 范式),脚本不再手抄声明。host 侧只保留 `bind`(脚本名→真 Rust 类型)+ `add_via`(asset 转换)。`examples/rotating_cube.bs` 纯逻辑(零类型声明):`meshes.add(Cuboid{..})` + `materials.add(StandardMaterial{..})` + spawn `Mesh3d`/`MeshMaterial3d`/`Camera3d`/`PointLight`,Update 绕 Y 轴转。窗口跑通(3D PBR 首帧因软渲染卡住,见 runner/宿主 环境限制)
40. **修 tuple struct 构造/spawn 死循环 + `MemLayout` 带 `StructKind`(方案 B)+ message 支持任意 reflect 形状**。完善 39 时发现 tuple struct(`Mesh3d(h)`)只验证了编译、从没端到端跑,藏三个连环 bug:
    - **tuple ctor 死循环**:`lower_call` 只处理 enum 变体 ctor + intrinsic,tuple struct ctor(`Mesh3d(h)`)fallthrough 到 `Call` terminator,`resolve_func` 把它解析成 fn_idx 0 = 系统自身 chunk → 无限自调。修:`lower_call` 加 tuple-struct-ctor 分支(`resolve_tuple_struct_ctor` 认 `DefKind::Ctor{of:Struct}` → 取 type-ns 的 struct def_id)展开成 `StructLit`(字段位置命名 "0"/"1")。同时 checker `infer_ctor_return` 的 `CtorOf::Struct` 之前是 TODO 返回 `Ty::Unit`,补成返回真 struct 类型(靠 ctor 名在 type ns 查)
    - **tuple 值 apply 到真类型 panic**:tuple struct 的 reflect `TypeInfo` 拒绝 `DynamicStruct`。**方案 B**:`MemLayout` 加 `StructKind{Named,Tuple}` 维度(mir 侧按字段名首位是否 "0" 判定——命名字段不能以数字开头,无歧义),`read_struct_from_memory` 返回 `Box<dyn PartialReflect>`,按 kind 建 `DynamicStruct` / `DynamicTupleStruct`(源头分形状,不在 insert 边界 reshape)。端到端 `asset_add_convert`(`Spec→Grid` 非恒等 + tuple struct `GridRef(Handle[Grid])` spawn)
    - **message 硬绑 `DynamicStruct`**:顺着方案 B,message buffer(`ScriptMessages`/`read_since`/`message_field_slots`)从 `DynamicStruct` 改 `Box<dyn PartialReflect>`,天然支持 tuple struct / enum message(不再假设 named)。reader 侧 `m.0`(tuple index on query/message row)之前 lower 成线性内存 tuple 投影(OOB),修成走 `QueryRowField`(行字段按位置名 "0" 查);checker `TupleIndex` on `QueryRow` 走 `infer_field_access`。端到端 `tuple_struct_message_round_trips`
    - **顺带丰富 3D 组件字段**:`std/pbr.bs` `StandardMaterial` 补 `emissive`/`perceptual_roughness`/`metallic`/`reflectance`;`std/light.bs` `PointLight` 补 `color`/`intensity`/`range`/`radius`/`shadows_enabled`,`DirectionalLight` 补 `color`/`illuminance`/`shadows_enabled`(字段名/类型对齐 bevy,`..default()` 兜其余)。`examples/rotating_cube.bs` 设 material metallic/roughness + light intensity/range 验证落地

## 架构备注
- **copy-in/out 快照模型**:chunk 执行期不碰 World,组件克隆进 arena、跑完写回。好处:无 `&mut` 别名 UB;跨实体可变别名退化成写回顺序问题,用 access set 冲突检测拒绝(对齐 Bevy)。
- **方向 B(host 读/写线性内存)**:`HostAccess` 收 `&LinearMemory`(bs-vm 自己的类型,非 Bevy,不破坏平台无关)。递归序列化基座,后续嵌套/spawn 持续复用。
- **拿不准的一律对齐 Bevy**:Bevy 支持的尽力做,不支持的(如两个 `&mut` query 别名同组件)明确拒绝。
- **`HostEffect` 统一延迟副作用**:所有 Commands / message-write 类延迟副作用收敛成单一 `Op::HostEffect { kind: EffectKind, key, layout }` opcode + 单一 `HostAccess::host_effect` trait 方法。VM 的 opcode 集合就此**有界冻结**;Bevy 命令集跟随上游、无法保证有限,但这条膨胀被隔离到 `EffectKind` 枚举这个廉价维度——新命令 = 一个枚举变体 + host 一个 match 臂(O(1)),不再动 opcode / trait / 4 个 match 站点(O(N))。
