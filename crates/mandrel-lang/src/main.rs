//! Command-line entry point for the Mandrel client and its workspace daemon.

mod mandrel_app;

use std::{error::Error as _, process::ExitCode, sync::OnceLock};

use clap::{Parser, Subcommand};
use cotter::{Address, Application, DAEMON_ENV_VAR};
use mandrel_daemon::{lookup_workspace_address_for, workspace_address_for};
use mandrel_rpc::WorkspacePath;
use mandrel_workspace::Workspace;

use crate::mandrel_app::MandrelApp;

#[derive(Parser)]
#[command(name = "mandrel", version, about = "Work with Mandrel workspaces")]
struct Cli {
	#[command(subcommand)]
	command: Command,
}

#[derive(Subcommand)]
enum Command {
	/// Inspect the current workspace.
	Workspace {
		#[command(subcommand)]
		command: WorkspaceCommand,
	},
	/// Manage the current workspace's daemon.
	Daemon {
		#[command(subcommand)]
		command: DaemonCommand,
	},
}

#[derive(Subcommand)]
enum WorkspaceCommand {
	/// Validate the manifest and print the workspace root.
	Info,
}

#[derive(Subcommand)]
enum DaemonCommand {
	/// Stop the workspace daemon if it is running.
	Stop,
}

struct Invocation {
	command: Command,
	address: Address,
	root: WorkspacePath,
}

static INVOCATION: OnceLock<Invocation> = OnceLock::new();

fn failure(error: impl std::fmt::Display) -> ExitCode {
	eprintln!("mandrel: {error}");
	ExitCode::FAILURE
}

#[cotter::main]
async fn main() -> ExitCode {
	let workspace = if std::env::var_os(DAEMON_ENV_VAR).is_none() {
		let command = Cli::parse().command;
		let workspace = match Workspace::discover(".") {
			Ok(workspace) => workspace,
			Err(error) => {
				return match error.source() {
					Some(cause) => failure(format_args!("{error}: {cause}")),
					None => failure(error),
				};
			}
		};
		let endpoint = match command {
			Command::Workspace { .. } => workspace_address_for(&workspace).map(Some),
			Command::Daemon { .. } => lookup_workspace_address_for(&workspace),
		};
		let address = match endpoint {
			Ok(Some(address)) => address,
			Ok(None) => return ExitCode::SUCCESS,
			Err(error) => {
				return failure(format_args!(
					"could not resolve the daemon endpoint for {}: {error}",
					workspace.root().display()
				));
			}
		};
		let root = WorkspacePath::from(workspace.root());
		assert!(INVOCATION
			.set(Invocation {
				command,
				address,
				root
			})
			.is_ok());
		Some(workspace)
	} else {
		None
	};
	let status = MandrelApp::run().await;
	// Keep the selected directory alive until the client has finished with the endpoint.
	drop(workspace);
	status
}
