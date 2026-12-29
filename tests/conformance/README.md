# Command syntax and evaluation conformance corpus

These fixtures accompany the [Mandrel language reference](../../docs/language.md). The expected
shapes describe how source is grouped for the parser. The expected values describe what later
compiler tests should observe when running the forms. Test harnesses can supply the example
`distance` and `report` bindings where they are used. For the tuple cases, provide `accept-list`
with one `List[S64]` parameter, `accept-map` with one `Map[Symbol S64]` parameter, and
`accept-multimap` with one `MultiMap[Symbol S64]` parameter.

## Accepted forms

| Fixture | Expected shape or behavior |
| --- | --- |
| [Command call](valid/command.mndrl) | One command with head `distance` and two positional names, `a` and `b`. The preceding comment is trivia. |
| [Expression arguments](valid/expressions.mndrl) | Two bindings followed by two `report` calls. The first receives a deferred expression whose visible structure is `*` with symbolic children `width` and `height` in that order. Inspection leaves it unevaluated. The second receives `42`. |
| [Block arguments](valid/blocks.mndrl) | The first `report` inspects a deferred block. Later calls observe source order within a block and across explicitly evaluated arguments. See the [expected trace](#block-execution-trace). |
| [Empty blocks](valid/empty-blocks.mndrl) | The first `report` inspects a deferred block with zero commands. The second receives the sole value of type `Unit` from `${}`. Neither block runs any commands. |
| [Function result](valid/function-result.mndrl) | A function with one typed parameter and a final binding-value form. The nested call binds `title` to `"Fixture title"`. |
| [Result annotation](valid/result-annotation.mndrl) | The function parameter list has one labeled entry, `value`. Its annotation and the function result each apply `Result` to two positional `String` type arguments using brackets adjacent to the type name. |
| [Tuples and collections](valid/tuples.mndrl) | All eight bracket literals have the same tuple syntax with their member order and labels preserved. The four bindings receive a positional tuple, a labeled tuple, a mixed tuple, and an empty tuple. The calls receive a list of `6` and `7`, a map with `width` bound to `6` and `height` bound to `7`, an empty list, and an empty map, respectively. |
| [Multimaps](valid/multimaps.mndrl) | The `repeated` tuple retains the labels `width`, `height`, and `width` in order. Direct construction and coercion of `repeated` both give `width` the values `[6 7]` and `height` the values `[8]`. The last call receives an empty multimap. |
| [Entry module](valid/module-import/main.mndrl) and [helper module](valid/module-import/labels.mndrl) | `main` imports `choose-label` from `labels` and exports `select-label`. Calling `select-label` with `"Requested label"` returns `ok` containing the helper's `"Label from helper"`. |

For the two-file case, treat `valid/module-import/` as one source root with an empty prefix and
`main` as the entry module. The files exercise source-module imports and exports using logical
module names.

### Block execution trace

Supply `trace-value` with a string label and an `S64` value. It appends the label to an event log
and returns the value. The first `report` inspects its deferred block and sees one `trace-value`
command whose ordered arguments are `"deferred"` and `12`. The event log is empty immediately before
and after inspection.

For numeric arguments, `report` adds a `report(value)` event to the same log. Supply `report-two`
with two `S64` parameters. It appends a `report-two(left, right)` event with the two received
values. After running the fixture, the complete log has these entries in order.

```text
single
report(12)
first
last
report(20)
left
right
report-two(1, 2)
```

## Syntax errors

Locations below are one-based line and column numbers. An unclosed-delimiter diagnostic can
point to the end of input and use the listed location to identify the opening delimiter.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Unclosed expression](invalid/unclosed-expression.mndrl) | Unclosed parenthesized expression | Opening `(` at line 1, column 8 |
| [Unclosed block](invalid/unclosed-block.mndrl) | Unclosed brace-delimited block | Opening `{` at line 1, column 8 |
| [Separated evaluation marker](invalid/separated-evaluation-marker.mndrl) | Evaluation marker separated from its opening delimiter | `$` at line 1, column 8 |

## Type errors

The parser accepts these fixtures. The listed diagnostics are expected during type checking.

| Fixture | Expected diagnostic | Relevant location |
| --- | --- | --- |
| [Mixed literal in map context](type-errors/mixed-tuple-as-map.mndrl) | A map literal needs a label for every member | `7` at line 1, column 22 |
| [Mixed literal in list context](type-errors/mixed-tuple-as-list.mndrl) | A list literal needs exclusively positional members | `width` at line 1, column 14 |
| [Mixed tuple value in map context](type-errors/mixed-tuple-value-as-map.mndrl) | The tuple value cannot coerce to a map because it contains a positional member | `mixed` at line 2, column 12 |
| [Duplicate label in map context](type-errors/duplicate-label-literal-as-map.mndrl) | A map requires distinct labels | Second `width` at line 1, column 22 |
| [Duplicate label during map coercion](type-errors/duplicate-label-tuple-as-map.mndrl) | The tuple value cannot coerce to a map because `width` appears twice | `repeated` at line 2, column 12 |
