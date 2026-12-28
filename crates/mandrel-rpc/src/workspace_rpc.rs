//! The root RPC contract and generated client.

use cotter::rpc::rpc;

use crate::{WorkspaceInfo, WorkspacePath, WorkspaceRpcError};

/// The root interface of a single workspace daemon.
#[rpc(wire_id = "mandrel.workspace")]
pub trait WorkspaceRpc {
	/// Validates the current manifest and describes the workspace.
	async fn info(&self) -> Result<WorkspaceInfo, WorkspaceRpcError>;
	/// Validates the manifest at a newly discovered location of the same workspace.
	async fn info_at(&self, root: WorkspacePath) -> Result<WorkspaceInfo, WorkspaceRpcError>;
}
