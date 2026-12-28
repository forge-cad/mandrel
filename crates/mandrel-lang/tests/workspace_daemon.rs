//! Process tests for workspace discovery and the local client/server lifecycle.

#[path = "workspace_daemon/projects.rs"]
mod projects;

use std::{fs, path::Path, process::Output};

use cotter::Address;
use mandrel_workspace::{Workspace, MANIFEST_FILE};

use crate::projects::Projects;

fn assert_success(output: Output) -> String {
	assert!(
		output.status.success(),
		"{}",
		String::from_utf8_lossy(&output.stderr)
	);
	String::from_utf8(output.stdout).unwrap()
}

fn assert_info(output: Output, root: &Path) {
	let workspace = Workspace::open(root).unwrap();
	assert_eq!(
		assert_success(output).trim_end_matches(['\r', '\n']),
		workspace.root().display().to_string()
	);
}

fn is_running(address: &Address) -> bool {
	cotter::block_on(cotter::local::connect(address)).is_ok()
}

#[cfg(target_os = "linux")]
#[test]
fn workspace_info_preserves_non_utf8_paths() {
	use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

	let mut projects = Projects::new();
	let root = projects
		.directory
		.path()
		.join(OsStr::from_bytes(b"workspace-\xff"));
	fs::rename(&projects.first, &root).unwrap();
	projects.first = root;
	let workspace = Workspace::open(&projects.first).unwrap();
	let mut expected = workspace.root().as_os_str().as_bytes().to_vec();
	expected.push(b'\n');
	let output = projects.run(&projects.first, &["workspace", "info"]);
	assert!(
		output.status.success(),
		"{}",
		String::from_utf8_lossy(&output.stderr)
	);
	assert_eq!(output.stdout, expected);
}

#[test]
fn workspace_daemons_are_reused_and_stopped_independently() {
	let projects = Projects::new();
	let nested = projects.first.join("src");
	fs::create_dir(&nested).unwrap();
	fs::write(nested.join("world.wit"), "package test:p; world w {}").unwrap();
	assert_success(projects.run(&nested, &["daemon", "stop"]));
	#[cfg(unix)]
	assert!(projects.runtime_path().read_dir().unwrap().next().is_none());
	assert!(projects
		.addresses()
		.iter()
		.all(|address| !projects.log_path(address).exists()));

	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	let first = projects.addresses().into_iter().find(is_running).unwrap();
	assert_info(
		projects.run(&nested, &["workspace", "info"]),
		&projects.first,
	);
	let log = fs::read_to_string(projects.log_path(&first)).unwrap();
	assert_eq!(
		log.matches("Mandrel workspace daemon started").count(),
		1,
		"{log}"
	);

	assert_info(
		projects.run(&projects.second, &["workspace", "info"]),
		&projects.second,
	);
	let second = projects
		.addresses()
		.into_iter()
		.find(|address| address != &first && is_running(address))
		.unwrap();

	let manifest = projects.first.join(MANIFEST_FILE);
	fs::write(&manifest, "broken {").unwrap();
	let output = projects.run(&nested, &["workspace", "info"]);
	assert!(!output.status.success());
	let stderr = String::from_utf8(output.stderr).unwrap();
	assert!(
		stderr.contains("invalid KDL") && stderr.contains(MANIFEST_FILE),
		"{stderr}"
	);
	fs::write(&manifest, "// repaired\n").unwrap();
	assert_info(
		projects.run(&nested, &["workspace", "info"]),
		&projects.first,
	);
	fs::write(&manifest, "broken {").unwrap();

	assert_success(projects.run(&nested, &["daemon", "stop"]));
	assert!(!is_running(&first));
	assert!(is_running(&second));
	assert_success(projects.run(&nested, &["daemon", "stop"]));
	assert_eq!(fs::read_to_string(projects.log_path(&first)).unwrap(), log);
}

#[cfg(unix)]
#[test]
fn stop_at_a_broken_nested_manifest_keeps_the_parent_daemon_running() {
	use std::os::unix::fs::symlink;

	let projects = Projects::new();
	let root = &projects.first;
	assert_info(projects.run(root, &["workspace", "info"]), root);
	let address = projects.addresses().into_iter().find(is_running).unwrap();
	let child = root.join("child");
	fs::create_dir(&child).unwrap();
	let marker = child.join(MANIFEST_FILE);
	symlink("missing.kdl", &marker).unwrap();

	let output = projects.run(&child, &["daemon", "stop"]);
	assert!(!output.status.success(), "{output:?}");
	let stderr = String::from_utf8(output.stderr).unwrap();
	assert!(
		stderr.contains(&format!("child/{MANIFEST_FILE}")),
		"{stderr}"
	);
	let cause = fs::metadata(&marker).unwrap_err().to_string();
	assert!(stderr.contains(&cause), "{stderr}");
	assert!(is_running(&address));
}

