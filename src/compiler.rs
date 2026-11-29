use crate::ast::{Expr, Program, Resolved, Stmt};
use crate::chunk::{Bytecode, Chunk, Op};
use crate::token::TokenType;
use crate::value::Value;

/// AST to bytecode in one pass. Local slots come from `resolver.rs`, which has already
/// written them into the tree.
pub fn compile(program: &Program) -> Bytecode {
    let functions = program
        .functions
        .iter()
        .map(|f| {
            // Parameters are the frame's first locals, so argument `i` is already in
            // slot `i` when the body starts.
            let mut c = Compiler::new(Chunk::new(f.name.clone(), f.params.len()), program);
            c.in_function = true;
            c.statements(&f.body);
            c.finish(f.line)
        })
        .collect();

    let mut script = Compiler::new(Chunk::new("script".to_string(), 0), program);
    script.statements(&program.stmts);
    let line = script.chunk.last_line();
    Bytecode {
        script: script.finish(line),
        functions,
    }
}

struct Compiler<'a> {
    chunk: Chunk,
    program: &'a Program,
    /// A function body's declarations are locals even at its outermost level; the
    /// script's are globals.
    in_function: bool,
}

impl<'a> Compiler<'a> {
    fn new(chunk: Chunk, program: &'a Program) -> Self {
        Compiler {
            chunk,
            program,
            in_function: false,
        }
    }

    /// Every chunk ends by returning `nil`, so falling off the end of a function returns
    /// `nil` (spec section 4.3).
    fn finish(mut self, line: usize) -> Chunk {
        self.chunk.write(Op::Nil, line);
        self.chunk.write(Op::Return, line);
        self.chunk
    }

