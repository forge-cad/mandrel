//! Embedding facade for the Excess language toolchain.
//!
//! Applications that embed Excess depend on this crate rather than on the individual components.
//! Today it re-exports the cotter-independent foundation:
//!
//! - [`artifact`] and [`Artifact`]: the compiled program exchanged between compiler and runtime;
//! - [`runtime`] and [`Runtime`]: the embeddable wasmtime host, its [`Session`] execution state,
//!   caller-built-store instantiation, and component-world validation;
//! - [`wit`], [`World`], and [`WitPackages`]: WIT packages, world loading, embedded component
//!   metadata ([`WIT_METADATA_SECTION`]), and structural world comparison ([`ResolvedWorld`]);
//! - [`workspace`] and [`SourceSet`]: sources, disk/overlay layers, [`SourceId`]s, [`Span`]s, and
//!   project loading.
//!
//! The compiler, syntax, HIR, semantics, MIR and codegen crates are re-exported here as they land.
//! Nothing re-exported by this crate depends on cotter, a daemon, a CLI, or an async runtime.
//!
//! ```
//! use excess_sdk::{Artifact, Runtime};
//!
//! # fn run(artifact: &Artifact) -> Result<(), excess_sdk::RuntimeError> {
//! let runtime = Runtime::new()?;
//! let linker = runtime.linker::<()>();
//! let mut session = runtime.instantiate(artifact, &linker, ())?;
//! let (sum,): (i32,) = session.call_typed("add", (1, 2))?;
//! assert_eq!(sum, 3);
//! # Ok(())
//! # }
//! ```

pub use excess_artifact as artifact;
pub use excess_runtime as runtime;
pub use excess_wit as wit;
pub use excess_workspace as workspace;

pub use excess_artifact::{Artifact, ArtifactError};
pub use excess_runtime::{
	wasmtime, CompiledProgram, Runtime, RuntimeError, Session, WorldValidation,
};
pub use excess_wit::{
	ResolvedWorld, WitPackage, WitPackages, WitSource, World, WorldError, WorldItemKind,
	WIT_METADATA_SECTION, WIT_METADATA_VERSION,
};
pub use excess_workspace::{
	FileStamp, Source, SourceId, SourceSet, Span, Workspace, WorkspaceError,
};