#[cfg(unix)]
#[test]
fn daemon_rejects_a_fifo_manifest_and_recovers_on_the_same_connection() {
	use std::{process::Command, time::Duration};

	use cotter::rpc::ClientConnection;
	use mandrel_daemon::WorkspaceDaemon;
	use mandrel_rpc::{WorkspaceRpc, WorkspaceRpcClient, WorkspaceRpcError};
	use tokio::{net::UnixStream, time::timeout};

	let projects = Projects::new();
	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	let Address::UnixSocket(socket) = projects.addresses().pop().unwrap() else {
		panic!("expected a Unix socket");
	};
	let manifest = projects.first.join(MANIFEST_FILE);
	let backup = manifest.with_extension("bak");
	let fifo = manifest.with_extension("fifo");
	assert!(Command::new("mkfifo")
		.arg(&fifo)
		.status()
		.unwrap()
		.success());
	let deadline = Duration::from_secs(5);
	cotter::block_on(async {
		let transport = UnixStream::connect(socket.as_path()).await.unwrap();
		let connection = ClientConnection::connect(transport, WorkspaceDaemon::interface_id())
			.await
			.unwrap();
		let client = WorkspaceRpcClient::from(connection.proxy().clone());
		let initial = timeout(deadline, client.info()).await.unwrap().unwrap();
		fs::rename(&manifest, &backup).unwrap();
		fs::rename(&fifo, &manifest).unwrap();
		let invalid = timeout(deadline, client.info()).await;
		fs::rename(&backup, &manifest).unwrap();

		let error = invalid.expect("manifest RPC blocked").unwrap_err();
		assert!(
			matches!(&error, WorkspaceRpcError::Manifest(message) if message.contains(MANIFEST_FILE)),
			"{error:?}"
		);
		assert_eq!(
			timeout(deadline, client.info()).await.unwrap().unwrap(),
			initial
		);
	});
}

#[test]
fn warm_daemon_rejects_a_replacement_workspace() {
	use std::time::Duration;

	use cotter::rpc::ClientConnection;
	use mandrel_daemon::WorkspaceDaemon;
	use mandrel_rpc::{WorkspacePath, WorkspaceRpc, WorkspaceRpcClient, WorkspaceRpcError};

	let projects = Projects::new();
	let root = &projects.first;
	let original = projects.directory.path().join("original");
	let replacement = projects.directory.path().join("replacement");
	fs::create_dir(&replacement).unwrap();
	fs::write(
		replacement.join(MANIFEST_FILE),
		"// valid replacement manifest\n",
	)
	.unwrap();

	assert_info(projects.run(root, &["workspace", "info"]), root);
	let address = projects.addresses().into_iter().find(is_running).unwrap();
	fs::rename(root, &original).unwrap();
	fs::rename(&replacement, root).unwrap();
	let result = cotter::block_on(async {
		tokio::time::timeout(Duration::from_secs(5), async {
			#[cfg(unix)]
			let transport = {
				let Address::UnixSocket(socket) = &address else {
					panic!("expected a Unix socket");
				};
				tokio::net::UnixStream::connect(socket.as_path())
					.await
					.unwrap()
			};
			#[cfg(windows)]
			let transport = tokio::net::windows::named_pipe::ClientOptions::new()
				.open(address.to_string())
				.unwrap();
			let connection = ClientConnection::connect(transport, WorkspaceDaemon::interface_id())
				.await
				.unwrap();
			let client = WorkspaceRpcClient::from(connection.proxy().clone());
			let cached = client.info().await;
			let redirected = client.info_at(WorkspacePath::from(root.as_path())).await;
			(cached, redirected)
		})
		.await
	});

	// A fresh CLI invocation discovers the replacement directory and starts its own daemon.
	assert_info(projects.run(root, &["workspace", "info"]), root);
	assert!(projects
		.addresses()
		.iter()
		.any(|candidate| candidate != &address && is_running(candidate)));
	assert_success(projects.run(root, &["daemon", "stop"]));
	assert!(is_running(&address));
	fs::rename(root, &replacement).unwrap();
	fs::rename(&original, root).unwrap();

	let (cached, redirected) = result.expect("daemon inspection timed out");
	let error = cached.unwrap_err();
	assert!(
		matches!(&error, WorkspaceRpcError::Manifest(message)
		if message.contains("failed to access") && message.contains("the project directory was replaced")
			&& message.contains("Reopen the workspace")),
		"{error:?}"
	);
	let error = redirected.unwrap_err();
	assert!(
		matches!(&error, WorkspaceRpcError::Manifest(message)
		if message.contains("the directory does not match this workspace")),
		"{error:?}"
	);
	assert_info(projects.run(root, &["workspace", "info"]), root);
	let log = fs::read_to_string(projects.log_path(&address)).unwrap();
	assert_eq!(
		log.matches("Mandrel workspace daemon started").count(),
		1,
		"{log}"
	);
}

#[test]
fn daemon_refreshes_its_workspace_after_a_move() {
	let mut projects = Projects::new();
	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	let address = projects.addresses().into_iter().find(is_running).unwrap();
	let parent = projects.directory.path().join("parent");
	fs::create_dir(&parent).unwrap();
	let moved = parent.join("moved");
	fs::rename(&projects.first, &moved).unwrap();
	projects.first = moved;

	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	let running = projects
		.addresses()
		.into_iter()
		.filter(is_running)
		.collect::<Vec<_>>();
	assert_eq!(running.as_slice(), std::slice::from_ref(&address));
	assert_success(projects.run(&projects.first, &["daemon", "stop"]));
	assert!(!is_running(&address));
}

