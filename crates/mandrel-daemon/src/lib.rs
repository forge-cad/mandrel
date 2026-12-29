//! Workspace resolution and service state for an Mandrel daemon.

mod activity;
#[cfg(unix)]
mod unix_endpoint;
mod workspace_daemon;

use std::{io, path::Path};

use cotter::Address;
use data_encoding::HEXLOWER;
use mandrel_workspace::{Workspace, WorkspaceError};
use sha2::{Digest, Sha256};

pub use crate::workspace_daemon::WorkspaceDaemon;

/// Derives a private local endpoint from a canonical workspace root.
pub fn workspace_address(root: &Path) -> io::Result<Address> {
	workspace_address_for(&open_workspace(root)?)
}

/// Looks up a workspace endpoint without creating socket directories or starting a daemon.
pub fn lookup_workspace_address(root: &Path) -> io::Result<Option<Address>> {
	lookup_workspace_address_for(&open_workspace(root)?)
}

/// Selects the daemon endpoint for an already opened workspace directory.
pub fn workspace_address_for(workspace: &Workspace) -> io::Result<Address> {
	let digest = workspace_digest(workspace)?;
	#[cfg(unix)]
	{
		unix_endpoint::resolve(digest, cotter_transport_unix::EndpointMode::Create)?.ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::AddrNotAvailable,
				"no workspace socket address available",
			)
		})
	}
	#[cfg(windows)]
	{
		cotter::local::default_address(&workspace_endpoint_name(&digest))
	}
}

/// Looks up an already opened workspace's endpoint without creating socket directories.
pub fn lookup_workspace_address_for(workspace: &Workspace) -> io::Result<Option<Address>> {
	#[cfg(unix)]
	{
		unix_endpoint::resolve(
			workspace_digest(workspace)?,
			cotter_transport_unix::EndpointMode::LookupOnly,
		)
	}
	#[cfg(windows)]
	{
		workspace_address_for(workspace).map(Some)
	}
}

fn open_workspace(root: &Path) -> io::Result<Workspace> {
	Workspace::open(root).map_err(|error| match error {
		WorkspaceError::Io { source, .. } => source,
		other => io::Error::other(other),
	})
}

fn workspace_endpoint_name(digest: &[u8; 32]) -> String {
	format!("mandrel-{}", HEXLOWER.encode(&digest[..16]))
}

fn workspace_digest(workspace: &Workspace) -> io::Result<[u8; 32]> {
	let identity = workspace.root_filesystem_id().ok_or_else(|| {
		io::Error::new(
			io::ErrorKind::Unsupported,
			"the filesystem did not supply a workspace directory identity",
		)
	})?;
	let mut hash = Sha256::new();
	hash.update(b"mandrel workspace directory\0");
	hash.update(identity);
	Ok(hash.finalize().into())
}
