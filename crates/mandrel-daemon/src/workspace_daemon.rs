use std::{
	error::Error as _,
	path::PathBuf,
	sync::{Arc, Mutex},
};

use cotter::ServerContext;
use mandrel_rpc::{WorkspaceInfo, WorkspacePath, WorkspaceRpc, WorkspaceRpcError};
use mandrel_workspace::Workspace;
use tokio::time::sleep_until;

use crate::{activity::Activity, lookup_workspace_address_for};

/// The service for the workspace that owns a daemon endpoint.
pub struct WorkspaceDaemon {
	workspace: Arc<Mutex<InspectionState>>,
	server: ServerContext,
	activity: Mutex<Activity>,
}

struct InspectionState {
	workspace: Workspace,
	location: Option<PathBuf>,
}

impl WorkspaceDaemon {
	/// Discovers the workspace from the launch directory and checks ownership of the endpoint.
	pub fn discover(server: ServerContext) -> Result<Self, WorkspaceRpcError> {
		let workspace =
			Workspace::discover(".").map_err(|error| WorkspaceRpcError::Workspace(error.to_string()))?;
		let expected = lookup_workspace_address_for(&workspace).map_err(|error| {
			WorkspaceRpcError::Workspace(format!(
				"could not resolve the daemon endpoint for {}: {error}",
				workspace.root().display()
			))
		})?;
		if expected.as_ref() != Some(server.address()) {
			return Err(WorkspaceRpcError::Workspace(format!(
				"daemon address {} does not match the private endpoint for workspace {}",
				server.address(),
				workspace.root().display()
			)));
		}
		Ok(Self {
			workspace: Arc::new(Mutex::new(InspectionState {
				workspace,
				location: None,
			})),
			server,
			activity: Mutex::default(),
		})
	}

	/// Records an active connection and cancels any pending idle retirement.
	pub fn connected(&self) {
		self
			.activity
			.lock()
			.expect("activity mutex poisoned")
			.connected();
	}

	/// Starts the idle window when the last application connection closes.
	pub fn disconnected(&self) {
		self
			.activity
			.lock()
			.expect("activity mutex poisoned")
			.disconnected(|deadline| {
				let cancel = self.server.cancellation_token().clone();
				self
					.server
					.spawn(move || async move {
						tokio::select! {
							() = sleep_until(deadline) => {},
							() = cancel.cancelled() => {},
						}
					})
					.ok()
			});
	}

	async fn inspect(&self, root: Option<PathBuf>) -> Result<WorkspaceInfo, WorkspaceRpcError> {
		let workspace = Arc::clone(&self.workspace);
		tokio::task::spawn_blocking(move || {
			let mut state = workspace.lock().expect("workspace mutex poisoned");
			let location = root.as_deref().or(state.location.as_deref());
			let root = match location {
				Some(location) => state.workspace.validated_manifest_root_at(location),
				None => state.workspace.validated_manifest_root(),
			}
			.map_err(|error| {
				let mut diagnostic = error.to_string();
				let mut cause = error.source();
				while let Some(error) = cause {
					diagnostic.push_str(": ");
					diagnostic.push_str(&error.to_string());
					cause = error.source();
				}
				WorkspaceRpcError::Manifest(diagnostic)
			})?;
			state.location = (root != state.workspace.root()).then(|| root.clone());
			Ok(WorkspaceInfo {
				root: WorkspacePath::from(root.as_path()),
			})
		})
		.await
		.map_err(|error| {
			WorkspaceRpcError::Protocol(cotter::rpc::Fault::internal(format!(
				"manifest inspection did not finish: {error}"
			)))
		})?
	}
}

impl WorkspaceRpc for WorkspaceDaemon {
	async fn info(&self) -> Result<WorkspaceInfo, WorkspaceRpcError> {
		self.inspect(None).await
	}

	async fn info_at(&self, root: WorkspacePath) -> Result<WorkspaceInfo, WorkspaceRpcError> {
		let root = root
			.into_path()
			.ok_or_else(|| WorkspaceRpcError::Workspace("invalid workspace path encoding".to_owned()))?;
		self.inspect(Some(root)).await
	}
}
