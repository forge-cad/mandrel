//! The wire interface shared by the Mandrel daemon and its local clients.

mod workspace_path;
pub mod workspace_rpc;

use cotter::rpc::{Codec, Fault};

pub use crate::workspace_path::WorkspacePath;
pub use crate::workspace_rpc::{WorkspaceRpc, WorkspaceRpcClient};

/// A description of the workspace served by this daemon.
#[derive(Clone, Debug, PartialEq, Eq, Codec)]
pub struct WorkspaceInfo {
	/// The canonical workspace root in the host filesystem's native encoding.
	pub root: WorkspacePath,
}

/// Workspace and transport failures returned by the daemon.
#[derive(Debug, cotter::rpc::Error, thiserror::Error)]
#[cotter(no_std_error)]
pub enum WorkspaceRpcError {
	/// A workspace could not be opened or matched to its endpoint.
	#[error("{0}")]
	Workspace(String),
	/// The workspace manifest could not be read or parsed.
	#[error("{0}")]
	Manifest(String),
	/// A Cotter transport or protocol failure.
	#[cotter(protocol)]
	#[error(transparent)]
	Protocol(Fault),
}
