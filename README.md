# Mandrel

The **Mandrel** language toolchain: a compiler and wasmtime runtime for a language with WIT worlds,
built on [pulsars](https://github.com/smohekey/pulsars) and, for its daemon/client tooling,
[cotter](https://github.com/smohekey/cotter).

Mandrel is designed to be embedded: a CAD application or game can run precompiled Mandrel scripts
through `mandrel-runtime`, compile scripts from source through the compiler library, or use the
`mandrel-sdk` facade for both. The daemon and CLI are clients of the same libraries, not
prerequisites for embedding.

Read about command syntax, evaluation, and source examples in the
[language reference](https://github.com/forge-cad/mandrel/blob/main/docs/language.md).

## Status

- implemented: `mandrel-workspace`, `mandrel-wit`, `mandrel-artifact`, `mandrel-runtime`, `mandrel-sdk`;
- placeholders with boundaries documented: `mandrel-syntax`, `mandrel-hir`, `mandrel-semantics`,
  `mandrel-mir`, `mandrel-codegen`, `mandrel-compiler`;
- implemented local workspace inspection: `mandrel-rpc`, `mandrel-daemon`, and the `mandrel` CLI;
- planned tooling: `mandrel-lsp` and `mandrel-mcp`.

## Crates

| Crate | Role | Status |
|---|---|---|
| `mandrel-sdk` | Embedding facade re-exporting the compiler, runtime, artifacts, WIT and workspace APIs | Foundation |
| `mandrel-runtime` | Embeddable wasmtime host library, plus the thin `mandrel-runtime` process binary | Implemented |
| `mandrel-artifact` | Versioned compiled-program descriptor (component bytes plus WIT packages) shared by codegen, compiler and runtime | Implemented |
| `mandrel-workspace` | Source sets, `SourceId`/`Span`, file stamps, and `mandrel.kdl` workspace discovery | Implemented |
| `mandrel-wit` | WIT package/world loading, world inference, and structural comparison | Implemented |
| `mandrel-compiler` | Incremental compiler library and build facade over the stages | Placeholder |
| `mandrel-codegen` | MIR to wasm component code generation | Placeholder |
| `mandrel-mir` | Flow IR with drop insertion and monomorphization | Placeholder |
| `mandrel-semantics` | Resolution, type checking and ownership checking | Placeholder |
| `mandrel-hir` | High-level semantic IR and lowering | Placeholder |
| `mandrel-syntax` | Lossless syntax tree and typed AST generated from a pulsars grammar | Placeholder |
| `mandrel-rpc` | Shared Cotter interface for workspace inspection | Implemented |
| `mandrel-daemon` | Per-workspace daemon service using Cotter | Implemented |
| `mandrel-lang` | CLI package providing the `mandrel` client and daemon executable | Implemented |

Future tooling slices add `mandrel-lsp` and `mandrel-mcp` as Cotter clients. The compiler and embedding
libraries work independently of the daemon and CLI.

## Workspace CLI

Put `mandrel.kdl` in the directory you want to inspect. An empty KDL v2 document is enough.
Use `.mndrl` for Mandrel source files. The planned build configuration is described in the
[project and workspace specification](https://github.com/forge-cad/mandrel/blob/main/docs/workspace-projects.md).

Both commands select the nearest `mandrel.kdl` at or above the current directory.

```sh
mandrel workspace info
mandrel daemon stop
```

For example, if a workspace member has `labels/mandrel.kdl`, both commands select the `labels`
daemon when run from `labels/src`. Run them from the enclosing workspace root to select its
daemon. Build workspace membership follows the workspace declaration rules in the specification.

`workspace info` starts or reuses the selected daemon and prints the canonical root after the
daemon validates the manifest. The daemon stays warm for 60 seconds after its last client
disconnects. `daemon stop` stops it gracefully and succeeds without creating an endpoint if no
daemon is running. Endpoints use the filesystem directory identity, so a rename or move on the
same filesystem reaches the same daemon. The daemon verifies the newly discovered location before
updating its workspace path.

Unix uses compact socket names when the usual path is too long. If the compact path still exceeds
the limit, set `XDG_RUNTIME_DIR` to a short directory owned by your account with permissions `0700`.
WIT package loading is available through `mandrel-wit` for embedders.

## Embedding

Two tiers are supported:

- **Precompiled scripts**: depend on `mandrel-runtime` (and `mandrel-artifact` to carry artifacts).
  The runtime library takes an in-memory artifact, is generic over embedder-owned host state,
  accepts embedder-built linkers and host imports, and exposes typed and dynamic calls on a live
  session. Store settings such as initial fuel, epoch deadlines, and memory limiters are applied
  to a caller-built `wasmtime::Store` passed to `instantiate_in` before guest start functions run.
  `compile` requires the component to embed its WIT packages in an `mandrel-wit` custom section
  (written by codegen via `WitPackages::embed_in_component`), compares that metadata and external
  IDs with the artifact's declared world, checks exact top-level names, kinds, interface members,
  and `implements` targets, and type-checks the component's signatures against the declared world.
  `compile_unverified` is the explicit top-level-only opt-out for components without embedded
  metadata.
  Process policy such as stdio and exit codes lives in the `mandrel-runtime` binary, not in the
  library. The crate re-exports its pinned `wasmtime`.
- **Full toolchain**: depend on `mandrel-sdk` (or `mandrel-compiler` + `mandrel-runtime`) to compile
  in-memory sources against a WIT world and run the result. The compiler crates are being built
  library-first with no cotter, tokio or wasmtime dependency.

The planned support for evaluation-time expression compilation uses the same in-memory compiler.
A running component requests compilation from the embedding through a declared interface.
[Runtime form evaluation](https://github.com/forge-cad/mandrel/issues/28)

```rust
use mandrel_sdk::{Artifact, Runtime};

fn run(artifact: &Artifact) -> Result<(), mandrel_sdk::RuntimeError> {
  let runtime = Runtime::new()?;
  let linker = runtime.linker::<()>();
  let mut session = runtime.instantiate(artifact, &linker, ())?;
  let (sum,): (i32,) = session.call_typed("add", (1, 2))?;
  assert_eq!(sum, 3);
  Ok(())
}
```

An artifact is component bytes plus the WIT packages of its world (a root package and its
dependency packages), encoded with a magic header and an explicit format version. WIT packages
can span multiple files. The WIT loader collects the package directory's `deps/` entries
recursively, including nested dependency directories.
Components built for strict loading carry the same packages in an `mandrel-wit` custom section;
`mandrel_artifact::Artifact::world` reconstructs the world so a process runtime needs nothing from
the project directory.

## Development

The workspace's MSRV is Rust 1.97, the floor of wasmtime 51; `rust-toolchain.toml` tracks stable and the CI MSRV job checks 1.97.0.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

The `mandrel-runtime` binary is a thin consumer of its library:

```sh
cargo run -p mandrel-runtime -- inspect path/to/program.mandrel-artifact
cargo run -p mandrel-runtime -- run path/to/program.mandrel-artifact --export run
```

`inspect` verifies the component's world against the artifact and lists the component's actual
imports and exports. `run` currently instantiates self-contained artifacts (no imports) and calls a
no-argument, no-result export. Host-import and stdio policy arrives with the language and CLI
slices.

## Publishing

Every crate is publishable from the start: shared version and metadata live in the workspace
manifest, internal dependencies carry both a path and a version, and `release-plz` drives releases
in dependency order. Dependencies are published crates, including `wit-parser 0.264`, `wasmtime 51`,
and `cotter 0.3.0-alpha.2`. The compiler stages will use `pulsars-* 0.1` as they land.
