# Command syntax and evaluation conformance corpus

These fixtures accompany the [Mandrel language reference](../../docs/language.md). The expected
shapes describe how source is grouped for the parser. The expected values describe what later
compiler tests should observe when running the forms.

Use `parser-only/` to check syntax and tree shape. The fixtures in `valid/` also have expected
name resolution, type checking, or execution behavior.

## Fixture bindings

The harness supplies these observation hooks. Each returns `Unit`.

| Hook | Parameters |
| --- | --- |
| `inspect-expression` | One deferred expression sequence |
| `inspect-block` | One deferred block |
| `inspect-empty-block` | One deferred block |
| `report-s64` | One `S64` |
| `report-unit` | One `Unit` |
| `report-two` | Two `S64` values |

Both block inspectors accept the same deferred block type. `inspect-empty-block` checks that
the command list is empty. The inspector receives the form before the compiler establishes its
evaluation result type.

For the tuple cases, supply `accept-list` with one `List[S64]` parameter, `accept-map` with one
`Map[Symbol S64]` parameter, and `accept-multimap` with one `MultiMap[Symbol S64]` parameter.

## Parser-only forms

| Fixture | Expected shape |
| --- | --- |
| [Command call](parser-only/command.mndrl) | One command with head `distance` and two positional names, `a` and `b`. The preceding comment is trivia. |
| [Expression sequences](parser-only/expression-sequences.mndrl) | Four `inspect-expression` commands, each with one deferred argument. Each argument preserves its ordered members and explicit parentheses. The last contains the sequence `not`, `-`, `1`. |

## Compiler-valid forms

| Fixture | Expected shape or behavior |
| --- | --- |
| [Integer default](valid/integer-default.mndrl) | The binding `count` has type `S64`. Its initializer has no expected type or later use to constrain inference. |
| [Expression arguments](valid/expressions.mndrl) | The multiline multiplication is one deferred argument to `inspect-expression`, which sees the sequence `width`, `*`, `height`. The next command, `report-s64`, receives `42` from evaluation-time compilation and execution of `$(width*height)`. |
| [Prelude shadowing](valid/prelude-shadowing.mndrl) | `$(true)` resolves to the local `S64` binding and reports `6`. Calling `message` invokes the local `and` binding as a lone command and returns its `String` value, `"Hello World!"`. |
| [Shadowed prefix operator](valid/not-as-value.mndrl) | With `not` bound to the `S64` value `6`, the compiler groups `$(not - 1)` as subtraction and `report-s64` receives `5`. |
| [Block arguments](valid/blocks.mndrl) | `inspect-block` inspects a deferred block. Later calls observe source order within a block and across explicitly evaluated arguments. The final block also checks that a nested evaluation reads a block-local binding and runs before its caller. See the [expected trace](#block-execution-trace). |
| [Inspect an unchecked block](valid/inspect-unchecked-block.mndrl) | `inspect-block` sees `trace-value "first" 1` followed by `report-s64 "wrong"`. Inspection succeeds and the event log stays empty. |
| [Empty blocks](valid/empty-blocks.mndrl) | `inspect-empty-block` sees a deferred block with zero commands. `report-unit` receives the sole value of type `Unit` from `${}`. |
| [Block bindings](valid/block-bindings.mndrl) | `report-unit` receives `Unit` from the block ending in `let x 1`. The initializer `$(y * 2)` reads the outer `y` of `3`. The first `report-s64` receives `6` from the inner `y`, and the second receives `3` from the outer `y` after the block closes. |
| [Deferred local binding](valid/deferred-local-binding.mndrl) | `$x` in the deferred block resolves to the block-local `S64` binding, which shadows the outer `String` binding. `inspect-block` receives the deferred block. |
| [Function result](valid/function-result.mndrl) | A function with one typed parameter and a final binding-value form. The nested call binds `title` to `"Fixture title"`. |
| [Invocation](valid/invocation.mndrl) | The body of `identity` invokes the value binding `x` with an empty argument tuple and yields `6`. The lone `seven` inside `${ seven }` invokes the zero-argument function and yields `7`. |
| [Labeled arguments](valid/named-arguments.mndrl) | All three calls to `encode-pair` bind `first` to `3` and `second` to `4`. The calls use positional arguments, a positional argument followed by a label, and labels in reverse declaration order. Each reports `34`. The reversed call records `second`, `first`, then `report-s64(34)`. |
| [Result annotation](valid/result-annotation.mndrl) | The function parameter list has one labeled entry, `value`. Its annotation and the function result each apply `Result` to `String` first and `S64` second, using brackets adjacent to the type name. |
| [Typed error result](valid/result-error.mndrl) | `reject-label` type-checks with a `Result[S64 String]` return type. Calling it with `"Label rejected"` returns `err` with that string as its payload. |
| [Tuples and collections](valid/tuples.mndrl) | All eight bracket literals preserve member order and labels. The four bindings receive a positional tuple, a labeled tuple, a mixed tuple, and an empty tuple. `accept-list` receives one multiline bracket argument containing `6` and `7` in order. The next command, `accept-map`, receives a map with `width` bound to `6` and `height` bound to `7`. The final two calls receive an empty list and an empty map. |
| [Multimaps](valid/multimaps.mndrl) | The `repeated` tuple retains the labels `width`, `height`, `width`, and `width` in order. Direct construction and coercion of `repeated` both give `width` exactly `[7 6 9]` and `height` exactly `[8]`. The last call receives an empty multimap. |
| [Entry module](valid/module-import/main.mndrl) and [helper module](valid/module-import/labels.mndrl) | `main` resolves `choose-label` to the source export from `labels` and exports `select-label` with return type `Result[String S64]`. |

For the two-file source check, treat `valid/module-import/` as one source root with an empty prefix
and `main` as the entry module. Lower `${ choose-label $requested-label }` to a direct call to
`labels/choose-label` with `requested-label` as its argument. The helper's `String` result feeds
the `ok` constructor. The lowered body of `select-label` contains zero runtime form compilation
operations.

### Block execution trace

Supply `trace-value` with a `String` label and an `S64` value. It appends the label to an event log
and returns the `S64` value. `inspect-block` sees `trace-value "deferred-first" 11` followed by
`trace-value "deferred-last" 12`, including both commands' arguments in order. The event log is
empty immediately before and after inspection.

`report-s64` adds a `report-s64(value)` event to the same log. `report-two` appends a
`report-two(left, right)` event with the two received values. After running the fixture, the
complete log has these entries in order.

```text
single
report-s64(12)
first
last
report-s64(20)
left
right
report-two(1, 2)
outer-first
inner
outer-last
report-s64(2)
```

## Evaluation-time grouping

When compiling the sequences below, supply `S64` bindings for `width`, `height`, `d`, `e`, `f`,
and `g`, and `Bool` bindings for `a`, `b`, and `c`. Use the prelude operator bindings. The parser
preserves the sequence and explicit groups, then evaluation-time compilation determines the tree.

| Sequence | Grouping at evaluation |
| --- | --- |
| `1+width*height*2` | `1 + ((width * height) * 2)` |
| `(2+3)*4` | `(2 + 3) * 4` |
| `not a or b and c==d<e+f*g` | `(not a) or (b and (c == (d < (e + (f * g)))))` |

## Syntax errors

Locations below are one-based line and column numbers. An unclosed-delimiter diagnostic can
point to the end of input and use the listed location to identify the opening delimiter.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Unclosed expression](invalid/unclosed-expression.mndrl) | Unclosed parenthesized expression | Opening `(` at line 1, column 8 |
| [Missing expression operand](invalid/missing-expression-operand.mndrl) | Expected an operand after `*` | Closing `)` at line 1, column 16 |
| [Unclosed block](invalid/unclosed-block.mndrl) | Unclosed brace-delimited block | Opening `{` at line 1, column 8 |
| [Separated evaluation marker](invalid/separated-evaluation-marker.mndrl) | Evaluation marker separated from its opening delimiter | `$` at line 1, column 8 |

