use std::collections::HashMap;
use crate::chunk::{Bytecode, Chunk, Op};
use crate::interpreter::{RuntimeError, MAX_FRAMES};
use crate::value::Value;

struct Frame { function: Option<usize>, ip: usize, base: usize }

pub fn run(bytecode: Bytecode) -> Result<(), RuntimeError> {
    let mut vm = Vm { bytecode, stack: Vec::new(), globals: HashMap::new(), frames: vec![Frame { function: None, ip: 0, base: 0 }] };
    vm.run()
}

struct Vm { bytecode: Bytecode, stack: Vec<Value>, globals: HashMap<String, Value>, frames: Vec<Frame> }

impl Vm {
    fn run(&mut self) -> Result<(), RuntimeError> {
        loop {
            let (func, ip, base) = {
                let frame = self.frame_mut();
                let info = (frame.function, frame.ip, frame.base);
                frame.ip += 1;
                info
            };

            let (op, line) = {
                let chunk = self.chunk(func);
                if ip >= chunk.code.len() { return Ok(()); }
                (chunk.code[ip], chunk.lines[ip])
            };

            match op {
                Op::Constant(i) => { let v = self.chunk(func).constants[i].clone(); self.stack.push(v); }
                Op::Nil => self.stack.push(Value::Nil),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Pop => { self.pop(); }
                Op::DefineGlobal(i) => { let n = self.name(func, i); let v = self.pop(); self.globals.insert(n, v); }
                Op::GetGlobal(i) => { let n = self.name(func, i); let v = self.globals.get(&n).cloned().ok_or_else(|| error(line, &format!("Variable '{}' is not defined.", n)))?; self.stack.push(v); }
                Op::SetGlobal(i) => { let n = self.name(func, i); let v = self.peek().clone(); if self.globals.contains_key(&n) { self.globals.insert(n, v); } else { return Err(error(line, &format!("Variable '{}' is not defined.", n))); } }
                Op::GetLocal(s) => { self.get_local(base, s); }
                Op::SetLocal(s) => { self.set_local(base, s); }
                Op::Equal => { let (a,b)=self.pop_two(); self.stack.push(Value::Bool(eq(&a,&b))); }
                Op::NotEqual => { let (a,b)=self.pop_two(); self.stack.push(Value::Bool(!eq(&a,&b))); }
                Op::Greater => self.compare(line, |a,b| a>b)?,
                Op::GreaterEqual => self.compare(line, |a,b| a>=b)?,
                Op::Less => self.compare(line, |a,b| a<b)?,
                Op::LessEqual => self.compare(line, |a,b| a<=b)?,
                Op::Add => { let (a,b)=self.pop_two(); match (a,b) { (Value::Number(x),Value::Number(y))=>self.stack.push(Value::Number(x+y)), (Value::Str(x),Value::Str(y))=>self.stack.push(Value::Str(format!("{}{}",x,y))), _=>return Err(error(line,"Operands must be two numbers or two strings.")) } }
                Op::Subtract => self.arith(line, |a,b| a-b)?,
                Op::Multiply => self.arith(line, |a,b| a*b)?,
                Op::Divide => { let (a,b)=self.numbers(line)?; if b==0.0 { return Err(error(line,"Division by zero.")); } self.stack.push(Value::Number(a/b)); }
                Op::Not => { let v=self.pop(); self.stack.push(Value::Bool(!v.is_truthy())); }
                Op::Negate => { match self.pop() { Value::Number(n)=>self.stack.push(Value::Number(-n)), _=>return Err(error(line,"Operand must be a number.")) } }
                Op::Print => { let v=self.pop(); println!("{}", v); }
                Op::Assert => {
                    if !self.peek().is_truthy() { return Err(error(line, "Assertion failed.")); }
                    self.pop();
                }
                Op::Jump(t) => self.frame_mut().ip = t,
                Op::JumpIfFalse(t) => { if !self.peek().is_truthy() { self.frame_mut().ip = t; } }
                Op::Call(argc) => self.call(argc, line)?,
                Op::Return => {
                    let result = self.pop();
                    let frame = self.frames.pop().unwrap();
                    if self.frames.is_empty() { return Ok(()); }
                    self.stack.truncate(frame.base);
                    self.stack.push(result);
                }
            }
        }
    }

    fn get_local(&mut self, base: usize, slot: usize) {
        let idx = base + slot;
        let v = self.stack.get(idx).cloned().unwrap_or(Value::Nil);
        self.stack.push(v);
    }

    fn set_local(&mut self, base: usize, slot: usize) {
        let idx = base + slot;
        let v = self.peek().clone();
        if idx < self.stack.len() {
            self.stack[idx] = v;
        }
    }

    fn call(&mut self, argc: usize, line: usize) -> Result<(), RuntimeError> {
        // The bottom frame is the script, not a call; count only active calls so the
        // limit matches the tree-walking interpreter.
        if self.frames.len() - 1 >= MAX_FRAMES { return Err(error(line, "Stack overflow.")); }
        let ci = self.stack.len() - argc - 1;
        let callee = self.stack[ci].clone();
        match callee {
            Value::Function { index, .. } => {
                let f = &self.bytecode.functions[index];
                if argc != f.arity { return Err(error(line, &format!("Expected {} arguments but got {}.", f.arity, argc))); }
                self.frames.push(Frame { function: Some(index), ip: 0, base: ci });
                Ok(())
            }
            _ => Err(error(line, "This value is not a function.")),
        }
    }

    fn chunk(&self, f: Option<usize>) -> &Chunk { match f { None=>&self.bytecode.script, Some(i)=>&self.bytecode.functions[i] } }
    fn name(&self, f: Option<usize>, i: usize) -> String { self.chunk(f).constants[i].to_string() }
    fn frame_mut(&mut self) -> &mut Frame { self.frames.last_mut().unwrap() }
    fn pop(&mut self) -> Value { self.stack.pop().unwrap() }
    fn peek(&self) -> &Value { self.stack.last().unwrap() }
    fn pop_two(&mut self) -> (Value,Value) { let b=self.pop(); let a=self.pop(); (a,b) }
    fn numbers(&mut self, line: usize) -> Result<(f64,f64), RuntimeError> { match self.pop_two() { (Value::Number(a),Value::Number(b))=>Ok((a,b)), _=>Err(error(line,"Operands must be numbers.")) } }
    fn arith(&mut self, line: usize, f: fn(f64,f64)->f64) -> Result<(),RuntimeError> { let (a,b)=self.numbers(line)?; self.stack.push(Value::Number(f(a,b))); Ok(()) }
    fn compare(&mut self, line: usize, f: fn(f64,f64)->bool) -> Result<(),RuntimeError> { let (a,b)=self.numbers(line)?; self.stack.push(Value::Bool(f(a,b))); Ok(()) }
}

fn eq(a: &Value, b: &Value) -> bool {
    match (a,b) { (Value::Nil,Value::Nil)=>true, (Value::Bool(x),Value::Bool(y))=>x==y, (Value::Number(x),Value::Number(y))=>x==y, (Value::Str(x),Value::Str(y))=>x==y, _=>false }
}
fn error(line: usize, msg: &str) -> RuntimeError { RuntimeError { line, message: msg.to_string() } }