//! End-to-end VM tests — manually construct bytecode and execute.

use bevy_reflect::Reflect;

use bs_vm::op::{ArithOp, CmpOp, ValType};
use bs_vm::{Chunk, ConstValue, HostArena, Op, Value, Vm};

// ===== Basic arithmetic =====

#[test]
fn simple_arithmetic() {
    let mut chunk = Chunk::new();
    let c1 = chunk.add_const(ConstValue::F32(1.0));
    let c2 = chunk.add_const(ConstValue::F32(2.0));
    chunk.push_op(Op::Const(c1));
    chunk.push_op(Op::Const(c2));
    chunk.push_op(Op::arith(ValType::I32, ArithOp::Add));
    chunk.push_op(Op::StoreLocal(0));
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(3.0));
}

#[test]
fn if_branch() {
    let mut chunk = Chunk::new();
    let c_true = chunk.add_const(ConstValue::Bool(true));
    let c10 = chunk.add_const(ConstValue::F32(10.0));
    let c20 = chunk.add_const(ConstValue::F32(20.0));

    chunk.push_op(Op::Const(c_true));
    let jump_if_not = chunk.push_op(Op::JumpIfNot(0));
    chunk.push_op(Op::Const(c10));
    let jump_end = chunk.push_op(Op::Jump(0));
    let else_target = chunk.ops.len();
    chunk.ops[jump_if_not] = Op::JumpIfNot(else_target);
    chunk.push_op(Op::Const(c20));
    let end_target = chunk.ops.len();
    chunk.ops[jump_end] = Op::Jump(end_target);
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(10.0));
}

#[test]
fn loop_sum() {
    let mut chunk = Chunk::new();
    let c0 = chunk.add_const(ConstValue::F32(0.0));
    let c10 = chunk.add_const(ConstValue::F32(10.0));
    let c1 = chunk.add_const(ConstValue::F32(1.0));

    chunk.push_op(Op::Const(c0));
    chunk.push_op(Op::StoreLocal(0));
    chunk.push_op(Op::Const(c0));
    chunk.push_op(Op::StoreLocal(1));

    let loop_start = chunk.ops.len();
    chunk.push_op(Op::LoadLocal(1));
    chunk.push_op(Op::Const(c10));
    chunk.push_op(Op::cmp(ValType::I32, CmpOp::Lt));
    let loop_exit = chunk.push_op(Op::JumpIfNot(0));

    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::LoadLocal(1));
    chunk.push_op(Op::arith(ValType::I32, ArithOp::Add));
    chunk.push_op(Op::StoreLocal(0));

    chunk.push_op(Op::LoadLocal(1));
    chunk.push_op(Op::Const(c1));
    chunk.push_op(Op::arith(ValType::I32, ArithOp::Add));
    chunk.push_op(Op::StoreLocal(1));

    chunk.push_op(Op::Jump(loop_start));

    let loop_end = chunk.ops.len();
    chunk.ops[loop_exit] = Op::JumpIfNot(loop_end);

    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::Return);
    chunk.local_count = 2;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(45.0));
}

// ===== Host reflect field access =====

#[derive(Reflect)]
struct Health {
    value: f32,
    max: f32,
}

#[test]
fn host_field_access() {
    let mut health = Health {
        value: 75.0,
        max: 100.0,
    };
    let mut host = HostArena::new();
    let health_idx = host.insert_reflect(&mut health);

    let mut chunk = Chunk::new();
    let field_name = chunk.add_const(ConstValue::FieldName("value".into()));
    chunk.push_op(Op::GetField(field_name));
    chunk.push_op(Op::Return);

    let mut vm = Vm::new(vec![chunk], host);
    vm.push(Value::host_unknown(health_idx));
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(75.0));
}

#[test]
fn host_field_write() {
    let mut health = Health {
        value: 75.0,
        max: 100.0,
    };
    let mut host = HostArena::new();
    let health_idx = host.insert_reflect(&mut health);

    let mut chunk = Chunk::new();
    let field_value = chunk.add_const(ConstValue::FieldName("value".into()));
    let c42 = chunk.add_const(ConstValue::F32(42.0));

    chunk.push_op(Op::Const(c42));
    chunk.push_op(Op::SetField(field_value));
    chunk.push_op(Op::GetField(field_value));
    chunk.push_op(Op::Return);

    let mut vm = Vm::new(vec![chunk], host);
    vm.push(Value::host_unknown(health_idx));
    vm.push(Value::host_unknown(health_idx));
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(42.0));
    assert_eq!(health.value, 42.0);
}

