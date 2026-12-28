//! Mid-level flow IR with drop insertion and monomorphization for Mandrel.
//!
//! This crate will define the backend-facing IR: explicit control and data flow, inserted affine
//! drops, and monomorphized generics, lowered from typed HIR. The runtime representation of
//! Mandrel values is decided here.
//!
//! Status: placeholder. The MIR slice has not landed yet.
