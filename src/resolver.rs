use crate::ast::{Expr, Function, Program, Resolved, Stmt};

pub fn resolve(program: &mut Program) {
    let mut resolver = Resolver::default();
    for f in &mut program.functions {
        resolver.begin_frame(1);
        for param in &f.params {
            resolver.declare(param);
            resolver.define(param);
        }
        resolver.statements(&mut f.body);
    }
    resolver.begin_frame(0);
    resolver.statements(&mut program.stmts);
}

struct Local { name: String, scope: usize, initialised: bool }

#[derive(Default)]
struct Resolver {
    locals: Vec<Local>,
    depth: usize,
}

impl Resolver {
    fn begin_frame(&mut self, depth: usize) {
        self.locals.clear();
        self.depth = depth;
    }

    fn end_scope(&mut self) -> usize {
        let start = self.locals.len();
        self.locals.retain(|l| l.scope < self.depth);
        let count = start - self.locals.len();
        self.depth -= 1;
        count
    }

    fn declare(&mut self, name: &str) {
        if self.depth == 0 {
            // At the top level of the script a declaration is a global, not a stack local.
            return;
        }
        self.locals.push(Local { name: name.to_string(), scope: self.depth, initialised: false });
    }

    fn define(&mut self, name: &str) -> Option<usize> {
        if self.depth == 0 {
            for local in self.locals.iter_mut().rev() {
                if local.name == name && !local.initialised && local.scope == 0 {
                    local.initialised = true; break;
                }
            }
            None
        } else {
            for (i, local) in self.locals.iter_mut().enumerate().rev() {
                if local.name == name && !local.initialised && local.scope == self.depth {
                    local.initialised = true;
                    return Some(i);
                }
            }
            None
        }
    }

    fn lookup(&self, name: &str) -> Resolved {
        for (i, local) in self.locals.iter().enumerate().rev() {
            if local.name == name {
                if !local.initialised { continue; }
                return Resolved::Local { depth: self.depth - local.scope, slot: i };
            }
        }
        Resolved::Global
    }

    fn statements(&mut self, stmts: &mut [Stmt]) { for s in stmts { self.statement(s); } }

    fn statement(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Expression(e) | Stmt::Print(e) => self.expression(e),
            Stmt::Var { name, initialiser, slot } => {
                self.declare(&name.lexeme);
                if let Some(e) = initialiser { self.expression(e); }
                *slot = self.define(&name.lexeme);
            }
            Stmt::Block { body, locals } => {
                self.depth += 1;
                self.statements(body);
                *locals = self.end_scope();
            }
            Stmt::If { condition, then_branch, else_branch } => {
                self.expression(condition);
                self.statement(then_branch);
                if let Some(alt) = else_branch { self.statement(alt); }
            }
            Stmt::While { condition, body } => {
                self.expression(condition);
                self.statement(body);
            }
            Stmt::Function { name, slot, .. } => {
                self.declare(name); *slot = self.define(name);
            }
            Stmt::Return(v) => { if let Some(e) = v { self.expression(e); } }
            Stmt::Assert { expr, .. } => self.expression(expr),
        }
    }

    fn expression(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Literal { .. } => {}
            Expr::Grouping(e) => self.expression(e),
            Expr::Variable { name, at } => *at = self.lookup(&name.lexeme),
            Expr::Assign { name, value, at } => { self.expression(value); *at = self.lookup(&name.lexeme); }
            Expr::Call { callee, args, .. } => { self.expression(callee); for a in args { self.expression(a); } }
            Expr::Unary { right, .. } => self.expression(right),
            Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
                self.expression(left); self.expression(right);
            }
        }
    }
}