    fn statements(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.statement(stmt);
        }
    }

    // --- statements -------------------------------------------------------------------

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Expression(e) => {
                self.expression(e);
                self.chunk.write(Op::Pop, expr_line(e));
            }
            Stmt::Print(e) => {
                self.expression(e);
                self.chunk.write(Op::Print, expr_line(e));
            }
            Stmt::Var { name, initialiser, slot } => {
                if let Some(init) = initialiser {
                    self.expression(init);
                } else {
                    self.chunk.write(Op::Nil, name.line);
                }
                self.declare(&name.lexeme, *slot, name.line);
            }
            Stmt::Block { body, locals } => {
                self.statements(body);
                self.end_scope(*locals);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond_line = expr_line(condition);
                self.expression(condition);
                let jump_if_false = self.chunk.write(Op::JumpIfFalse(0), cond_line);
                self.chunk.write(Op::Pop, cond_line);
                self.statement(then_branch);
                if else_branch.is_some() {
                    let jump_over = self.chunk.write(Op::Jump(0), cond_line);
                    self.patch(jump_if_false);
                    self.chunk.write(Op::Pop, cond_line);
                    self.statement(else_branch.as_ref().unwrap());
                    self.patch(jump_over);
                } else {
                    self.patch(jump_if_false);
                    self.chunk.write(Op::Pop, cond_line);
                }
            }
            Stmt::While { condition, body } => {
                let loop_start = self.chunk.code.len();
                let cond_line = expr_line(condition);
                self.expression(condition);
                let jump_if_false = self.chunk.write(Op::JumpIfFalse(0), cond_line);
                self.chunk.write(Op::Pop, cond_line);
                self.statement(body);
                self.chunk.write(Op::Jump(loop_start), cond_line);
                self.patch(jump_if_false);
                self.chunk.write(Op::Pop, cond_line);
            }
            Stmt::Function { index, name, slot } => {
                let const_idx = self.chunk.constant(Value::Function {
                    index: *index,
                    name: name.clone(),
                });

                let line = self.program.functions[*index].line;

                self.chunk.write(Op::Constant(const_idx), line);
                self.declare(name, *slot, line);
            
            }
            Stmt::Return(value) => {
                if let Some(e) = value {
                    self.expression(e);
                    self.chunk.write(Op::Return, expr_line(e));
                } else {
                    self.chunk.write(Op::Nil, 1);
                    self.chunk.write(Op::Return, 1);
                }
            }
        }
    }

    // --- expressions ------------------------------------------------------------------

    /// Emit `expr`, and return the line for the caller's next instruction.
    fn expression(&mut self, expr: &Expr) -> usize {
        let line = expr_line(expr);
        match expr {
            Expr::Literal { value, .. } => {
                let const_idx = self.chunk.constant(value.clone());
                self.chunk.write(Op::Constant(const_idx), line);
            }
            Expr::Grouping(inner) => {
                self.expression(inner);
            }
            Expr::Variable { name, at } => match at {
                Resolved::Global => {
                    let const_idx = self.name_constant(&name.lexeme);
                    self.chunk.write(Op::GetGlobal(const_idx), line);
                }
                Resolved::Local { depth: _, slot } => {
                    self.chunk.write(Op::GetLocal(*slot), line);
                }
            },
            Expr::Assign { name, value, at } => {
                self.expression(value);
                match at {
                    Resolved::Global => {
                        let const_idx = self.name_constant(&name.lexeme);
                        self.chunk.write(Op::SetGlobal(const_idx), line);
                    }
                    Resolved::Local { depth: _, slot } => {
                        self.chunk.write(Op::SetLocal(*slot), line);
                    }
                }
            }
            Expr::Call { callee, paren, args } => {
                self.expression(callee);
                for arg in args {
                    self.expression(arg);
                }
                self.chunk.write(Op::Call(args.len()), paren.line);
            }
            Expr::Unary { op, right } => {
                self.expression(right);
                match op.kind {
                    TokenType::Minus => self.chunk.write(Op::Negate, line),
                    TokenType::Bang => self.chunk.write(Op::Not, line),
                    _ => unreachable!(),
                };
            }
            Expr::Binary { left, op, right } => {
                self.expression(left);
                self.expression(right);
                match op.kind {
                    TokenType::Plus => self.chunk.write(Op::Add, line),
                    TokenType::Minus => self.chunk.write(Op::Subtract, line),
                    TokenType::Star => self.chunk.write(Op::Multiply, line),
                    TokenType::Slash => self.chunk.write(Op::Divide, line),
                    TokenType::Greater => self.chunk.write(Op::Greater, line),
                    TokenType::GreaterEqual => self.chunk.write(Op::GreaterEqual, line),
                    TokenType::Less => self.chunk.write(Op::Less, line),
                    TokenType::LessEqual => self.chunk.write(Op::LessEqual, line),
                    TokenType::EqualEqual => self.chunk.write(Op::Equal, line),
                    TokenType::BangEqual => self.chunk.write(Op::NotEqual, line),
                    _ => unreachable!(),
                };
            }
            Expr::Logical { left, op, right } => {
                self.expression(left);
                match op.kind {
                    TokenType::Or => {
                        let jump_if_false = self.chunk.write(Op::JumpIfFalse(0), line);
                        let jump_over_right = self.chunk.write(Op::Jump(0), line);

                        self.patch(jump_if_false);
                        self.chunk.write(Op::Pop, line);
                        self.expression(right);
                        self.patch(jump_over_right);
                    }
                    TokenType::And => {
                        let jump = self.chunk.write(Op::JumpIfFalse(0), line);
                        self.chunk.write(Op::Pop, line);
                        self.expression(right);
                        self.patch(jump);
                    }
                    _ => unreachable!(),
                }
            }
        }
        line
    }

    // --- names ------------------------------------------------------------------------

    /// A global is written into the globals map. A local is already on the stack in the
    /// slot the resolver gave it, so declaring one emits nothing.
    fn declare(&mut self, name: &str, slot: Option<usize>, line: usize) {
        if slot.is_none() {
            let const_idx = self.name_constant(name);
            self.chunk.write(Op::DefineGlobal(const_idx), line);
        }
    }

    fn name_constant(&mut self, name: &str) -> usize {
        self.chunk.constant(Value::Str(name.to_string()))
    }

    /// Leaving a scope pops its locals, one `Pop` each; the count is on the `Block`.
    fn end_scope(&mut self, locals: usize) {
        for _ in 0..locals {
            self.chunk.write(Op::Pop, self.chunk.last_line());
        }
    }

    fn patch(&mut self, at: usize) {
        let target = self.chunk.code.len();
        if let Op::JumpIfFalse(_) | Op::Jump(_) = self.chunk.code[at] {
            self.chunk.code[at] = match self.chunk.code[at] {
                Op::JumpIfFalse(_) => Op::JumpIfFalse(target),
                Op::Jump(_) => Op::Jump(target),
                _ => unreachable!(),
            };
        }
      }
}

    


fn expr_line(expr: &Expr) -> usize {
    match expr {
        Expr::Literal { line, .. } => *line,
        Expr::Grouping(e) => expr_line(e),
        Expr::Variable { name, .. } => name.line,
        Expr::Assign { name, .. } => name.line,
        Expr::Call { paren, .. } => paren.line,
        Expr::Unary { op, .. } => op.line,
        Expr::Binary { op, .. } => op.line,
        Expr::Logical { op, .. } => op.line,
    }
}