// ===== Primitive method dispatch =====

#[test]
fn f32_sqrt() {
    let mut chunk = Chunk::new();
    let val = chunk.add_const(ConstValue::F32(9.0));
    let method = chunk.add_const(ConstValue::HostFnName("sqrt".into()));

    chunk.push_op(Op::Const(val));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 0,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(3.0));
}

#[test]
fn f32_abs() {
    let mut chunk = Chunk::new();
    let val = chunk.add_const(ConstValue::F32(-5.5));
    let method = chunk.add_const(ConstValue::HostFnName("abs".into()));

    chunk.push_op(Op::Const(val));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 0,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(5.5));
}

#[test]
fn f32_clamp() {
    let mut chunk = Chunk::new();
    let receiver = chunk.add_const(ConstValue::F32(15.0));
    let lo = chunk.add_const(ConstValue::F32(0.0));
    let hi = chunk.add_const(ConstValue::F32(10.0));
    let method = chunk.add_const(ConstValue::HostFnName("clamp".into()));

    chunk.push_op(Op::Const(receiver));
    chunk.push_op(Op::Const(lo));
    chunk.push_op(Op::Const(hi));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 2,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(10.0));
}

#[test]
fn i32_abs() {
    let mut chunk = Chunk::new();
    let val = chunk.add_const(ConstValue::I32(-42));
    let method = chunk.add_const(ConstValue::HostFnName("abs".into()));

    chunk.push_op(Op::Const(val));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 0,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_i32(), Some(42));
}

// ===== String operations =====

#[test]
fn string_len() {
    let mut chunk = Chunk::new();
    let val = chunk.add_const(ConstValue::String("hello".into()));
    let method = chunk.add_const(ConstValue::HostFnName("len".into()));

    chunk.push_op(Op::Const(val));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 0,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    match result {
        Value::U32(n) => assert_eq!(n, 5),
        other => panic!("expected U32(5), got {other:?}"),
    }
}

#[test]
fn string_to_uppercase() {
    let mut chunk = Chunk::new();
    let val = chunk.add_const(ConstValue::String("hello".into()));
    let method = chunk.add_const(ConstValue::HostFnName("to_uppercase".into()));

    chunk.push_op(Op::Const(val));
    chunk.push_op(Op::CallMethod {
        name: method,
        argc: 0,
    });
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    match result {
        Value::String(s) => assert_eq!(s.as_str(), "HELLO"),
        other => panic!("expected String(\"HELLO\"), got {other:?}"),
    }
}

// ===== Script struct operations =====

#[test]
fn struct_lit_and_field_access() {
    // struct Point { x: f32, y: f32 }
    // let p = Point { x: 1.0, y: 2.0 };
    // return p.x;
    let mut chunk = Chunk::new();
    let cx = chunk.add_const(ConstValue::F32(1.0));
    let cy = chunk.add_const(ConstValue::F32(2.0));
    let schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 100,
        field_names: vec!["x".into(), "y".into()],
    });
    let x_field = chunk.add_const(ConstValue::FieldName("x".into()));

    chunk.push_op(Op::Const(cx));
    chunk.push_op(Op::Const(cy));
    chunk.push_op(Op::StructLit {
        const_idx: schema,
        field_count: 2,
    });
    chunk.push_op(Op::StoreLocal(0));
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::StructGet(x_field));
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(1.0));
}

#[test]
fn struct_field_write() {
    // struct Point { x: f32, y: f32 }
    // let p = Point { x: 1.0, y: 2.0 };
    // p.x = 42.0;
    // return p.x;
    let mut chunk = Chunk::new();
    let cx = chunk.add_const(ConstValue::F32(1.0));
    let cy = chunk.add_const(ConstValue::F32(2.0));
    let schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 100,
        field_names: vec!["x".into(), "y".into()],
    });
    let c42 = chunk.add_const(ConstValue::F32(42.0));
    let x_field = chunk.add_const(ConstValue::FieldName("x".into()));

    chunk.push_op(Op::Const(cx));
    chunk.push_op(Op::Const(cy));
    chunk.push_op(Op::StructLit {
        const_idx: schema,
        field_count: 2,
    });
    chunk.push_op(Op::StoreLocal(0)); // p = Point { ... }
    // p.x = 42.0
    chunk.push_op(Op::LoadLocal(0)); // push p
    chunk.push_op(Op::Const(c42)); // push 42.0
    chunk.push_op(Op::StructSet(x_field)); // pop 42, pop p, set x=42, push p
    chunk.push_op(Op::StoreLocal(0)); // store modified p back
    // return p.x
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::StructGet(x_field));
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(42.0));
}

