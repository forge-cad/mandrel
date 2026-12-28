# excess

The **Excess** language toolchain: a compiler and wasmtime runtime for a language with WIT worlds,
built on [pulsars](https://github.com/smohekey/pulsars) and, for its daemon/client tooling,
[cotter](https://github.com/smohekey/cotter).

Excess is designed to be embedded: a CAD application or game can run precompiled Excess scripts
through `excess-runtime`, compile scripts from source through the compiler library, or use the
`excess-sdk` facade for both. The daemon and CLI are clients of the same libraries, not
prerequisites for embedding.

## Status

- implemented: `excess-workspace`, `excess-wit`, `excess-artifact`, `excess-runtime`, `excess-sdk`;
- placeholders with boundaries documented: `excess-syntax`, `excess-hir`, `excess-semantics`,
  `excess-mir`, `excess-codegen`, `excess-compiler`;
- implemented local workspace inspection: `excess-rpc`, `excess-daemon`, and the `excess` CLI;
- planned tooling: `excess-lsp` and `excess-mcp`.

## Crates

| Crate | Role | Status |
|---|---|---|
| `excess-sdk` | Embedding facade re-exporting the compiler, runtime, artifacts, WIT and workspace APIs | Foundation |
| `excess-runtime` | Embeddable wasmtime host library, plus the thin `excess-runtime` process binary | Implemented |
| `excess-artifact` | Versioned compiled-program descriptor (component bytes plus WIT packages) shared by codegen, compiler and runtime | Implemented |
| `excess-workspace` | Source sets, `SourceId`/`Span`, file stamps, and `excess.kdl` workspace discovery | Implemented |
| `excess-wit` | WIT package/world loading, world inference, and structural comparison | Implemented |
| `excess-compiler` | Incremental compiler library and build facade over the stages | Placeholder |
| `excess-codegen` | MIR to wasm component code generation | Placeholder |
| `excess-mir` | Flow IR with drop insertion and monomorphization | Placeholder |
| `excess-semantics` | Resolution, type checking and ownership checking | Placeholder |
| `excess-hir` | High-level semantic IR and lowering | Placeholder |
| `excess-syntax` | Lossless syntax tree and typed AST generated from a pulsars grammar | Placeholder |
| `excess-rpc` | Shared Cotter interface for workspace inspection | Implemented |
| `excess-daemon` | Per-workspace daemon service using Cotter | Implemented |
| `excess` | CLI client and daemon executable | Implemented |

Future tooling slices add `excess-lsp` and `excess-mcp` as Cotter clients. The compiler and embedding
libraries work independently of the daemon and CLI.

## Workspace CLI

Put `excess.kdl` at the workspace root. An empty KDL v2 document is enough to mark a workspace.
Build configuration will define manifest fields in a later slice.

Run either command from the workspace root or a subdirectory.

```sh
excess workspace info
excess daemon stop
```

`workspace info` finds the nearest manifest, starts or reuses its local daemon, and prints the
canonical workspace root after the daemon validates the manifest. The daemon stays warm for 60
seconds after its last client disconnects. `daemon stop` stops it gracefully and succeeds without
creating an endpoint if no daemon is running. Endpoints use the filesystem directory identity, so
a rename or move on the same filesystem reaches the same daemon. The daemon verifies the newly
discovered location before updating its workspace path. When updating from an older development
build, stop its daemons with that build or let them retire at the usual idle timeout.
Unix uses compact socket names when the usual path
is too long. If the compact path still exceeds the limit, set `XDG_RUNTIME_DIR` to a short directory
owned by your account with permissions `0700`. WIT package loading is available through `excess-wit`
for embedders.

## Embedding

Two tiers are supported:

- **Precompiled scripts**: depend on `excess-runtime` (and `excess-artifact` to carry artifacts).
  The runtime library takes an in-memory artifact, is generic over embedder-owned host state,
  accepts embedder-built linkers and host imports, and exposes typed and dynamic calls on a live
  session. Store settings such as initial fuel, epoch deadlines, and memory limiters are applied
  to a caller-built `wasmtime::Store` passed to `instantiate_in` before guest start functions run.
  `compile` requires the component to embed its WIT packages in an `excess-wit` custom section
  (written by codegen via `WitPackages::embed_in_component`), compares that metadata and external
  IDs with the artifact's declared world, checks exact top-level names, kinds, interface members,
  and `implements` targets, and type-checks the component's signatures against the declared world.
  `compile_unverified` is the explicit top-level-only opt-out for components without embedded
  metadata.
  Process policy such as stdio and exit codes lives in the `excess-runtime` binary, not in the
  library. The crate re-exports its pinned `wasmtime`.
- **Full toolchain**: depend on `excess-sdk` (or `excess-compiler` + `excess-runtime`) to compile
  in-memory sources against a WIT world and run the result. The compiler crates are being built
  library-first with no cotter, tokio or wasmtime dependency.

```rust
use excess_sdk::{Artifact, Runtime};

fn run(artifact: &Artifact) -> Result<(), excess_sdk::RuntimeError> {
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
Components built for strict loading carry the same packages in an `excess-wit` custom section;
`excess_artifact::Artifact::world` reconstructs the world so a process runtime needs nothing from
the project directory.

## Development

The workspace's MSRV is Rust 1.97, the floor of wasmtime 51; `rust-toolchain.toml` tracks stable and the CI MSRV job checks 1.97.0.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

The `excess-runtime` binary is a thin consumer of its library:

```sh
cargo run -p excess-runtime -- inspect path/to/program.excess-artifact
cargo run -p excess-runtime -- run path/to/program.excess-artifact --export run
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
