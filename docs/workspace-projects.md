# Mandrel project and workspace manifests

A Mandrel project has its own `mandrel.kdl` and builds one Wasm component. A workspace groups
projects and can provide dependency declarations for its members to inherit. An empty KDL v2
document remains a valid marker for local workspace inspection.

## Example workspace

```text
mandrel.kdl
formatting/
    mandrel.kdl
    src/formatter.mndrl
labels/
    mandrel.kdl
    src/labels.mndrl
    shared/titles.mndrl
    generated/normalize.mndrl
```

The root `mandrel.kdl` lists member directories relative to itself. It also specifies the version
of `formatting` that a member can inherit.

```kdl
workspace {
    member "formatting"
    member "labels"
    dependency "example:formatting" version="0.1.0"
}
```

`formatting/mandrel.kdl` gives the project its qualified name, version, and source roots.

```kdl
project "example:formatting" version="0.1.0" {
    src "src"
}
```

`labels/mandrel.kdl` declares its own version and inherits the `formatting` dependency. Its three
source roots belong to `labels`.

```kdl
project "example:labels" version="0.3.0" {
    src "src"
    src "shared"
    src "generated" prefix="gen"
    dependency "example:formatting" workspace=#true
}
```

## Project identity and dependencies

Each `project` takes a `namespace:name` identifier and a semantic version. The identifier uses
WIT package naming rules and must be unique among the workspace members. A standalone project
uses the same `project` declaration in its own manifest.

A project can declare a dependency directly with `version="0.1.0"` or inherit its version with
`workspace=#true`. Inheritance looks up the same dependency name in the enclosing workspace
manifest. A workspace declaration makes a dependency available to inherit. Each project's own
declarations determine its dependency edges.

For workspace-local dependencies, resolve the qualified project name to a member and require an
exact match with the requested version. Check the project graph for cycles before building.
`labels` can depend on `formatting`. If `formatting` also depends on `labels`, report the cycle
`example:labels → example:formatting → example:labels`.

Resolve each member directory through the enclosing workspace. It must be inside that workspace
and contain its own project manifest. Two member declarations that resolve to the same directory
are an error.

## Source inventory

Each project declares one or more `src` directories relative to its `mandrel.kdl`. Resolve the
directories and read their sources through the workspace layer, confined to the project directory.
Resolved roots in one project must be disjoint. Report nested roots and aliases to the same root
with both configured paths. Also report aliases that assign multiple module names to the same
workspace source.

Recursively inventory the `.mndrl` files under the project's roots. Form a logical module name
from its root-relative path by dropping `.mndrl` and prepending the optional namespace prefix.
An omitted prefix is equivalent to `prefix=""`. Module names and nonempty prefixes use
slash-separated [identifiers](language.md#commands-and-blocks).

| Source file | Project | Logical module name |
| --- | --- | --- |
| `formatting/src/formatter.mndrl` | `example:formatting` | `formatter` |
| `labels/src/labels.mndrl` | `example:labels` | `labels` |
| `labels/shared/titles.mndrl` | `example:labels` | `titles` |
| `labels/generated/normalize.mndrl` | `example:labels` | `gen/normalize` |

All inventoried modules enter the project build. Source-module imports still determine how
modules refer to each other. If two paths in a project produce the same logical name, report
the name and the conflicting project-relative paths in lexicographic order. Adding
`labels/src/titles.mndrl` would make `shared/titles.mndrl` and `src/titles.mndrl` collide.
Reordering `src` nodes produces the same inventory and diagnostics.

## Generated WIT and runtime linking

The compiler generates one WIT package and world per project. The manifest supplies the package
identity, version, and dependency references. Typed component import and export declarations
across the project's modules supply the world's contract. The generated WIT describes the Wasm
component emitted by the same build. Ordinary source exports follow the
[language reference](language.md#imports-and-exports).

For example, if `formatting` declares a typed export of `formatter`, its generated WIT can contain:

```wit
package example:formatting@0.1.0;

interface formatter {
    format-label: func(value: string) -> string;
}

world formatting {
    export formatter;
}
```

If `labels` declares a typed import of that interface and an export called `label-provider`, its
generated WIT can contain:

```wit
package example:labels@0.3.0;

interface label-provider {
    propose-label: func(requested: string) -> string;
}

world labels {
    import example:formatting/formatter@0.1.0;
    export label-provider;
}
```

The dependency declaration identifies the provider project. The typed import identifies the
interface it uses. The compiler checks that the provider exports the requested interface with
matching types. The host connects that import to the provider's export at runtime, using the
separate Wasm file built for each project. If source declares a versioned WASI import, it also
appears in the generated WIT, and the host supplies that interface.

The [module resolver](https://github.com/forge-cad/mandrel/issues/9) implements discovery and
project dependency resolution. Component declaration syntax and interface checking belong to
[component type checking](https://github.com/forge-cad/mandrel/issues/11) and
[typed host imports](https://github.com/forge-cad/mandrel/issues/19).

## Configuration errors

| Condition | Diagnostic identifies |
| --- | --- |
| A member lacks a project manifest, or its directory escapes the workspace | The member path and the cause |
| Two member paths resolve to the same directory, or two members declare the same project identifier | Both member paths |
| A project has a missing or invalid name or version, or has no source roots | The manifest and affected field |
| A dependency names an unknown project, requests a different version, or inherits a missing workspace declaration | The dependent project, requested dependency, and cause |
| Project dependencies form a cycle | The chain of project names that closes the cycle |
| A root is missing, unusable, or resolves outside its project | The configured `src` path and the cause |
| Roots overlap, or paths alias the same source under different module names | Both conflicting paths |
| An inventoried source or a prefix contains an invalid module name segment | The source path or prefix and invalid segment |
| Two source files produce the same logical module name | The module name and conflicting paths in stable order |