## Name resolution errors

The parser accepts these fixtures. The listed diagnostics are expected during name resolution.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Block-local name outside its scope](resolution-errors/block-local-name.mndrl) | `x` is unbound after its block closes | `x` at line 2, column 13 |

## Type errors

The parser accepts these fixtures. The listed diagnostics are expected during type checking.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Argument supplied to a value binding](type-errors/value-call-with-argument.mndrl) | The `S64` binding accepts an empty argument tuple, and the call supplies one argument | `x` at line 2, column 1 |
| [Mixed literal in map context](type-errors/mixed-tuple-as-map.mndrl) | A map literal needs a label for every member | `7` at line 1, column 22 |
| [Mixed literal in list context](type-errors/mixed-tuple-as-list.mndrl) | A list literal needs exclusively positional members | `width` at line 1, column 14 |
| [Mixed tuple value in map context](type-errors/mixed-tuple-value-as-map.mndrl) | The tuple value cannot coerce to a map because it contains a positional member | `mixed` at line 2, column 12 |
| [Duplicate label in map context](type-errors/duplicate-label-literal-as-map.mndrl) | A map requires distinct labels | Second `width` at line 1, column 22 |
| [Duplicate label during map coercion](type-errors/duplicate-label-tuple-as-map.mndrl) | The tuple value cannot coerce to a map because `width` appears twice | `repeated` at line 2, column 12 |

## Evaluation-time compilation errors

The parser accepts these forms. The compiler reports the diagnostic when preparing the form for
evaluation, before any expression operand or block command executes.

For the block cases, pass the parsed outer `${...}` argument to the runtime evaluator with the
fixture bindings. Record any calls to `report-unit` as well as the usual trace events.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Non-operator binding in an infix expression](evaluation-errors/non-operator-binding.mndrl) | Infix `and` requires an `Operator`, and the local binding has type `String` | `and` at line 2, column 19 |
| [Integer operand for prelude `not`](evaluation-errors/not-integer-operand.mndrl) | Prelude `not` groups as `not(-1)` and requires a `Bool` operand | `-` at line 1, column 18 |
| [Type error in a later block command](evaluation-errors/block-late-type-error.mndrl) | `report-s64` requires an `S64` argument. The event log stays empty and `report-unit` receives no value. | `"wrong"` at line 3, column 16 |
| [Type error in a nested evaluated block](evaluation-errors/block-nested-type-error.mndrl) | `report-s64` requires an `S64` argument. Checking the outer block reports the nested failure. The event log stays empty and no call to `report-unit` runs. | `"wrong"` at line 4, column 20 |
| [Type error in a nested evaluated expression](evaluation-errors/block-nested-expression-error.mndrl) | Prelude `not` groups as `not(-1)` and requires a `Bool` operand. Preparing the outer block reports the expression error. The event log stays empty and no call to `report-unit` runs. | `-` at line 3, column 22 |

## Future coverage

Once invocation of stored deferred forms is specified, retain `(width * height)` from a scope
where `width` is `6` and `height` is `7`. Invoke that stored form in a scope with a separate
`width` binding of `10`. The result is `42` because the form uses its original bindings.
[Closure invocation design](https://github.com/forge-cad/mandrel/issues/18)
