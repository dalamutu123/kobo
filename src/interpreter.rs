use crate::ast::{Expr, Program, Resolved, Stmt};
use crate::environment::Environment;
use crate::token::{Token, TokenType};
use crate::value::Value;

pub struct RuntimeError {
    pub line: usize,
    pub message: String,
}

/// Why a statement stopped early: a runtime error unwinding to `main`, or a `return`
/// unwinding to its call.
enum Flow {
    Error(RuntimeError),
    Return(Value),
}

type Exec<T> = Result<T, Flow>;

/// Kobo's call stack is Rust's, and overflowing it aborts with no message, so calls are
/// capped (spec section 5.1). The measured limit here is near 1,500; 500 leaves room for
/// a deeply nested expression inside every frame.
pub const MAX_FRAMES: usize = 500;

pub fn interpret(program: &Program) -> Result<(), RuntimeError> {
    // The tree walk uses Rust's own call stack, so give it a generous one. The explicit
    // MAX_FRAMES check below then decides where "Stack overflow." is reported, exactly
    // as it does on the VM.
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn_scoped(s, || interpret_on_big_stack(program))
            .expect("could not start interpreter thread")
            .join()
            .unwrap_or_else(|_| panic!("interpreter thread panicked"))
    })
}

fn interpret_on_big_stack(program: &Program) -> Result<(), RuntimeError> {
    let mut env = Environment::new();
    for stmt in &program.stmts {
        match execute(stmt, &mut env, program) {
            Ok(()) => {}
            // `return` outside any function ends the program (spec section 3.1).
            Err(Flow::Return(_)) => return Ok(()),
            Err(Flow::Error(e)) => return Err(e),
        }
    }
    Ok(())
}

fn execute(stmt: &Stmt, env: &mut Environment, program: &Program) -> Exec<()> {
    match stmt {
        Stmt::Expression(e) => {
            evaluate(e, env, program)?;
            Ok(())
        }
        Stmt::Print(e) => {
            let value = evaluate(e, env, program)?;
            println!("{}", value);
            Ok(())
        }
        Stmt::Var { name, initialiser, slot } => {
            let value = match initialiser {
                Some(e) => evaluate(e, env, program)?,
                None => Value::Nil,
            };
            // Bind in the current scope (resolver already determined slot/global)
            if let Some(slot) = slot {
                // Local: declare in the innermost scope
                env.declare(&name.lexeme, value);
            } else {
                // Global
                env.declare(&name.lexeme, value);
            }
            Ok(())
        }
        Stmt::Block { body, .. } => {
            env.push_scope();
            for stmt in body {
                match execute(stmt, env, program) {
                    Ok(()) => {}
                    Err(Flow::Return(v)) => {
                        env.pop_scope();
                        return Err(Flow::Return(v));
                    }
                    Err(Flow::Error(e)) => {
                        env.pop_scope();
                        return Err(Flow::Error(e));
                    }
                }
            }
            env.pop_scope();
            Ok(())
        }
        Stmt::If { condition, then_branch, else_branch } => {
            let cond = evaluate(condition, env, program)?;
            if cond.is_truthy() {
                execute(then_branch, env, program)
            } else if let Some(alt) = else_branch {
                execute(alt, env, program)
            } else {
                Ok(())
            }
        }
        Stmt::While { condition, body } => {
            loop {
                let cond = evaluate(condition, env, program)?;
                if !cond.is_truthy() {
                    break;
                }
                match execute(body, env, program) {
                    Ok(()) => {}
                    Err(Flow::Return(v)) => return Err(Flow::Return(v)),
                    Err(Flow::Error(e)) => return Err(Flow::Error(e)),
                }
            }
            Ok(())
        }
        Stmt::Function { index, name, slot } => {
            let func = Value::Function {
                index: *index,
                name: name.clone(),
            };
            if let Some(slot) = slot {
                env.declare(name, func);
            } else {
                env.declare(name, func);
            }
            Ok(())
        }
        Stmt::Return(value) => {
            let v = match value {
                Some(e) => evaluate(e, env, program)?,
                None => Value::Nil,
            };
            Err(Flow::Return(v))
        }
        Stmt::Assert { expr, line } => {
            let value = evaluate(expr, env, program)?;
            if !value.is_truthy() {
                return Err(err(*line, "Assertion failed."));
            }
            Ok(())
        }
    }
}

