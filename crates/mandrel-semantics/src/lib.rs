//! Name resolution, type checking, and ownership checking for Mandrel.
//!
//! This crate will own the semantic passes over HIR: lexical and module name resolution, type
//! inference and checking (including export checking against the WIT world loaded by
//! `mandrel-wit`), and the affine ownership and capability checks.
//!
//! Status: placeholder. The semantics slice has not landed yet.
