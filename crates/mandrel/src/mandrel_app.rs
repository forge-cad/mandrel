use std::{
	io::{self, Write},
	process::ExitCode,
};

use cotter::{
	Application, ApplicationClient, ApplicationConfig, ApplicationServer, Client, ConnectionContext,
	ServerInitContext, SpawnPolicy,
};
use mandrel_daemon::WorkspaceDaemon;
use mandrel_rpc::{WorkspaceInfo, WorkspacePath, WorkspaceRpc, WorkspaceRpcError};

use crate::{failure, Command, DaemonCommand, WorkspaceCommand, INVOCATION};

pub(super) struct MandrelApp(WorkspaceDaemon);

#[cotter::application(rpc = mandrel_rpc::workspace_rpc::WorkspaceRpc)]
impl Application for MandrelApp {
	type Error = WorkspaceRpcError;

	fn config() -> ApplicationConfig {
		let Some(invocation) = INVOCATION.get() else {
			return ApplicationConfig::default();
		};
		let config = ApplicationConfig::new().address(invocation.address.clone());
		match invocation.command {
			Command::Workspace { .. } => config,
			Command::Daemon { .. } => config.spawn_policy(SpawnPolicy::Never),
		}
	}
}

impl ApplicationClient for MandrelApp {
	async fn main(client: Client<Self>) -> ExitCode {
		let invocation = INVOCATION
			.get()
			.expect("foreground invocation was prepared");
		match invocation.command {
			Command::Workspace {
				command: WorkspaceCommand::Info,
			} => {
				let info = match client.info_at(invocation.root.clone()).await {
					Ok(info) => info,
					Err(error) => return failure(error),
				};
				write_workspace_root(io::stdout().lock(), info.root)
					.map_or_else(failure, |()| ExitCode::SUCCESS)
			}
			Command::Daemon {
				command: DaemonCommand::Stop,
			} => client
				.shutdown_daemon()
				.await
				.map_err(WorkspaceRpcError::Protocol)
				.map_or_else(failure, |()| ExitCode::SUCCESS),
		}
	}
}

fn write_workspace_root(mut output: impl Write, root: WorkspacePath) -> io::Result<()> {
	let path = root.into_path().ok_or_else(|| {
		io::Error::new(
			io::ErrorKind::InvalidData,
			"daemon returned an invalid workspace path encoding",
		)
	})?;
	#[cfg(unix)]
	{
		use std::os::unix::ffi::OsStrExt as _;
		output.write_all(path.as_os_str().as_bytes())?;
		output.write_all(b"\n")?;
	}
	#[cfg(windows)]
	writeln!(output, "{}", path.display())?;
	output.flush()
}

#[cfg(all(test, unix))]
mod tests {
	use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _, path::Path};

	use mandrel_rpc::WorkspacePath;

	use super::write_workspace_root;

	#[test]
	fn writes_native_workspace_path_bytes() {
		let root = Path::new(OsStr::from_bytes(b"/workspace/\xff"));
		let mut output = Vec::new();
		write_workspace_root(&mut output, WorkspacePath::from(root)).unwrap();
		assert_eq!(output, b"/workspace/\xff\n");
	}
}

impl ApplicationServer for MandrelApp {
	type MainState = ();

	fn init(ctx: &mut ServerInitContext) -> Result<(Self, ()), Self::Error> {
		let daemon = WorkspaceDaemon::discover(ctx.server().clone())?;
		#[cfg(windows)]
		release_launch_directory()?;
		eprintln!("Mandrel workspace daemon started");
		Ok((Self(daemon), ()))
	}

	async fn connected(&self, _: &ConnectionContext) {
		self.0.connected();
	}

	async fn disconnected(&self, _: &ConnectionContext) {
		self.0.disconnected();
	}
}

#[cfg(windows)]
fn release_launch_directory() -> Result<(), WorkspaceRpcError> {
	use std::env;

	let launch = env::current_dir().map_err(|error| {
		WorkspaceRpcError::Workspace(format!(
			"could not determine the daemon launch directory: {error}"
		))
	})?;
	let volume = launch
		.ancestors()
		.last()
		.expect("the launch path has a filesystem root");
	// Windows prevents renaming a directory while it is a process's current directory.
	env::set_current_dir(volume).map_err(|error| {
		WorkspaceRpcError::Workspace(format!(
			"could not set the daemon working directory to {}: {error}",
			volume.display()
		))
	})
}

impl WorkspaceRpc for MandrelApp {
	async fn info(&self) -> Result<WorkspaceInfo, WorkspaceRpcError> {
		self.0.info().await
	}

	async fn info_at(&self, root: WorkspacePath) -> Result<WorkspaceInfo, WorkspaceRpcError> {
		self.0.info_at(root).await
	}
}
