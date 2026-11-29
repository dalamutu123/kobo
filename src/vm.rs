use std::collections::HashMap;

use crate::chunk::{Bytecode, Chunk, Op};
// Shared with the tree-walker: both engines must print the same thing (spec section 6.1).
use crate::interpreter::{RuntimeError, MAX_FRAMES};
use crate::value::Value;

/// One active call: its chunk, how far through it is, and where its slice of the stack
/// begins. Nothing else, because Kobo has no closures.
struct Frame {
    /// An index into `Bytecode::functions`, or `None` for the script itself.
    function: Option<usize>,
    ip: usize,
    /// Stack index of local slot 0. The callee's own value sits just below it.
    base: usize,
}

/// Run compiled bytecode. The VM takes ownership; nothing needs the chunks afterwards.
pub fn run(bytecode: Bytecode) -> Result<(), RuntimeError> {
    let mut vm = Vm {
        bytecode,
        stack: Vec::new(),
        globals: HashMap::new(),
        frames: vec![Frame {
            function: None,
            ip: 0,
            base: 0,
        }],
    };
    vm.run()
}

struct Vm {
    bytecode: Bytecode,
    /// Values in flight and the locals of every active call, in one vector.
    stack: Vec<Value>,
    globals: HashMap<String, Value>,
    frames: Vec<Frame>,
}

impl Vm {
    fn run(&mut self) -> Result<(), RuntimeError> {
        loop {
            let (func_idx, ip, base) = {
                let frame = self.frame_mut();
                let info = (frame.function, frame.ip, frame.base);
                frame.ip += 1;
                info
            };

            let (op, line) = {
                let chunk = self.chunk(func_idx);
                if ip >= chunk.code.len() {
                    return Ok(()); // Should not happen if bytecode is well-formed
                }
                (chunk.code[ip], chunk.lines[ip])
            };

            match op {
                Op::Constant(idx) => {
                    let value = self.chunk(func_idx).constants[idx].clone();
                    self.stack.push(value);
                }
                Op::Nil => self.stack.push(Value::Nil),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Pop => {
                    self.pop();
                }
                Op::DefineGlobal(idx) => {
                    let name = self.name(func_idx, idx);
                    let value = self.pop();
                    self.globals.insert(name, value);
                }
                Op::GetGlobal(idx) => {
                    let name = self.name(func_idx, idx);
                    let value = self.globals.get(&name).cloned().ok_or_else(|| {
                        error(line, &format!("Variable '{}' is not defined.", name))
                    })?;
                    self.stack.push(value);
                }
                Op::SetGlobal(idx) => {
                    let name = self.name(func_idx, idx);
                    let value = self.peek().clone();
                    if self.globals.contains_key(&name) {
                        self.globals.insert(name, value);
                    } else {
                        return Err(error(line, &format!("Variable '{}' is not defined.", name)));
                    }
                }
                Op::GetLocal(slot) => {
                    let value = self.stack[base + slot].clone();
                    self.stack.push(value);
                }
                Op::SetLocal(slot) => {
                    let value = self.peek().clone();
                    self.stack[base + slot] = value;
                }
                Op::Equal => {
                    let (a, b) = self.pop_two();
                    self.stack.push(Value::Bool(values_equal(&a, &b)));
                }
                Op::NotEqual => {
                    let (a, b) = self.pop_two();
                    self.stack.push(Value::Bool(!values_equal(&a, &b)));
                }
                Op::Greater => {
                    self.compare(line, |a, b| a > b)?;
                }
                Op::GreaterEqual => {
                    self.compare(line, |a, b| a >= b)?;
                }
                Op::Less => {
                    self.compare(line, |a, b| a < b)?;
                }
                Op::LessEqual => {
                    self.compare(line, |a, b| a <= b)?;
                }
                Op::Add => {
                    let (a, b) = self.pop_two();
                    match (a, b) {
                        (Value::Number(x), Value::Number(y)) => {
                            self.stack.push(Value::Number(x + y));
                        }
                        (Value::Str(x), Value::Str(y)) => {
                            self.stack.push(Value::Str(format!("{}{}", x, y)));
                        }
                        _ => return Err(error(line, "Operands must be two numbers or two strings.")),
                    }
                }
                Op::Subtract => {
                    self.arith(line, |a, b| a - b)?;
                }
                Op::Multiply => {
                    self.arith(line, |a, b| a * b)?;
                }
                Op::Divide => {
                    let (a, b) = self.numbers(line)?;
                    if b == 0.0 {
                        return Err(error(line, "Division by zero."));
                    }
                    self.stack.push(Value::Number(a / b));
                }
                Op::Not => {
                    let value = self.pop();
                    self.stack.push(Value::Bool(!value.is_truthy()));
                }
                Op::Negate => {
                    match self.pop() {
                        Value::Number(n) => self.stack.push(Value::Number(-n)),
                        _ => return Err(error(line, "Operand must be a number.")),
                    }
                }
                Op::Print => {
                    let value = self.pop();
                    println!("{}", value);
                }
                Op::Jump(target) => {
                    self.frame_mut().ip = target;
                }
                Op::JumpIfFalse(target) => {
                    if !self.peek().is_truthy() {
                        self.frame_mut().ip = target;
                    }
                }
                Op::Call(argc) => {
                    self.call(argc, line)?;
                }
                Op::Return => {
                    let result = self.pop();
                    self.frames.pop();
                    if self.frames.is_empty() {
                        // Script finished
                        return Ok(());
                    }
                    // Function call: push return value
                    self.stack.push(result);
                }
            }
        }
    }

