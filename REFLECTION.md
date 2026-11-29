## Question 1

In `src/interpreter.rs:266-277`, the `Or` branch checks `if left_val.is_truthy()` and returns `Ok(left_val)` without evaluating the right side, while the `And` branch checks `if !left_val.is_truthy()` and does the same. For `nil or "fallback"`, `nil` is falsey, so `Or` goes to the `else` and evaluates the right operand, giving `"fallback"`. For `0 and 1`, `0` is truthy in Kobo, so `And` does not return early and evaluates the right side, giving `1`. If I returned `true`/`false` instead, tests that only use `and`/`or` inside `if` or `while` would still pass because the truthiness is the same. But tests that print the result would fail: `print nil or "fallback";` should print `fallback`, not `true`, and `print 0 and 1;` should print `1`, not `true`, because section 4.1 says these operators evaluate to one of their operands.

History: in `d3b0868` the line was `todo!("evaluate")`; in `df6f416` it became `if left_val.is_truthy() {`.

## Question 2

In `src/resolver.rs:66-73`, `lookup` walks the locals list from the end, skips bindings that are still initialising, and returns `Resolved::Local { depth, slot }`; if nothing matches, it returns `Resolved::Global`. In `src/compiler.rs:173-178`, `end_scope` writes one `Pop` for every local the resolver counted for that block. Resolving a name to a slot at compile time makes the VM faster because it does not search a hash map by name on every read or write. It already has a number, so it can emit `GetLocal` or `SetLocal` directly. The tree walk still has to ask the environment for the name each time. If `end_scope` emits one `Pop` too few, the stack keeps a local that should already be gone. Later slots then line up with the wrong values and the frame is left unbalanced. Phase-4 catches this, for example in `jumps_while.kobo`, because the bytecode path depends on exact stack slots. Phase-3 does not catch it, because the interpreter uses environment scopes and never sees the VM stack.

History: in `6769abf`, `end_scope` was still `todo!("end_scope")` and `lookup` returned `return Resolved::Local {` even for top-level globals; in `9277bf0` the compiler has `self.chunk.write(Op::Pop, line);` and `declare` starts with `if self.depth == 0 {`.

## Question 3

For my extension I chose row 9, `assert(e);`. In `src/token.rs` I added the token at line 31, its name at line 78, and the keyword at line 99. `src/parser.rs:150-167` recognises `assert` and parses it as a statement, keeping the line of the `assert` keyword. `src/ast.rs:115-119` adds `Stmt::Assert`, `src/printer.rs:34` prints it for `--ast`, and `src/resolver.rs:104` resolves the expression. In the interpreter, `src/interpreter.rs:139-143` evaluates the expression and stops with `Assertion failed.` when it is falsey. For the VM I added `Op::Assert` in `src/chunk.rs:39-40`, printed it in `src/disassembler.rs:57`, emitted it in `src/compiler.rs:82-85`, and handled it in `src/vm.rs:55-58`. My tests are in `tests/extension/`.

The bytecode path was harder because the tree walk can just evaluate the expression and return an error immediately. In the VM the value is already on the stack, so I needed a new instruction that checks it, pops it when it is truthy, and reports the error on the right line when it is falsey. I also had to update the disassembler so the new opcode did not just fall through.

History: in `8a47b01` the feature was not there at all, and the keyword table ended with `_ => None,`; in `9277bf0` I added `"assert" => Some(TokenType::Assert),`.
