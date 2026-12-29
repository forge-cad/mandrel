# Command syntax and evaluation conformance corpus

These fixtures accompany the [Mandrel language reference](../../docs/language.md). The expected
shapes describe how source is grouped for the parser. The expected values describe what later
compiler tests should observe when running the forms. Test harnesses can supply the example
`distance` and `report` bindings where they are used. For the tuple cases, provide `accept-list`
with one `List[S64]` parameter and `accept-map` with one `Map[Symbol S64]` parameter.

## Accepted forms

| Fixture | Expected shape or behavior |
| --- | --- |
| [Command call](valid/command.mndrl) | One command with head `distance` and two positional names, `a` and `b`. The preceding comment is trivia. |
| [Expression arguments](valid/expressions.mndrl) | Two bindings followed by two `report` calls. The first receives a deferred expression whose visible structure is `*` with symbolic children `width` and `height` in that order. Inspection leaves it unevaluated. The second receives `42`. |
| [Block arguments](valid/blocks.mndrl) | The first `report` receives a deferred block whose visible structure is a single command headed by `area` with literal arguments `3` and `4` in order. Inspection leaves it unevaluated. The second receives `12` from an evaluated single-command block. The third receives `20` from the last command in an evaluated two-command block. |
| [Function result](valid/function-result.mndrl) | A function with one typed parameter and a final binding-value form. The nested call binds `title` to `"Fixture title"`. |
| [Result annotation](valid/result-annotation.mndrl) | The function parameter list has one labeled entry, `value`. Its annotation and the function result each apply `Result` to two positional `String` type arguments using brackets adjacent to the type name. |
| [Tuples and collections](valid/tuples.mndrl) | All eight bracket literals have the same tuple syntax with their member order and labels preserved. The four bindings receive a positional tuple, a labeled tuple, a mixed tuple, and an empty tuple. The calls receive a list of `6` and `7`, a map with `width` bound to `6` and `height` bound to `7`, an empty list, and an empty map, respectively. |
| [Component entry](valid/title-provider/main.mndrl) and [helper module](valid/title-provider/titles.mndrl) | The component entry imports `choose-title` and exports `propose-title`. Calling the export with `"Fixture title"` returns that string through the helper. |

For the two-file case, treat `valid/title-provider/` as one source root with an empty prefix
and `main` as the entry module. The files exercise source-module imports and exports using
logical module names.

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