    /// The callee sits under its arguments, and the arguments are already where the new
    /// frame's slots need them. Nothing is moved.
    fn call(&mut self, argc: usize, line: usize) -> Result<(), RuntimeError> {
        if self.frames.len() >= MAX_FRAMES {
            return Err(error(line, "Stack overflow."));
        }
        // The callee is at stack[stack.len() - argc - 1]
        let callee_idx = self.stack.len() - argc - 1;
        let callee = self.stack[callee_idx].clone();

        match callee {
            Value::Function { index, .. } => {
                let func = &self.bytecode.functions[index];
                if argc != func.arity {
                    return Err(error(
                        line,
                        &format!(
                            "Expected {} arguments but got {}.",
                            func.arity, argc
                        ),
                    ));
                }
                // New frame: base points to the callee's slot (which is argc slots below top)
                let base = self.stack.len() - argc - 1;
                self.frames.push(Frame {
                    function: Some(index),
                    ip: 0,
                    base,
                });
                Ok(())
            }
            _ => Err(error(line, "This value is not a function.")),
        }
    }

    // --- primitives -------------------------------------------------------------------


    fn chunk(&self, function: Option<usize>) -> &Chunk {
        match function {
            None => &self.bytecode.script,
            Some(i) => &self.bytecode.functions[i],
        }
    }

    fn name(&self, function: Option<usize>, index: usize) -> String {
        self.chunk(function).constants[index].to_string()
    }

    fn frame(&self) -> &Frame {
        self.frames.last().expect("a frame is always running")
    }

    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a frame is always running")
    }

    fn pop(&mut self) -> Value {
        self.stack.pop().expect("the compiler balances the stack")
    }

    fn peek(&self) -> &Value {
        self.stack.last().expect("the compiler balances the stack")
    }

    fn pop_two(&mut self) -> (Value, Value) {
        let b = self.pop();
        let a = self.pop();
        (a, b)
    }

    fn binary_value(&mut self, f: fn(Value, Value) -> Value) {
        let (a, b) = self.pop_two();
        self.stack.push(f(a, b));
    }

    fn numbers(&mut self, line: usize) -> Result<(f64, f64), RuntimeError> {
        match self.pop_two() {
            (Value::Number(a), Value::Number(b)) => Ok((a, b)),
            _ => Err(error(line, "Operands must be numbers.")),
        }
    }

    fn arith(&mut self, line: usize, f: fn(f64, f64) -> f64) -> Result<(), RuntimeError> {
        let (a, b) = self.numbers(line)?;
        self.stack.push(Value::Number(f(a, b)));
        Ok(())
    }

    fn compare(&mut self, line: usize, f: fn(f64, f64) -> bool) -> Result<(), RuntimeError> {
        let (a, b) = self.numbers(line)?;
        self.stack.push(Value::Bool(f(a, b)));
        Ok(())
    }
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::Str(a), Value::Str(b)) => a == b,
        _ => false,
    }
}

fn undefined(line: usize, name: &str) -> RuntimeError {
    error(line, &format!("Variable '{}' is not defined.", name))
}

fn error(line: usize, message: &str) -> RuntimeError {
    RuntimeError {
        line,
        message: message.to_string(),
    }
}
