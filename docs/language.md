# Mandrel language reference

This reference specifies the source forms used by the first multi-file component examples and the
conformance cases for deferred forms and tuples.
Their expected syntax and behavior are recorded in the [conformance corpus](../tests/conformance/README.md).

## Commands and blocks

A source file is a sequence of commands. An invocation starts with a binding name, followed by
zero or more whitespace-separated arguments in source order.

```text
distance a b
```

An identifier in this subset starts with an ASCII letter or underscore. It may contain letters,
digits, underscores, and hyphens between identifier characters. Names are case-sensitive.
Decimal integers and double-quoted strings are literal values. A decimal integer literal uses the
integer type inferred from its context. An unconstrained literal defaults to `S64`, so `let count 6`
binds `count` as an `S64` in the absence of other constraints. A string such as `"Project title"`
is one argument.

A newline ends a command at the current nesting level. A closing brace ends any pending command
in its block, and end of file ends the final command at the source root. Blank lines are trivia.
Outside a string, `#` starts a comment that runs to the end of the line.

Braces delimit a block, which contains its own command sequence. For example,
`{ distance a b }` contains one command. Newlines can separate multiple commands inside the block
without ending the command that contains it. The same nesting rule keeps a parenthesized expression,
tuple literal, or bracketed parameter list together.

## Expression syntax

The command grammar preserves the ordered members of `(...)` and `$(...)`, including explicit
parentheses and source locations. Members can include identifiers, decimal integers,
double-quoted strings, operator symbols, and parenthesized subexpressions. The parser reports
structural errors such as an unclosed group or a missing operand after a trailing `*`.

At evaluation time, the compiler uses the form's lexical bindings to identify operators and
groups the sequence with Pratt precedence. Higher precedence binds more tightly. Infix operators
associate from left to right, so `a*b*c` groups as `(a*b)*c`. Explicit parentheses group the
enclosed subexpression. The table gives the precedence and fixity of the symbolic and prelude
operators.

| Operator | Precedence | Fixity |
| --- | --- | --- |
| `or` | 10 | Infix |
| `and` | 20 | Infix |
| `==`, `!=` | 30 | Infix |
| `<`, `<=`, `>`, `>=` | 35 | Infix |
| `+`, `-` | 40 | Infix |
| `*`, `/`, `mod` | 50 | Infix |
| `not` | 60 | Prefix |
| `-` | 65 | Prefix |

Newlines inside parentheses are trivia. Word operators are written as whole words. Symbolic
operators may touch their operands when the tokens remain distinct, as in `width*height`.
For subtraction between `a` and `b`, write `a - b`. `a-b` is a single identifier.

### Prelude bindings

The prelude supplies `true` and `false` as ordinary `Bool` bindings. A local binding can shadow
either name, so after `let true 6`, `$(true)` yields `6`.

The prelude supplies `Operator` bindings for `and`, `or`, `not`, and `mod`. The defaults are
short-circuit conjunction and disjunction, Boolean negation, and numeric remainder. These
spellings can be used as identifiers in name positions such as binding declarations and command
heads.

When compiling an expression for evaluation, the compiler resolves a word through its lexical
binding. With the prelude prefix operator `not`, `$(not - 1)` groups as `not(-1)` and fails because
Boolean negation requires a `Bool`. After `let not 6`, the same sequence groups as subtraction
and yields `5`. After `let and "Hello World!"`, a lone `and` command yields the string. In
`$(true and false)`, the infix position requires an `Operator`, so compilation for evaluation
reports an error at `and`.

## Evaluation

Commands run in source order when their enclosing sequence runs. A parenthesized expression or
brace-delimited block in an argument position is passed as a deferred form. Prefix it with
`$` to evaluate the form before passing its result. The marker and the opening delimiter must
touch. A call evaluates its `$`-marked arguments from left to right in source order before
invoking the callee.

| Argument | What the receiving command gets |
| --- | --- |
| `(width * height)` | A deferred expression containing the multiplication |
| `$(width * height)` | The computed product of `width` and `height` |
| `{ distance a b }` | A deferred block containing a single command |
| `${ distance a b }` | The return value of the `distance` call |

