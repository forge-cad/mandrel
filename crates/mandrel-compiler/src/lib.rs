//! Incremental compiler library and build facade for Mandrel.
//!
//! This crate will compose the stages (`mandrel-syntax`, `mandrel-hir`, `mandrel-semantics`,
//! `mandrel-mir`, `mandrel-codegen`) as incremental sessions and a batch build facade, using
//! `pulsars-compiler` for query orchestration. Its inputs are an in-memory source set or a
//! workspace and a WIT world; its outputs are structured diagnostics and an
//! `mandrel-artifact::Artifact`.
//!
//! It is library-first and daemon-free: no cotter, no tokio, no wasmtime, and no global or
//! background state. The daemon that will own compiler sessions is a later consumer of this API.
//!
//! Status: placeholder. The compiler slices have not landed yet.
