# Mandrel project and workspace manifests

A Mandrel project has its own `mandrel.kdl` and builds one Wasm component. A workspace groups
projects and can provide dependency declarations for its members to inherit. An empty KDL v2
document remains a valid marker for local workspace inspection.

Today, `mandrel workspace info` and `mandrel daemon stop` use the nearest `mandrel.kdl`. Running
them from `plugins/labels/src` in the example below selects the `labels` daemon. Run them from
the enclosing workspace root to select its daemon. Build membership uses the
[workspace declaration search](#workspace-membership).

## Example workspace

```text
mandrel.kdl
formatting/
    mandrel.kdl
    src/formatter.mndrl
plugins/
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
    members {
        - "formatting"
        - "plugins/*"
    }
    dependencies {
        - "example:formatting" version="0.1.0"
    }
}
```

`formatting/mandrel.kdl` gives the project its qualified name, version, and source roots.

```kdl
project "example:formatting" version="0.1.0" {
    src "src"
}
```

`plugins/labels/mandrel.kdl` declares its own version and inherits the `formatting` dependency.
Its three source roots belong to `labels`.

```kdl
project "example:labels" version="0.3.0" {
    src "src"
    src "shared"
    src "generated" prefix="gen"
    dependencies {
        - "example:formatting" workspace=#true
    }
}
```

## Manifest sections

A build manifest declares one top-level `workspace` or `project`. A `project` manifest selects
that project as the build target. A `workspace` manifest selects its validated members. An
empty member list selects zero projects. An empty inspection marker produces a missing build
target error when used for a build.

Check the manifest sections before reading member lists or resolving inherited dependencies.
Reject a manifest that declares both `workspace` and `project`, and report both declaration
locations. For each repeated section, report the repeated declaration and the first declaration
of that kind.

A workspace can have one `members` block and one `dependencies` block. A project can have one
`dependencies` block. An omitted or empty block represents an empty list. Each entry is a `-`
child node with one string argument. Dependency entries use exact qualified `namespace:name`
identifiers for both workspace projects and external WIT packages.

## Project identity and dependencies

Each `project` takes a `namespace:name` identifier and a semantic version. The identifier uses
WIT package naming rules. All letters in the namespace and package name must be lowercase ASCII.
For example, report `example:label-PROVIDER` at the manifest declaration before resolving
dependencies or generating WIT.

Check that identifiers are unique among workspace members before resolving dependencies.
Compare the namespace and name separately using Component Model name equality, which ignores
hyphens and ASCII case. For example, `example:label-provider` and `example:labelprovider` conflict
regardless of version. Report both declared identifiers and their manifests. Dependency lookup
uses the declared spelling. A standalone project uses the same `project`
declaration in its own manifest.

### Versions

Every explicit `version` must be valid SemVer and round-trip exactly through the pinned WIT
parser. Check project versions and versions in both workspace and project dependency entries
before dependency resolution. For an inherited version, validate the workspace entry that
declares it. Report invalid or unsupported values at the manifest's `version` property.

The pinned parser rejects `1.0.0-world` and `1.0.0+world` when it reads them as WIT.
It accepts `1.0.0-rc.1+build.7` and `1.0.0-world-build`.

### Workspace membership

Starting from the canonical project directory's parent, search upward for the first
`mandrel.kdl` with a `workspace` declaration. That directory is the workspace boundary. If
its member list contains the project directory after path resolution, use that workspace for
dependencies. A project with no membership builds standalone. In that case, any dependency
with `workspace=#true` produces a missing membership diagnostic.
If any manifest encountered during the search declares both sections or repeats a section,
stop the search and report the invalid declarations.

Resolve literal paths and expand globs in `members` relative to the workspace manifest. Use
Cargo-style path glob patterns such as `plugins/*`. Skip regular files matched by a glob and
report a glob that matches zero paths. Count a workspace-relative path selected by multiple
entries once. [Cargo workspace member patterns](https://doc.rust-lang.org/cargo/reference/workspaces.html#the-members-and-exclude-fields)

For builds started at a workspace or at one of its members, validate the expanded member list
before resolving direct or inherited workspace dependencies. Each resolved member directory
must be inside the workspace, contain a project manifest, and find that workspace first in its
ancestor search. Distinct paths that resolve to the same directory are an error. Report the
originating member entry and the matched path where applicable.

For example, `repo/mandrel.kdl` lists `labels` and `tools/formatting`, and `labels` depends on
`formatting`. If `repo/tools/mandrel.kdl` declares a nearer workspace, builds started from either
`repo` or `repo/labels` reject the `tools/formatting` member declaration and identify both
workspace manifests.

### Dependency declarations

Each entry in a workspace's `dependencies` block specifies an exact version, such as
`version="0.1.0"`. An entry in a project's `dependencies` block either specifies an exact
version or inherits it with `workspace=#true`. Inheritance looks up the same dependency name in
the owning workspace's block. The project's own entries determine its dependency edges.
Dependency names must be unique within each `dependencies` block. Report both declarations
when a name repeats, including when the versions match. For example, two workspace entries
for `example:formatting` at versions `0.1.0` and `0.2.0` produce one duplicate-name diagnostic
identifying both locations.

After determining the requested version, look for the exact identifier in the validated workspace
member list. If a member has that identifier, require its version to match and use its generated
WIT. A version mismatch produces an error at the dependency entry. If the workspace has no
member with that identifier, or the project builds standalone, resolve the exact external WIT
package through the configured registry or cache. Apply the same lookup to direct and inherited
versions.

Check the graph of resolved project dependencies for cycles before building. `labels` can depend
on `formatting`. If `formatting` also depends on `labels`, report the cycle
`example:labels → example:formatting → example:labels`.

## Source inventory

Each project declares one or more `src` directories relative to its `mandrel.kdl`. Resolve the
directories and read their sources through the workspace layer, confined to the project directory.
Resolved roots in one project must be disjoint. Report nested roots and aliases to the same root
with both configured paths. Also report aliases that assign multiple module names to the same
workspace source.

A directory with a `project` declaration in `mandrel.kdl` establishes a project boundary,
whether or not it is a workspace member. A project is invalid if one of its resolved source roots
contains a nested project directory, equals that directory, or lies below it. Identify the
configured `src` and the nested project's manifest. For example, `src "src"` in
`tools/mandrel.kdl` is invalid if `tools/src/labels/mandrel.kdl` declares a project. Both can
build when `tools` uses `src "src/tooling"` and the `labels` project uses `src "src"` relative
to its own manifest.

Recursively inventory the `.mndrl` files under the project's roots. Scan real subdirectories and
skip directory symlinks encountered in the walk. Resolve configured roots and `.mndrl` file
symlinks through the confinement and alias checks. If `src/alias` links to `src/nested` and
`src/loop` links to `src`, a scan of `src` inventories `src/nested/item.mndrl` once as `nested/item`.

Each inventoried path must resolve to a source owned by the project being built. The closest
ancestor directory with a `project` declaration owns the resolved path. Apply this check to file
aliases and candidate overlays. Report a cross-project path with the other project's manifest.

A `.mndrl` file symlink under a source root contributes a module when its same-project target
has either a disk file or an overlay. The target may be outside the configured source roots.
Resolve the current symlink through a confined workspace lookup and apply the project
ownership check to its resolved target. A missing final file supplies a source only when a
live overlay exists at that resolved target.

Name the module from the symlink's path relative to its source root, with that root's prefix.
Use the symlink's project-relative path in collision diagnostics. For example, with only
`src` configured, `src/item.mndrl` can link to `../lib/item.mndrl`. An overlay at
`lib/item.mndrl` supplies the text for `item` before saving, after saving, and after the saved
target is deleted while the overlay stays open. The module keeps the same workspace source
identity in all three states.

Also inventory live `.mndrl` overlays for paths absent from the current disk walk when their
resolved paths lie under a configured root. Use the resolved path relative to that root to form
each module name and the resolved project-relative path in collision diagnostics.
An overlay on a discovered file supplies the text for the existing module identity.
If a backing file disappears while its overlay is active, keep the module name, workspace
source identity, and overlay text, even if the workspace also retains cached disk text.
When the overlay closes while the file is still absent, remove the module from the inventory.

Form a logical module name from its root-relative path by dropping `.mndrl` and prepending the
optional namespace prefix. An omitted prefix is equivalent to `prefix=""`. Module names and
nonempty prefixes use slash-separated [identifiers](language.md#commands-and-blocks).
With `src/alias` linking to `src/nested` under an unprefixed `src` root, a draft opened as
`src/alias/item.mndrl` has the module name `nested/item`. After saving, the disk walk finds
`src/nested/item.mndrl` with the same module name.

| Source file | Project | Logical module name |
| --- | --- | --- |
| `formatting/src/formatter.mndrl` | `example:formatting` | `formatter` |
| `plugins/labels/src/labels.mndrl` | `example:labels` | `labels` |
| `plugins/labels/shared/titles.mndrl` | `example:labels` | `titles` |
| `plugins/labels/generated/normalize.mndrl` | `example:labels` | `gen/normalize` |

All inventoried modules enter the project build. If two paths in a project produce the same
logical name, report the name and the conflicting project-relative paths in lexicographic order.
If an unprefixed `shared` root also contains `shared/nested/item.mndrl`, report the collision
for `nested/item` with `shared/nested/item.mndrl` and `src/nested/item.mndrl` before and after
saving the draft opened through `src/alias`. Reordering `src` nodes produces the same inventory
and diagnostics.

Source-module imports search only the current project's inventory. For example,
`import formatter/format-label` in `labels` requires a `formatter` module in `labels`. Calls to
another project use typed component imports from a declared project dependency.

## Generated WIT and runtime linking

The compiler generates one WIT package and world per project. The manifest supplies the package
identity, version, and dependency references. Typed component import and export declarations
across the project's modules supply the world's contract. The generated WIT describes the Wasm
component emitted by the same build. Ordinary source exports follow the
[language reference](language.md#imports-and-exports).

Try the name portion of the project identifier for the generated world, then append `-world`,
`-world2`, `-world3`, and so on until a name is free. Compare each candidate against the package's
other top-level WIT names using Component Model name equality, which ignores hyphens and ASCII
case. Use the first available candidate as the logical world name. For example,
`example:label-provider` skips `label-provider` if the package defines `labelprovider`. It also
skips `label-provider-world` if the package defines `labelprovider-WORLD`, and uses
`label-provider-world2` if that is free.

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
separate Wasm file built for each project.

### WIT keyword escaping

When writing WIT text, prefix reserved identifiers with `%` in declarations and references.
Escape each identifier in a qualified path, including its namespace, package, and interface
segments. Manifests, dependency lookup, collision checks, and component names use logical
identifiers. Emit accepted versions verbatim, including prerelease and build metadata.

A project named `example:world` can export `formatter` using the logical world name `world`.
Its generated WIT uses the escaped package and world names.

```wit
package example:%world@1.0.0;

interface formatter {
    format: func(value: string) -> string;
}

world %world {
    export formatter;
}
```

A consumer lists `- "example:world" version="1.0.0"` in `dependencies`. Its generated WIT escapes
the package segment of the import reference. The component import name is
`example:world/formatter@1.0.0`.

```wit
package example:consumer@1.0.0;

world consumer {
    import example:%world/formatter@1.0.0;
}
```

### External WIT dependencies

A project can declare external WIT packages in the same `dependencies` block as workspace
projects. A project that uses the WASI stdout interface could use this manifest:

```kdl
project "example:output" version="0.1.0" {
    src "src"
    dependencies {
        - "wasi:cli" version="0.2.12"
    }
}
```

The resolver obtains the exact package and its dependency definitions through the configured
registry or cache and supplies the resolved packages to the compiler. Report an unavailable
definition with its requested package name and version. If source declares the matching stdout
import, Mandrel can generate this WIT:

```wit
package example:output@0.1.0;

world output {
    import wasi:cli/stdout@0.2.12;
}
```

The compiler uses the supplied WIT definitions to type-check the import and package the component.
Each explicit external import in source requires an entry in the project's `dependencies`
block that resolves to that external package and exact version. WIT resolution uses transitive
package definitions to resolve types and can add implicit component imports. The stdout example
imports `wasi:cli/stdout@0.2.12`, `wasi:io/streams@0.2.12`, `wasi:io/poll@0.2.12`, and
`wasi:io/error@0.2.12`. The host must satisfy all four imports at instantiation.
The `wasi:cli` dependency supplies the WIT definitions for the implicit `wasi:io` imports.
An explicit source import of `wasi:io/poll@0.2.12` requires the entry
`- "wasi:io" version="0.2.12"` in the project's `dependencies` block.
[Wasm package tooling](https://github.com/bytecodealliance/wasm-pkg-tools)

### Exact component imports

Use version-distinct core Wasm import identities for functions and resource intrinsics during
lowering. Use full versioned interface names so the encoder can bind each core import to the
intended version. Encode the full import names and versions from the resolved WIT world,
including implicit imports, with SemVer-based import merging disabled. For example, if a source
import requires `v:types/api@1.0.0` and another interface introduces `v:types/api@1.1.0`
implicitly, emit both import names and lower each call to its corresponding versioned import.

Construct the component's imported instance types from the complete resolved interfaces.
Keep every declared member, including functions and types the guest never uses, through
lowering and encoding. Mandrel's runtime checks the binary's top-level imports and interface
member inventories against the declared WIT world.

### Runtime import binding

At instantiation, Mandrel uses Wasmtime's linker. The linker prefers an exact registration
and can use a SemVer-compatible registration when the exact name is absent. The selected
binding must pass Component Model type checking.

For example, a component that imports `v:types/api@1.0.0` uses that registration when the host
provides both `1.0.0` and `1.1.0`. If the host only provides a type-compatible `1.1.0`,
Wasmtime can satisfy the import with that binding. An unsatisfied or ill-typed import produces
an instantiation error.

### WIT package identity

Before loading the WIT package graph, group the generated root package, packages generated by
workspace dependencies, and external WIT packages by exact namespace, package name, and optional
version. Direct dependency entries resolve to an exact version, specified explicitly or inherited
from the workspace. Transitive WIT packages can omit the version. For example, two dependencies
that supply equivalent copies of `vendor:types` share one definition. `vendor:types@1.0.0` has a
separate identity.

For each identity, reuse one definition when the complete parsed packages are equivalent.
Compare interfaces, worlds, types, signatures, package references, and availability annotations.
The comparison covers declarations outside the consumer's imports and ignores source paths,
formatting, and documentation comments.

If definitions differ, fail the build and report the package identity and both origins.
For conflicting copies of unversioned `vendor:types`, report both dependency paths. If a consumer
uses a workspace project named `wasi:io@0.2.12` and `wasi:cli@0.2.12` brings in a different
definition of `wasi:io@0.2.12`, identify the workspace project's manifest and the external
definition reached through `wasi:cli@0.2.12`.

### Component import and export names

Check imports and exports separately using Component Model name equality. Before generating WIT,
check the names known from typed import and export declarations across all project modules.
If two modules declare named exports `logger-api` and `loggerapi`, report both names and both
original declaration locations.

After resolving the world, validate every import and export name that will appear in the
component, including implicit imports introduced by WIT resolution. Use the Component Model
validator's naming rules and version handling before encoding. Report an invalid name at its
declaration or dependency origin. Then check for collisions and report both names and their
origins.

For example, WIT resolution accepts the external import `example:label-PROVIDER/logger@1.0.0`.
Report its uppercase package name as a Component Model name error before encoding. For an
implicit import, identify the dependency that introduced it.

For example, a consumer may resolve distinct WIT packages for the workspace import
`vendor:log-api/logger@1.0.0` and the external import `vendor:logapi/logger@1.0.0`. The import
names compare equal under Component Model name equality because it ignores hyphens in name
segments. Report both import names along with the workspace provider and the external WIT origin.

The [module resolver](https://github.com/forge-cad/mandrel/issues/9) implements discovery and
project dependency resolution. Component declaration syntax and interface checking belong to
[component type checking](https://github.com/forge-cad/mandrel/issues/11) and
[typed host imports](https://github.com/forge-cad/mandrel/issues/19).

## Configuration errors

| Condition | Diagnostic identifies |
| --- | --- |
| A build selects an empty inspection marker | The manifest and the missing build target |
| A manifest declares both `workspace` and `project` | Both declarations |
| A manifest repeats a top-level `workspace` or `project` declaration | The repeated declaration and the first declaration of the same kind |
| A manifest section repeats one of its list blocks | The repeated block and the first block of the same kind |
| A member glob is invalid or matches zero paths | The originating `members` entry and the cause |
| A member lacks a project manifest, or its directory escapes the workspace | The originating entry, the member path, and the cause |
| A member path crosses an intervening workspace boundary | The originating entry, the member path, and both workspace manifests |
| Distinct member paths resolve to the same directory | Both member paths and their originating entries |
| Two member project identifiers compare equal under Component Model name equality | Both declared identifiers and their manifests |
| A project has a missing or invalid name, a missing version, or no source roots | The manifest and affected field |
| A manifest version is invalid SemVer or cannot round-trip through the WIT parser | The `version` property and the cause |
| The same dependency identifier appears twice in a `dependencies` block | Both declarations |
| A standalone project uses `workspace=#true` | The dependency and the missing workspace membership |
| A dependency requests a different version from the workspace member with that identifier | The dependency entry, the requested version, and the member's version |
| A dependency inherits a missing workspace declaration | The dependency entry and the requested identifier |
| An explicit external WIT import lacks a matching `dependencies` entry | The source import and its requested package and version |
| A required external WIT definition is unavailable | The requested WIT package and version |
| Two WIT definitions with the same package identity differ | The full package identity and both definition origins |
| A resolved component import or export name is invalid under Component Model rules | The name and its declaration or dependency origin |
| Two component imports or two component exports compare equal under Component Model name equality | Both names and their declaration or dependency origins |
| Project dependencies form a cycle | The chain of project names that closes the cycle |
| A root is missing, unusable, or resolves outside its project | The configured `src` path and the cause |
| A root contains or lies inside another project | The configured `src` path and the other project's manifest |
| A file alias or an overlay candidate resolves into another project | The source path and the other project's manifest |
| Roots overlap, or paths alias the same source under different module names | Both conflicting paths |
| An inventoried source or a prefix contains an invalid module name segment | The source path or prefix and invalid segment |
| Two source files produce the same logical module name | The module name and conflicting paths in stable order |