#[test]
fn daemon_endpoint_survives_a_case_only_root_rename() {
	let projects = Projects::new();
	let root = &projects.first;
	let renamed = projects.directory.path().join("First");
	if fs::canonicalize(&renamed).ok() != Some(fs::canonicalize(root).unwrap()) {
		return;
	}

	assert_info(projects.run(root, &["workspace", "info"]), root);
	let address = projects.addresses().into_iter().find(is_running).unwrap();
	let intermediate = projects.directory.path().join("intermediate");
	fs::rename(root, &intermediate).unwrap();
	fs::rename(&intermediate, &renamed).unwrap();
	assert_info(projects.run(&renamed, &["workspace", "info"]), &renamed);
	let running = projects
		.addresses()
		.into_iter()
		.filter(is_running)
		.collect::<Vec<_>>();
	assert_eq!(running.as_slice(), std::slice::from_ref(&address));
	assert_success(projects.run(&renamed, &["daemon", "stop"]));
	assert!(!is_running(&address));
}

#[test]
fn differently_cased_roots_have_distinct_daemons_on_case_sensitive_filesystems() {
	let mut projects = Projects::new();
	let other_case = projects.directory.path().join("First");
	if other_case.exists() {
		return;
	}
	fs::rename(&projects.second, &other_case).unwrap();
	projects.second = other_case;
	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	let first = projects.addresses().into_iter().find(is_running).unwrap();
	assert_info(
		projects.run(&projects.second, &["workspace", "info"]),
		&projects.second,
	);
	let second = projects
		.addresses()
		.into_iter()
		.find(|address| address != &first && is_running(address))
		.unwrap();
	assert_success(projects.run(&projects.first, &["daemon", "stop"]));
	assert!(!is_running(&first));
	assert!(is_running(&second));
}

#[cfg(windows)]
#[test]
fn windows_daemon_releases_the_launch_directory() {
	let projects = Projects::new();
	let nested = projects.first.join("src");
	fs::create_dir(&nested).unwrap();
	assert_info(
		projects.run(&nested, &["workspace", "info"]),
		&projects.first,
	);
	let address = projects.addresses().into_iter().find(is_running).unwrap();
	let renamed = projects.first.join("renamed");
	fs::rename(nested, &renamed).unwrap();
	assert_info(
		projects.run(&renamed, &["workspace", "info"]),
		&projects.first,
	);
	let log = fs::read_to_string(projects.log_path(&address)).unwrap();
	assert_eq!(
		log.matches("Mandrel workspace daemon started").count(),
		1,
		"{log}"
	);
	assert_success(projects.run(&renamed, &["daemon", "stop"]));
	assert!(!is_running(&address));
}

#[cfg(unix)]
#[test]
fn long_runtime_paths_use_compact_sockets_without_stop_creating_them() {
	use std::os::unix::fs::FileTypeExt as _;

	let projects = Projects::with_long_runtime();
	assert_success(projects.run(&projects.first, &["daemon", "stop"]));
	assert!(projects.runtime_path().read_dir().unwrap().next().is_none());
	assert_info(
		projects.run(&projects.first, &["workspace", "info"]),
		&projects.first,
	);
	assert_info(
		projects.run(&projects.second, &["workspace", "info"]),
		&projects.second,
	);
	let sockets = projects
		.runtime_path()
		.join("mnd")
		.read_dir()
		.unwrap()
		.map(Result::unwrap)
		.filter(|entry| entry.file_type().unwrap().is_socket())
		.map(|entry| Address::unix_socket(entry.path()).unwrap())
		.collect::<Vec<_>>();
	assert_eq!(sockets.len(), 2);
	assert!(sockets.iter().all(is_running));
	assert_success(projects.run(&projects.first, &["daemon", "stop"]));
	assert_eq!(
		sockets.iter().filter(|address| is_running(address)).count(),
		1
	);
	assert_success(projects.run(&projects.second, &["daemon", "stop"]));
	assert!(sockets.iter().all(|address| !is_running(address)));
}

#[test]
fn help_and_version_are_available_outside_a_workspace() {
	let projects = Projects::new();
	let outside = projects.directory.path();
	let help = assert_success(projects.run(outside, &["--help"]));
	let usage_prefix = format!("Usage: mandrel{} ", std::env::consts::EXE_SUFFIX);
	assert!(
		help.lines().any(|line| line.starts_with(&usage_prefix)),
		"{help}"
	);
	assert!(help.contains("workspace"));
	assert!(assert_success(projects.run(outside, &["--version"])).starts_with("mandrel "));
	let output = projects.run(outside, &["workspace", "info"]);
	assert!(!output.status.success());
	assert!(String::from_utf8(output.stderr)
		.unwrap()
		.contains(MANIFEST_FILE));
	assert!(projects
		.addresses()
		.iter()
		.all(|address| !projects.log_path(address).exists()));
}
