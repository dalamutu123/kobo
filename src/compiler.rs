use crate::ast::{Expr, Program, Resolved, Stmt};
use crate::chunk::{Bytecode, Chunk, Op};
use crate::token::TokenType;
use crate::value::Value;

pub fn compile(program: &Program) -> Bytecode {
    let functions = program.functions.iter().map(|f| {
        let mut c = Compiler::new(Chunk::new(f.name.clone(), f.params.len()), program);
        c.in_function = true;
        c.statements(&f.body);
        c.finish(f.line)
    }).collect();
    let mut script = Compiler::new(Chunk::new("script".to_string(), 0), program);
    script.statements(&program.stmts);
    let line = script.chunk.last_line();
    Bytecode { script: script.finish(line), functions }
}

struct Compiler<'a> { chunk: Chunk, program: &'a Program, in_function: bool }

impl<'a> Compiler<'a> {
    fn new(chunk: Chunk, program: &'a Program) -> Self { Compiler { chunk, program, in_function: false } }

    fn finish(mut self, line: usize) -> Chunk {
        self.chunk.write(Op::Nil, line);
        self.chunk.write(Op::Return, line);
        self.chunk
    }

    fn statements(&mut self, stmts: &[Stmt]) { for s in stmts { self.statement(s); } }

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Expression(e) => { self.expression(e); self.chunk.write(Op::Pop, line_of(e)); }
            Stmt::Print(e) => { self.expression(e); self.chunk.write(Op::Print, line_of(e)); }
            Stmt::Var { name, initialiser, slot } => {
                if let Some(init) = initialiser { self.expression(init); }
                else { self.chunk.write(Op::Nil, name.line); }
                self.declare(&name.lexeme, *slot, name.line);
            }
            Stmt::Block { body, locals } => {
                self.statements(body);
                self.end_scope(*locals);
            }
            Stmt::If { condition, then_branch, else_branch } => {
                let cl = line_of(condition);
                self.expression(condition);
                let jf = self.chunk.write(Op::JumpIfFalse(0), cl);
                self.chunk.write(Op::Pop, cl);
                self.statement(then_branch);
                // The false path jumps over the `Pop` that the true path already did:
                // both paths pop the condition, and the true path must not run the
                // false path's `Pop` as well.
                let jo = self.chunk.write(Op::Jump(0), cl);
                self.patch(jf);
                self.chunk.write(Op::Pop, cl);
                if let Some(alt) = else_branch {
                    self.statement(alt);
                }
                self.patch(jo);
            }
            Stmt::While { condition, body } => {
                let start = self.chunk.code.len();
                let cl = line_of(condition);
                self.expression(condition);
                let jf = self.chunk.write(Op::JumpIfFalse(0), cl);
                self.chunk.write(Op::Pop, cl);
                self.statement(body);
                self.chunk.write(Op::Jump(start), cl);
                self.patch(jf); self.chunk.write(Op::Pop, cl);
            }
            Stmt::Function { index, name, slot } => {
                let line = self.program.functions[*index].line;
                let ci = self.chunk.constant(Value::Function { index: *index, name: name.clone() });
                self.chunk.write(Op::Constant(ci), line);
                self.declare(name, *slot, line);
            }
            Stmt::Return(v) => {
                if let Some(e) = v { self.expression(e); self.chunk.write(Op::Return, line_of(e)); }
                else { self.chunk.write(Op::Nil, 1); self.chunk.write(Op::Return, 1); }
            }
            Stmt::Assert { expr, line } => {
                self.expression(expr);
                self.chunk.write(Op::Assert, *line);
            }
        }
    }

    fn expression(&mut self, expr: &Expr) -> usize {
        let line = line_of(expr);
        match expr {
            Expr::Literal { value, .. } => { let ci = self.chunk.constant(value.clone()); self.chunk.write(Op::Constant(ci), line); }
            Expr::Grouping(e) => { self.expression(e); }
            Expr::Variable { name, at } => match at {
                Resolved::Global => { let ci = self.name_constant(&name.lexeme); self.chunk.write(Op::GetGlobal(ci), line); }
                Resolved::Local { slot, .. } => { let s = self.local_slot(*slot); self.chunk.write(Op::GetLocal(s), line); }
            },
            Expr::Assign { name, value, at } => {
                self.expression(value);
                match at {
                    Resolved::Global => { let ci = self.name_constant(&name.lexeme); self.chunk.write(Op::SetGlobal(ci), line); }
                    Resolved::Local { slot, .. } => { let s = self.local_slot(*slot); self.chunk.write(Op::SetLocal(s), line); }
                }
            }
            Expr::Call { callee, paren, args } => { self.expression(callee); for a in args { self.expression(a); } self.chunk.write(Op::Call(args.len()), paren.line); }
            Expr::Unary { op, right } => {
                self.expression(right);
                match op.kind {
                    TokenType::Minus => { self.chunk.write(Op::Negate, line); }
                    TokenType::Bang => { self.chunk.write(Op::Not, line); }
                    _ => unreachable!(),
                }
            }
            Expr::Binary { left, op, right } => {
                self.expression(left);
                self.expression(right);
                match op.kind {
                    TokenType::Plus => { self.chunk.write(Op::Add, line); }
                    TokenType::Minus => { self.chunk.write(Op::Subtract, line); }
                    TokenType::Star => { self.chunk.write(Op::Multiply, line); }
                    TokenType::Slash => { self.chunk.write(Op::Divide, line); }
                    TokenType::Greater => { self.chunk.write(Op::Greater, line); }
                    TokenType::GreaterEqual => { self.chunk.write(Op::GreaterEqual, line); }
                    TokenType::Less => { self.chunk.write(Op::Less, line); }
                    TokenType::LessEqual => { self.chunk.write(Op::LessEqual, line); }
                    TokenType::EqualEqual => { self.chunk.write(Op::Equal, line); }
                    TokenType::BangEqual => { self.chunk.write(Op::NotEqual, line); }
                    _ => unreachable!(),
                }
            }
            Expr::Logical { left, op, right } => {
                self.expression(left);
                match op.kind {
                    TokenType::And => {
                        let j = self.chunk.write(Op::JumpIfFalse(0), line);
                        self.chunk.write(Op::Pop, line);
                        self.expression(right);
                        self.patch(j);
                    }
                    TokenType::Or => {
                        // If the left operand is truthy the whole expression is the left
                        // operand and the right one must not run.
                        let to_right = self.chunk.write(Op::JumpIfFalse(0), line);
                        let end = self.chunk.write(Op::Jump(0), line);
                        self.patch(to_right);
                        self.chunk.write(Op::Pop, line);
                        self.expression(right);
                        self.patch(end);
                    }
                    _ => unreachable!(),
                }
            }
        }
        line
    }

    fn declare(&mut self, name: &str, slot: Option<usize>, line: usize) {
        match slot {
            // A local's initialiser is already sitting on top of the stack, which is the
            // slot the resolver picked for it: leave it there.
            Some(_) => {}
            None => {
                let ci = self.name_constant(name);
                self.chunk.write(Op::DefineGlobal(ci), line);
            }
        }
    }

    fn name_constant(&mut self, name: &str) -> usize { self.chunk.constant(Value::Str(name.to_string())) }

    fn local_slot(&self, slot: usize) -> usize { if self.in_function { slot + 1 } else { slot } }

    fn end_scope(&mut self, locals: usize) {
        let line = self.chunk.last_line();
        for _ in 0..locals {
            self.chunk.write(Op::Pop, line);
        }
    }

    fn patch(&mut self, at: usize) {
        let target = self.chunk.code.len();
        if let Op::JumpIfFalse(_) | Op::Jump(_) = self.chunk.code[at] {
            self.chunk.code[at] = match self.chunk.code[at] { Op::JumpIfFalse(_)=>Op::JumpIfFalse(target), Op::Jump(_)=>Op::Jump(target), _=>unreachable!() };
        }
    }
}

fn line_of(expr: &Expr) -> usize {
    match expr {
        Expr::Literal { line, .. } => *line,
        Expr::Grouping(e) => line_of(e),
        Expr::Variable { name, .. } => name.line,
        Expr::Assign { name, .. } => name.line,
        Expr::Call { paren, .. } => paren.line,
        Expr::Unary { op, .. } => op.line,
        Expr::Binary { op, .. } => op.line,
        Expr::Logical { op, .. } => op.line,
    }
}