For example, `inspect-expression (width * height)` passes the deferred expression for
inspection. `report-s64 $(width * height)` passes its computed value to a command that accepts
an `S64`.

A deferred expression sequence and a deferred block are distinct types of structured value.
Inspection accepts the form itself. The compiler establishes the type of its result when
preparing the form for evaluation. Inspecting `(width * height)` exposes the ordered sequence
`width`, `*`, `height` before operator grouping. Inspecting `{ distance a b }` shows a block with
one command, the head `distance`, and the arguments `a` and `b` in order. Inspection exposes
literals, symbolic references, and explicit groups while leaving the form unevaluated and keeping
captured values private.

Each reference in a source-written deferred form resolves at its lexical location inside the form.
For example, `$x` after `let x 1` inside a deferred block refers to the block-local binding. Only
references to bindings outside the form are subject to capture. Evaluation uses the resolved
bindings even when the evaluation site has another binding with the same name. The
[closure and template design](https://github.com/forge-cad/mandrel/issues/18) defines capture
timing and ownership.

Preparing a form for evaluation uses its lexical bindings to group expressions and type-check the
form. The compiler checks against the expected result type when the context supplies one and infers
the result type otherwise. For example, `report-s64 $(width*height)` supplies `S64` as the expected
result.

An evaluated block's operations form a directed acyclic graph (DAG). A binding must be initialized
before a form can use it, and a call depends on the results of its evaluated arguments. Order edges
require each command and its argument evaluations to finish before any part of the next command
begins. They also require each explicitly evaluated argument to finish before the next one begins.

The compiler checks the entire graph before any operation runs. It recursively checks nested
`${...}` blocks and groups and type-checks nested `$(...)` expressions. If checking fails anywhere
in the graph, evaluation reports the diagnostic before any operand or command runs in the block.
Bare forms passed as data are checked when they are requested for evaluation.

The [component compiler](https://github.com/forge-cad/mandrel/issues/11) checks and lowers
source-written nested calls such as `ok ${ choose-label $requested-label }` ahead of time when it
can resolve the callee and check the argument and result types at build time. The argument values
can arrive at runtime. Forms that require compilation at evaluation time use the embedding's
in-memory compiler. A running Wasm component requests that compilation from the host through a
declared interface. The [runtime evaluation design](https://github.com/forge-cad/mandrel/issues/28)
covers that interface and execution limits.

After successful checking, a block runs its commands in order. A nonempty block yields the value
of its final form. Evaluating `${}` runs no commands and yields the sole value of type `Unit`.
Bare `{}` is an inspectable block with zero commands.

Braces are also the delimiters for a nested command whose result is needed by its caller, as in
`report-s64 ${ distance a b }` when `distance` returns an `S64`. A standalone value form such as
`$(width * height)` yields its value when it runs in a block.

## Bindings and functions

`let name value` introduces an immutable binding and yields `Unit`. A block ending in `let`
therefore yields `Unit`. To yield the newly bound value, end the block with `$name`.

Braces open a nested lexical scope. A `let` initializer uses the bindings visible before the
declaration. The new binding is visible after the initializer to subsequent forms in the block
and its nested blocks. An inner binding can shadow an outer binding with the same name. At the
closing brace, the inner binding's visibility ends and any shadowed binding is visible again.

A bare name can refer to an in-scope binding. `$name` explicitly takes the binding's value. The
rules for what can be copied, moved, or borrowed are part of the
[trait and ownership design](https://github.com/forge-cad/mandrel/issues/6).

`fn` introduces a named function. Its bracketed parameter list contains whitespace-separated
`name: Type` entries, and `: Type` after the list declares the result type. The body is a block
that runs when the function is called. The value of the block is the return value.

### Invocation

Invocation uses a generic `Call` trait. Its type arguments describe the parameter tuple for the
call method. A value binding accepts the empty argument tuple and yields its value. A function
retains its parameter labels in that tuple and runs its body when the supplied arguments match.

A positional argument fills the next parameter in declaration order. Labeled arguments use
`label: value` after the positional arguments and select parameters by name. Each parameter must
receive exactly one argument. Unknown labels, duplicate assignments, missing arguments, and extra
arguments are semantic errors. Argument forms follow the usual evaluation rules in written
order, then the resulting values are arranged in parameter order for `Call`.

For example, `fn identity [x: S64]: S64 { x }` returns the parameter value, and a lone name bound
to a zero-argument function invokes it. The trait declaration syntax belongs to the
[trait design](https://github.com/forge-cad/mandrel/issues/6).

An annotation can name a type such as `String` or apply a generic type as in
`Result[String String]`. Type arguments reuse the bracket syntax of tuples. The opening bracket
touches the type name, and the bracketed members are read as type arguments in source order.
In a function body returning `Result[T E]`, `ok value` constructs the success case with a
payload of type `T`, and `err value` constructs the error case with a payload of type `E`.

```text
fn area [width: S64 height: S64]: S64 { $(width * height) }
let measured ${ area 3 4 }
```

The call supplies `3` to `width` and `4` to `height`, binding `measured` to `12`.
Calling `area height: 4 width: 3` supplies the same parameter values.

## Tuples and collection types

In value position, `[ … ]` is a tuple literal. Whitespace and newlines separate members. A member
can be positional or labeled with `name: value`, with the colon touching its label. A tuple can
mix the two. Its type records the ordered member types and their labels, where present.

| Literal | Shape without an expected collection type |
| --- | --- |
| `[6 7]` | Two positional members |
| `[width: 6 label: "rib"]` | Two labeled members with different value types |
| `[width: 6 7]` | A `width` member followed by a positional member |
| `[width: 6 width: 7]` | Two members labeled `width`, in source order |
| `[]` | An empty tuple |

A declared parameter type can give the literal a collection type directly. A `List[T]` requires all
members to be positional and each value to fit `T`. A `Map[Symbol V]` requires all members to be
labeled with distinct labels and each value to fit `V`. Each label becomes a symbol key.
A `MultiMap[Symbol V]` requires a label for every member and each value to fit `V`. It groups
members by label and keeps their values in tuple order within each key. For example,
`[width: 7 height: 8 width: 6 width: 9]` in a `MultiMap[Symbol S64]` context gives `width` the
values `[7 6 9]` and `height` the values `[8]`. In any of these contexts, `[]` constructs the empty
collection of the declared type. The parser preserves the order and labels of all tuple members,
including repeated labels.

For a parameter declared as `Map[Symbol S64]`, `[width: 6 7]` is a type error at the positional
`7`, which has no key, and `[width: 6 width: 7]` is a type error at the second `width`.
For a parameter declared as `List[S64]`, `[width: 6 7]` is a type error at the labeled `width`.
Passing an existing tuple to a collection parameter requires a coercion with the same member
rules as direct construction. A failed coercion is diagnosed at the argument.

## Imports and exports

A module-level `import path/item` brings the named item from a source module into scope.
In this example, `import labels/choose-label` binds `choose-label` from the `labels` module.
An `export fn` declaration makes the function available to importers.

```text
import labels/choose-label

export fn select-label [requested-label: String]: Result[String S64] {
    ok ${ choose-label $requested-label }
}
```

Calling `select-label` with `"Requested label"` returns `ok` containing `"Label from helper"`.
The helper provides that string, and `select-label` wraps it in `ok`.
[Entry module](../tests/conformance/valid/module-import/main.mndrl) ·
[Helper module](../tests/conformance/valid/module-import/labels.mndrl)

The workspace target specification defines how source roots and their prefixes produce those
paths. [Workspace target specification](https://github.com/forge-cad/mandrel/issues/5)

How the entry module supplies the exports required by a target's selected WIT world is an open
design question, including how a declaration binds to a function inside an exported interface.
[Component type checking](https://github.com/forge-cad/mandrel/issues/11)

## Open language questions

Parameterized templates, import groups and aliases, and advanced binding forms still need design
decisions. The first parser uses the source forms and expected syntax recorded here.
[Parser issue](https://github.com/forge-cad/mandrel/issues/7)

Generic parameter declarations could reuse `name: …` for bounds. For example, `T: Copy` would
name the type parameter `T` and require its type argument to satisfy `Copy`. The declaration
syntax is part of the design for [trait bounds and generic calls](https://github.com/forge-cad/mandrel/issues/17).