fn evaluate(expr: &Expr, env: &mut Environment, program: &Program) -> Exec<Value> {
    match expr {
        Expr::Literal { value, .. } => Ok(value.clone()),
        Expr::Grouping(inner) => evaluate(inner, env, program),
        Expr::Variable { name, at } => match at {
            Resolved::Global => env
                .get_global(&name.lexeme)
                .cloned()
                .ok_or_else(|| undefined(name)),
            Resolved::Local { depth, slot } => env
                .get_at(*depth, &name.lexeme)
                .cloned()
                .ok_or_else(|| undefined(name)),
        },
        Expr::Assign { name, value, at } => {
            let val = evaluate(value, env, program)?;
            match at {
                Resolved::Global => {
                    if env.assign_global(&name.lexeme, val.clone()) {
                        Ok(val)
                    } else {
                        Err(undefined(name))
                    }
                }
                Resolved::Local { depth, slot } => {
                    if env.assign_at(*depth, &name.lexeme, val.clone()) {
                        Ok(val)
                    } else {
                        Err(undefined(name))
                    }
                }
            }
        }
        Expr::Call { callee, paren, args } => {
            let callee_val = evaluate(callee, env, program)?;
            let mut arg_vals = Vec::new();
            for arg in args {
                arg_vals.push(evaluate(arg, env, program)?);
            }
            match callee_val {
                Value::Function { index, .. } => call(index, arg_vals, paren.line, env, program),
                _ => Err(err(paren.line, "This value is not a function.")),
            }
        }
        Expr::Unary { op, right } => {
            let right_val = evaluate(right, env, program)?;
            match op.kind {
                TokenType::Minus => match right_val {
                    Value::Number(n) => Ok(Value::Number(-n)),
                    _ => Err(err(op.line, "Operand must be a number.")),
                },
                TokenType::Bang => Ok(Value::Bool(!right_val.is_truthy())),
                _ => unreachable!(),
            }
        }
        Expr::Binary { left, op, right } => {
            let left_val = evaluate(left, env, program)?;
            let right_val = evaluate(right, env, program)?;

            match op.kind {
                TokenType::Plus => match (&left_val, &right_val) {
                    (Value::Number(a), Value::Number(b)) => Ok(Value::Number(a + b)),
                    (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{}{}", a, b))),
                    _ => Err(err(op.line, "Operands must be two numbers or two strings.")),
                },
                TokenType::Minus => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Number(a - b))
                }
                TokenType::Star => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Number(a * b))
                }
                TokenType::Slash => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    if b == 0.0 {
                        Err(err(op.line, "Division by zero."))
                    } else {
                        Ok(Value::Number(a / b))
                    }
                }
                TokenType::Greater => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Bool(a > b))
                }
                TokenType::GreaterEqual => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Bool(a >= b))
                }
                TokenType::Less => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Bool(a < b))
                }
                TokenType::LessEqual => {
                    let (a, b) = numbers(left_val, right_val, op.line)?;
                    Ok(Value::Bool(a <= b))
                }
                TokenType::EqualEqual => Ok(Value::Bool(match (&left_val, &right_val) {
                    (Value::Nil, Value::Nil) => true,
                    (Value::Bool(a), Value::Bool(b)) => a == b,
                    (Value::Number(a), Value::Number(b)) => a == b,
                    (Value::Str(a), Value::Str(b)) => a == b,
                    _ => false,
                })),
                TokenType::BangEqual => Ok(Value::Bool(match (&left_val, &right_val) {
                    (Value::Nil, Value::Nil) => false,
                    (Value::Bool(a), Value::Bool(b)) => a != b,
                    (Value::Number(a), Value::Number(b)) => a != b,
                    (Value::Str(a), Value::Str(b)) => a != b,
                    _ => true,  // different kinds are never equal
                })),
                _ => unreachable!(),
            }
        }
        Expr::Logical { left, op, right } => {
            let left_val = evaluate(left, env, program)?;
            match op.kind {
                TokenType::Or => {
                    if left_val.is_truthy() {
                        Ok(left_val)
                    } else {
                        evaluate(right, env, program)
                    }
                }
                TokenType::And => {
                    if !left_val.is_truthy() {
                        Ok(left_val)
                    } else {
                        evaluate(right, env, program)
                    }
                }
                _ => unreachable!(),
            }
        }
    }
}

/// Run a function body in a fresh frame: parameters in the frame's own scope, the
/// globals beyond it, and the frame popped on every way out.
fn call(
    index: usize,
    args: Vec<Value>,
    line: usize,
    env: &mut Environment,
    program: &Program,
) -> Exec<Value> {
    if env.frame_depth() >= MAX_FRAMES {
        return Err(err(line, "Stack overflow."));
    }
    let func = &program.functions[index];
    if args.len() != func.params.len() {
        return Err(err(
            line,
            &format!(
                "Expected {} arguments but got {}.",
                func.params.len(),
                args.len()
            ),
        ));
    }

    env.push_frame();
    for (param, arg) in func.params.iter().zip(args) {
        env.declare(param, arg);
    }

    let result = loop {
        let mut returned = false;
        let mut return_val = Value::Nil;
        for stmt in &func.body {
            match execute(stmt, env, program) {
                Ok(()) => {}
                Err(Flow::Return(v)) => {
                    return_val = v;
                    returned = true;
                    break;
                }
                Err(Flow::Error(e)) => {
                    env.pop_frame();
                    return Err(Flow::Error(e));
                }
            }
        }
        if returned {
            break return_val;
        }
        break Value::Nil;
    };

    env.pop_frame();
    Ok(result)
}

fn numbers(l: Value, r: Value, line: usize) -> Exec<(f64, f64)> {
    match (l, r) {
        (Value::Number(a), Value::Number(b)) => Ok((a, b)),
        _ => Err(err(line, "Operands must be numbers.")),
    }
}

fn arith(l: Value, r: Value, line: usize, f: fn(f64, f64) -> f64) -> Exec<Value> {
    let (a, b) = numbers(l, r, line)?;
    Ok(Value::Number(f(a, b)))
}

fn compare(l: Value, r: Value, line: usize, f: fn(f64, f64) -> bool) -> Exec<Value> {
    let (a, b) = numbers(l, r, line)?;
    Ok(Value::Bool(f(a, b)))
}

fn undefined(name: &Token) -> Flow {
    err(name.line, &format!("Variable '{}' is not defined.", name.lexeme))
}

fn err(line: usize, message: &str) -> Flow {
    Flow::Error(RuntimeError {
        line,
        message: message.to_string(),
    })
}
