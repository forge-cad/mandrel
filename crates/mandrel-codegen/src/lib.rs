//! Wasm component code generation for Mandrel.
//!
//! This crate will lower MIR to a wasm component (with canonical ABI lifting/lowering and WIT
//! world wrapping), embed the resolved WIT packages with
//! `mandrel_wit::WitPackages::embed_in_component`, and package the result as an
//! `mandrel-artifact::Artifact`. Strict runtime loading requires the embedded `mandrel-wit`
//! metadata and checks it against both the artifact's declared world and the component type. This
//! crate never links wasmtime; the runtime is the only consumer of the bytes it emits.
//!
//! Status: placeholder. The code generation slice has not landed yet.
