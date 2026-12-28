//! Lossless syntax tree and typed AST for Mandrel.
//!
//! This crate will own the Mandrel grammar and the front end generated from it with
//! `pulsars-syntax-builder` in a build script: a lossless concrete syntax tree and typed AST
//! views over it. It is workspace-free — the parser consumes a string and reports byte offsets,
//! so `SourceId` enters only at lowering.
//!
//! Status: placeholder. The language grammar and syntax slice have not landed yet.