#[test]
fn nested_struct_field_access() {
    // struct Inner { val: f32 }
    // struct Outer { inner: Inner }
    // let o = Outer { inner: Inner { val: 99.0 } };
    // return o.inner.val;
    let mut chunk = Chunk::new();
    let c99 = chunk.add_const(ConstValue::F32(99.0));
    let inner_schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 101,
        field_names: vec!["val".into()],
    });
    let outer_schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 102,
        field_names: vec!["inner".into()],
    });
    let val_field = chunk.add_const(ConstValue::FieldName("val".into()));
    let inner_field = chunk.add_const(ConstValue::FieldName("inner".into()));

    // Construct Inner { val: 99.0 }
    chunk.push_op(Op::Const(c99));
    chunk.push_op(Op::StructLit {
        const_idx: inner_schema,
        field_count: 1,
    });
    // Construct Outer { inner: Inner { ... } }
    chunk.push_op(Op::StructLit {
        const_idx: outer_schema,
        field_count: 1,
    });
    chunk.push_op(Op::StoreLocal(0)); // o = Outer { ... }
    // o.inner.val
    chunk.push_op(Op::LoadLocal(0)); // push o
    chunk.push_op(Op::StructGet(inner_field)); // push o.inner
    chunk.push_op(Op::StructGet(val_field)); // push o.inner.val
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(99.0));
}

#[test]
fn nested_struct_field_write() {
    // struct Inner { val: f32 }
    // struct Outer { inner: Inner }
    // let o = Outer { inner: Inner { val: 1.0 } };
    // o.inner.val = 42.0;
    // return o.inner.val;
    let mut chunk = Chunk::new();
    let c1 = chunk.add_const(ConstValue::F32(1.0));
    let c42 = chunk.add_const(ConstValue::F32(42.0));
    let inner_schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 101,
        field_names: vec!["val".into()],
    });
    let outer_schema = chunk.add_const(ConstValue::StructSchema {
        type_id: 102,
        field_names: vec!["inner".into()],
    });
    let val_field = chunk.add_const(ConstValue::FieldName("val".into()));
    let inner_field = chunk.add_const(ConstValue::FieldName("inner".into()));

    // Construct Inner { val: 1.0 }
    chunk.push_op(Op::Const(c1));
    chunk.push_op(Op::StructLit {
        const_idx: inner_schema,
        field_count: 1,
    });
    // Construct Outer { inner: Inner { ... } }
    chunk.push_op(Op::StructLit {
        const_idx: outer_schema,
        field_count: 1,
    });
    chunk.push_op(Op::StoreLocal(0)); // o = Outer { ... }

    // o.inner.val = 42.0
    chunk.push_op(Op::LoadLocal(0)); // push o
    chunk.push_op(Op::StructGet(inner_field)); // push o.inner (Rc clone, shares data)
    chunk.push_op(Op::Const(c42)); // push 42.0
    chunk.push_op(Op::StructSet(val_field)); // set inner.val = 42 (modifies shared data!)
    chunk.push_op(Op::Pop); // discard returned struct

    // return o.inner.val
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::StructGet(inner_field));
    chunk.push_op(Op::StructGet(val_field));
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(42.0));
}

// ===== Enum operations =====

