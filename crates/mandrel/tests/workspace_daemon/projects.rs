use std::{
	fs,
	path::{Path, PathBuf},
	process::{Command, Output},
};

use cotter::{daemon_log_path, Address, DAEMON_ENV_VAR};
#[cfg(windows)]
use mandrel_workspace::Workspace;
use mandrel_workspace::MANIFEST_FILE;

pub(super) struct Projects {
	pub(super) directory: tempfile::TempDir,
	#[cfg(unix)]
	runtime: tempfile::TempDir,
	pub(super) first: PathBuf,
	pub(super) second: PathBuf,
}

impl Projects {
	pub(super) fn new() -> Self {
		let projects = tempfile::tempdir().unwrap();
		let first = projects.path().join("first");
		let second = projects.path().join("second");
		for root in [&first, &second] {
			fs::create_dir(root).unwrap();
			fs::write(root.join(MANIFEST_FILE), "").unwrap();
		}
		#[cfg(unix)]
		let runtime = {
			use std::os::unix::fs::PermissionsExt as _;
			// Keep the full socket path within the shortest Unix address limit in CI.
			let runtime = tempfile::tempdir_in("/tmp").unwrap();
			fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
			runtime
		};
		Self {
			directory: projects,
			#[cfg(unix)]
			runtime,
			first,
			second,
		}
	}

	pub(super) fn run(&self, from: &Path, args: &[&str]) -> Output {
		self.command(from, args).output().unwrap()
	}

	pub(super) fn log_path(&self, address: &Address) -> PathBuf {
		let path = daemon_log_path(address);
		#[cfg(windows)]
		let path = self.directory.path().join(path.file_name().unwrap());
		path
	}

	fn command(&self, from: &Path, args: &[&str]) -> Command {
		let mut command = Command::new(env!("CARGO_BIN_EXE_mandrel"));
		command
			.current_dir(from)
			.env_remove(DAEMON_ENV_VAR)
			.args(args);
		#[cfg(unix)]
		command.env("XDG_RUNTIME_DIR", self.runtime.path());
		#[cfg(windows)]
		command
			.env("TEMP", self.directory.path())
			.env("TMP", self.directory.path());
		command
	}

	#[cfg(unix)]
	pub(super) fn runtime_path(&self) -> &Path {
		self.runtime.path()
	}

	#[cfg(unix)]
	pub(super) fn with_long_runtime() -> Self {
		use std::os::unix::fs::PermissionsExt as _;
		let mut projects = Self::new();
		projects.runtime = tempfile::Builder::new()
			.prefix(&"r".repeat(48))
			.tempdir_in("/tmp")
			.unwrap();
		fs::set_permissions(projects.runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
		projects
	}

	#[cfg(unix)]
	pub(super) fn addresses(&self) -> Vec<Address> {
		self
			.runtime
			.path()
			.read_dir()
			.unwrap()
			.map(|entry| Address::unix_socket(entry.unwrap().path().join("daemon.sock")).unwrap())
			.collect()
	}

	#[cfg(windows)]
	pub(super) fn addresses(&self) -> Vec<Address> {
		[&self.first, &self.second]
			.into_iter()
			.map(|root| mandrel_daemon::workspace_address(Workspace::open(root).unwrap().root()).unwrap())
			.collect()
	}
}

impl Drop for Projects {
	fn drop(&mut self) {
		for root in [&self.first, &self.second] {
			let _ = self.command(root, &["daemon", "stop"]).output();
		}
	}
}
