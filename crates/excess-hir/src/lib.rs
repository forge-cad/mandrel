//! High-level semantic IR and lowering for Excess.
//!
//! This crate will define the semantic IR and lower the concrete syntax tree into it, with
//! generated lowering built on `pulsars-hir-builder`. Lowered spans carry source identity
//! (`SourceId` from `excess-workspace`) and trivia is dropped at this boundary.
//!
//! Status: placeholder. The syntax and HIR slices have not landed yet.