#[test]
fn enum_variant_and_unwrap() {
    // enum Option { Some(f32), None }
    // let x = Some(42.0);
    // match x {
    //   Some(v) => return v,
    //   None => return 0.0,
    // }
    // TypeId for Option = 200, Some = variant 0, None = variant 1
    let mut chunk = Chunk::new();
    // Push a pre-built enum value via vm.push(), then Return.
    chunk.push_op(Op::Return);
    chunk.local_count = 0;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    // Push a pre-built enum value
    vm.push(Value::enum_value(
        bs_vm::value::TypeId(200),
        0, // Some
        vec![Value::F32(42.0)],
    ));
    let result = vm.run().unwrap();
    // The Return op just returns whatever is on top — which is the enum value.
    // For a proper test we'd use EnumUnwrap, but let's test that separately.
    match result {
        Value::Enum(data) => {
            assert_eq!(data.variant_idx, 0);
            assert_eq!(data.payload().len(), 1);
            assert_eq!(data.payload()[0].as_f32(), Some(42.0));
        }
        other => panic!("expected Enum, got {other:?}"),
    }
}

#[test]
fn enum_unwrap_some() {
    // Push Some(42.0), EnumUnwrap variant 0 → should push 42.0
    let mut chunk = Chunk::new();
    chunk.push_op(Op::EnumUnwrap {
        variant_idx: 0,
        target: 3, // jump to fallback if not matching
    });
    chunk.push_op(Op::Return); // return unwrapped value
    let c0 = chunk.add_const(ConstValue::F32(0.0));
    chunk.push_op(Op::Const(c0)); // fallback
    chunk.push_op(Op::Return);
    chunk.local_count = 0;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    vm.push(Value::enum_value(
        bs_vm::value::TypeId(200),
        0, // Some
        vec![Value::F32(42.0)],
    ));
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(42.0));
}

#[test]
fn enum_unwrap_none_jumps() {
    // Push None (variant 1, no payload), EnumUnwrap variant 0 → should jump
    let mut chunk = Chunk::new();
    // If variant matches (won't happen), return inner.
    chunk.push_op(Op::EnumUnwrap {
        variant_idx: 0,
        target: 0,
    }); // will be patched
    let after_unwrap = chunk.ops.len();
    chunk.push_op(Op::Return); // return unwrapped value (won't reach)
    // Jump target — return 99.0
    let jump_target = chunk.ops.len();
    chunk.ops[0] = Op::EnumUnwrap {
        variant_idx: 0,
        target: jump_target,
    };
    let c99 = chunk.add_const(ConstValue::F32(99.0));
    chunk.push_op(Op::Const(c99));
    chunk.push_op(Op::Return);
    chunk.local_count = 0;
    let _ = after_unwrap;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    // Push None: variant 1, empty payload
    vm.push(Value::enum_value(
        bs_vm::value::TypeId(200),
        1, // None
        vec![],
    ));
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(99.0));
}

// ===== String concat =====

#[test]
fn string_concat() {
    // f"hello {name}" → concat("hello ", name)
    let mut chunk = Chunk::new();
    let text = chunk.add_const(ConstValue::String("hello ".into()));
    let name = chunk.add_const(ConstValue::String("world".into()));

    chunk.push_op(Op::Const(text));
    chunk.push_op(Op::Const(name));
    chunk.push_op(Op::StringConcat(2));
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    match result {
        Value::String(s) => assert_eq!(s.as_str(), "hello world"),
        other => panic!("expected String, got {other:?}"),
    }
}

#[test]
fn string_concat_with_number() {
    // f"value = {42}" → concat("value = ", 42)
    let mut chunk = Chunk::new();
    let text = chunk.add_const(ConstValue::String("value = ".into()));
    let num = chunk.add_const(ConstValue::I32(42));

    chunk.push_op(Op::Const(text));
    chunk.push_op(Op::Const(num));
    chunk.push_op(Op::StringConcat(2));
    chunk.push_op(Op::Return);

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    match result {
        Value::String(s) => assert_eq!(s.as_str(), "value = 42"),
        other => panic!("expected String, got {other:?}"),
    }
}

// ===== Tuple operations =====

#[test]
fn tuple_construct_and_access() {
    let mut chunk = Chunk::new();
    let c1 = chunk.add_const(ConstValue::F32(1.0));
    let c2 = chunk.add_const(ConstValue::F32(2.0));
    let c3 = chunk.add_const(ConstValue::F32(3.0));

    chunk.push_op(Op::Const(c1));
    chunk.push_op(Op::Const(c2));
    chunk.push_op(Op::Const(c3));
    chunk.push_op(Op::Tuple(3));
    chunk.push_op(Op::StoreLocal(0));
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::TupleGet(1)); // second element
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(2.0));
}

// ===== Function calls =====

#[test]
fn function_call() {
    // fn add(a, b) { return a + b; }
    // fn main() { return add(1.0, 2.0); }
    let mut add_chunk = Chunk::new();
    add_chunk.push_op(Op::LoadLocal(0));
    add_chunk.push_op(Op::LoadLocal(1));
    add_chunk.push_op(Op::arith(ValType::I32, ArithOp::Add));
    add_chunk.push_op(Op::Return);
    add_chunk.local_count = 2;

    let mut main_chunk = Chunk::new();
    let c1 = main_chunk.add_const(ConstValue::F32(1.0));
    let c2 = main_chunk.add_const(ConstValue::F32(2.0));
    main_chunk.push_op(Op::Const(c1));
    main_chunk.push_op(Op::Const(c2));
    main_chunk.push_op(Op::Call { fn_idx: 1, argc: 2 });
    main_chunk.push_op(Op::Return);
    main_chunk.local_count = 0;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![main_chunk, add_chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(3.0));
}

// ===== Array operations =====

#[test]
fn array_lit_and_access() {
    let mut chunk = Chunk::new();
    let c1 = chunk.add_const(ConstValue::F32(10.0));
    let c2 = chunk.add_const(ConstValue::F32(20.0));
    let c3 = chunk.add_const(ConstValue::F32(30.0));
    let idx1 = chunk.add_const(ConstValue::I32(1));

    chunk.push_op(Op::Const(c1));
    chunk.push_op(Op::Const(c2));
    chunk.push_op(Op::Const(c3));
    chunk.push_op(Op::ArrayLit(3));
    chunk.push_op(Op::StoreLocal(0));
    chunk.push_op(Op::LoadLocal(0));
    chunk.push_op(Op::Const(idx1));
    chunk.push_op(Op::ArrayGet);
    chunk.push_op(Op::Return);
    chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_f32(), Some(20.0));
}

// ===== Fibonacci (recursive function call) =====

#[test]
fn fibonacci_recursive() {
    // fn fib(n: i32) -> i32 {
    //     if n <= 1 { return n; }
    //     return fib(n-1) + fib(n-2);
    // }
    // fn main() { return fib(10); }

    // Chunk 0: main
    let mut main_chunk = Chunk::new();
    let c10 = main_chunk.add_const(ConstValue::I32(10));
    main_chunk.push_op(Op::Const(c10));
    main_chunk.push_op(Op::Call { fn_idx: 1, argc: 1 });
    main_chunk.push_op(Op::Return);
    main_chunk.local_count = 0;

    // Chunk 1: fib(n)
    let mut fib_chunk = Chunk::new();
    let c1 = fib_chunk.add_const(ConstValue::I32(1));
    let c2 = fib_chunk.add_const(ConstValue::I32(2));

    // if n <= 1
    fib_chunk.push_op(Op::LoadLocal(0));
    fib_chunk.push_op(Op::Const(c1));
    fib_chunk.push_op(Op::cmp(ValType::I32, CmpOp::Le));
    let jump_else = fib_chunk.push_op(Op::JumpIfNot(0));

    // then: return n
    fib_chunk.push_op(Op::LoadLocal(0));
    fib_chunk.push_op(Op::Return);

    // else: fib(n-1) + fib(n-2)
    let else_target = fib_chunk.ops.len();
    fib_chunk.ops[jump_else] = Op::JumpIfNot(else_target);

    fib_chunk.push_op(Op::LoadLocal(0));
    fib_chunk.push_op(Op::Const(c1));
    fib_chunk.push_op(Op::arith(ValType::I32, ArithOp::Sub));
    fib_chunk.push_op(Op::Call { fn_idx: 1, argc: 1 });

    fib_chunk.push_op(Op::LoadLocal(0));
    fib_chunk.push_op(Op::Const(c2));
    fib_chunk.push_op(Op::arith(ValType::I32, ArithOp::Sub));
    fib_chunk.push_op(Op::Call { fn_idx: 1, argc: 1 });

    fib_chunk.push_op(Op::arith(ValType::I32, ArithOp::Add));
    fib_chunk.push_op(Op::Return);
    fib_chunk.local_count = 1;

    let host = HostArena::new();
    let mut vm = Vm::new(vec![main_chunk, fib_chunk], host);
    let result = vm.run().unwrap();
    assert_eq!(result.as_i32(), Some(55));
}
