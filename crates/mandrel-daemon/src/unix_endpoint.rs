use std::{
	fs, io,
	os::unix::{ffi::OsStrExt as _, fs::FileTypeExt as _},
};

use cotter::{Address, AddressError};
use cotter_transport_unix::{
	home_application_address, runtime_allows_home_fallback, runtime_application_address,
	EndpointMode, RuntimeEndpoint,
};
use data_encoding::BASE32_NOPAD;
use sha2::{Digest, Sha256};
use socket2::{Domain, SockAddr, Socket, Type};

const RUNTIME_DIRECTORY: &str = "mnd";
const HOME_DIRECTORY: &str = ".mnd";

pub(super) fn resolve(digest: [u8; 32], mode: EndpointMode) -> io::Result<Option<Address>> {
	resolve_with(
		digest,
		mode,
		runtime_application_address,
		home_application_address,
		runtime_allows_home_fallback,
	)
}

fn resolve_with(
	digest: [u8; 32],
	mode: EndpointMode,
	mut runtime_address: impl FnMut(&str, EndpointMode) -> io::Result<RuntimeEndpoint>,
	mut home_address: impl FnMut(&str, Option<&str>, EndpointMode) -> io::Result<Option<Address>>,
	mut allows_home: impl FnMut(&str, &Address) -> io::Result<bool>,
) -> io::Result<Option<Address>> {
	let hex = format!("{:x}", sha2::digest::Output::<Sha256>::from(digest));
	let legacy = format!("mandrel-{}", &hex[..32]);
	let runtime = runtime_address(&legacy, EndpointMode::LookupOnly)?;
	let runtime_socket = if let RuntimeEndpoint::Candidate(address) = &runtime {
		let state = probe_socket(address)?;
		if state == SocketState::PossiblyListening {
			return Ok(Some(address.clone()));
		}
		Some(state)
	} else {
		None
	};

	// A home daemon may have started while the runtime directory was unavailable.
	if let Ok(Some(address)) =
		resolve_home(&legacy, digest, EndpointMode::LookupOnly, &mut home_address)
		&& probe_socket(&address)? == SocketState::PossiblyListening
	{
		return Ok(Some(address));
	}

	let compact = runtime_address(RUNTIME_DIRECTORY, EndpointMode::LookupOnly)
		.and_then(|endpoint| probe_compact_endpoint(endpoint, digest));
	if let Ok(CompactEndpoint::Candidate {
		address,
		state: SocketState::PossiblyListening,
		..
	}) = &compact
	{
		return Ok(Some(address.clone()));
	}

	let runtime = if runtime == RuntimeEndpoint::Absent && mode == EndpointMode::Create {
		runtime_address(&legacy, mode)?
	} else {
		runtime
	};
	match runtime {
		RuntimeEndpoint::Candidate(address) => {
			let state = match runtime_socket {
				Some(state) => state,
				None => probe_socket(&address)?,
			};
			if state != SocketState::Vacant || !allows_home(&legacy, &address)? {
				return Ok(Some(address));
			}
		}
		RuntimeEndpoint::Absent => return Ok(None),
		RuntimeEndpoint::UseHome => {}
	}

	let compact = match compact? {
		CompactEndpoint::Absent if mode == EndpointMode::Create => {
			probe_compact_endpoint(runtime_address(RUNTIME_DIRECTORY, mode)?, digest)?
		}
		compact => compact,
	};
	if let CompactEndpoint::Candidate { anchor, address, state } = compact
		// Cotter verifies the mount using its own address, even for a compact socket.
		&& (state != SocketState::Vacant || !allows_home(RUNTIME_DIRECTORY, &anchor)?)
	{
		return Ok(Some(address));
	}

	resolve_home(&legacy, digest, mode, home_address)
}

enum CompactEndpoint {
	Candidate {
		anchor: Address,
		address: Address,
		state: SocketState,
	},
	Absent,
	Unavailable,
}

fn probe_compact_endpoint(
	endpoint: RuntimeEndpoint,
	digest: [u8; 32],
) -> io::Result<CompactEndpoint> {
	let anchor = match endpoint {
		RuntimeEndpoint::Candidate(anchor) => anchor,
		RuntimeEndpoint::Absent => return Ok(CompactEndpoint::Absent),
		RuntimeEndpoint::UseHome => return Ok(CompactEndpoint::Unavailable),
	};
	match compact_address(&anchor, digest, false) {
		Ok(address) => {
			let state = probe_socket(&address)?;
			Ok(CompactEndpoint::Candidate {
				anchor,
				address,
				state,
			})
		}
		Err(AddressError::TooLong { .. }) => Ok(CompactEndpoint::Unavailable),
		Err(error) => Err(io::Error::new(io::ErrorKind::InvalidInput, error)),
	}
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SocketState {
	Vacant,
	PossiblyListening,
	OtherEntry,
}

fn probe_socket(address: &Address) -> io::Result<SocketState> {
	let Address::UnixSocket(path) = address else {
		unreachable!("Unix endpoint discovery returned a named pipe");
	};
	let path = path.as_path();
	match fs::symlink_metadata(path) {
		Ok(metadata) if metadata.file_type().is_socket() => {}
		Ok(_) => return Ok(SocketState::OtherEntry),
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SocketState::Vacant),
		Err(error) => return Err(error),
	}

	// Cotter leaves the socket file behind after shutdown. Probe without waiting for a
	// busy listener, and let Cotter handle connection errors other than definite absence.
	let address = SockAddr::unix(path)?;
	let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
	socket.set_nonblocking(true)?;
	match socket.connect(&address) {
		Err(error)
			if matches!(
				error.kind(),
				io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
			) =>
		{
			Ok(SocketState::Vacant)
		}
		_ => Ok(SocketState::PossiblyListening),
	}
}

fn resolve_home(
	legacy: &str,
	digest: [u8; 32],
	mode: EndpointMode,
	mut home_address: impl FnMut(&str, Option<&str>, EndpointMode) -> io::Result<Option<Address>>,
) -> io::Result<Option<Address>> {
	match home_address(legacy, None, mode) {
		Err(error) if path_too_long(&error) => {}
		Err(error) if mode == EndpointMode::LookupOnly && error.kind() == io::ErrorKind::NotFound => {
			return Ok(None);
		}
		result => return result,
	}
	let compact = home_address(legacy, Some(HOME_DIRECTORY), mode).and_then(|anchor| {
		anchor
			.map(|anchor| compact_address(&anchor, digest, true))
			.transpose()
			.map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
	});
	match compact {
		Err(error)
			if mode == EndpointMode::LookupOnly
				&& (path_too_long(&error) || error.kind() == io::ErrorKind::NotFound) =>
		{
			Ok(None)
		}
		Err(error) if path_too_long(&error) => Err(io::Error::new(
			io::ErrorKind::InvalidInput,
			format!("{error}. Set XDG_RUNTIME_DIR to a short, private directory owned by your account"),
		)),
		result => result,
	}
}

fn compact_address(
	anchor: &Address,
	digest: [u8; 32],
	host_scoped: bool,
) -> Result<Address, AddressError> {
	let Address::UnixSocket(anchor) = anchor else {
		unreachable!("Unix endpoint discovery returned a named pipe")
	};
	let path = anchor.as_path();
	let digest = if host_scoped {
		// Cotter's home socket basename distinguishes hosts that share an account home.
		let hostname = path
			.file_name()
			.expect("a Cotter home socket has a basename");
		let mut hash = Sha256::new();
		hash.update(hostname.as_bytes());
		hash.update(digest);
		hash.finalize().into()
	} else {
		digest
	};
	let socket = BASE32_NOPAD.encode(&digest[..16]).to_ascii_lowercase();
	let directory = path
		.parent()
		.expect("a Cotter socket has a private directory");
	Address::unix_socket(directory.join(socket))
}

fn path_too_long(error: &io::Error) -> bool {
	matches!(
		error
			.get_ref()
			.and_then(|cause| cause.downcast_ref::<AddressError>()),
		Some(AddressError::TooLong { .. })
	)
}

#[cfg(test)]
mod tests {
	use std::{fs, io, os::unix::net::UnixListener, path::PathBuf};

	use super::{
		compact_address, resolve_home, resolve_with, Address, EndpointMode, RuntimeEndpoint,
		HOME_DIRECTORY, RUNTIME_DIRECTORY,
	};

	const WORKSPACE_DIGEST: [u8; 32] = [7; 32];

	#[test]
	fn existing_home_daemons_take_precedence_over_unused_runtime_endpoints() {
		for use_compact_home in [false, true] {
			let directory = tempfile::tempdir_in("/tmp").unwrap();
			let runtime_path = directory.path().join("runtime.sock");
			let runtime = Address::unix_socket(&runtime_path).unwrap();
			let home_anchor = Address::unix_socket(directory.path().join("home.sock")).unwrap();
			let home = if use_compact_home {
				compact_address(&home_anchor, WORKSPACE_DIGEST, true).unwrap()
			} else {
				home_anchor.clone()
			};
			let Address::UnixSocket(path) = &home else {
				unreachable!();
			};
			let _home_listener = UnixListener::bind(path.as_path()).unwrap();
			let resolve = |mode, private_runtime_dir_exists| {
				resolve_with(
					WORKSPACE_DIGEST,
					mode,
					|app, requested_mode| {
						assert_ne!(app, RUNTIME_DIRECTORY);
						assert_eq!(requested_mode, EndpointMode::LookupOnly);
						if private_runtime_dir_exists {
							Ok(RuntimeEndpoint::Candidate(runtime.clone()))
						} else {
							Ok(RuntimeEndpoint::Absent)
						}
					},
					|app, directory, requested_mode| {
						assert_eq!(requested_mode, EndpointMode::LookupOnly);
						if use_compact_home && directory.is_none() {
							return home_address(108, app, None, "0123456789a");
						}
						assert_eq!(directory, use_compact_home.then_some(HOME_DIRECTORY));
						Ok(Some(home_anchor.clone()))
					},
					|_, _| panic!("the resolver should find a listener before checking the mount"),
				)
				.unwrap()
				.unwrap()
			};

			for mode in [EndpointMode::LookupOnly, EndpointMode::Create] {
				assert_eq!(resolve(mode, false), home);
				assert_eq!(resolve(mode, true), home);
			}
			let runtime_listener = UnixListener::bind(&runtime_path).unwrap();
			assert_eq!(resolve(EndpointMode::LookupOnly, true), runtime);
			assert_eq!(resolve(EndpointMode::Create, true), runtime);
			drop(runtime_listener);
			assert!(runtime_path.exists());
			assert_eq!(resolve(EndpointMode::LookupOnly, true), home);
			assert_eq!(resolve(EndpointMode::Create, true), home);
		}
	}

	#[test]
	fn legacy_home_precedence_requires_a_listening_socket() {
		let directory = tempfile::tempdir_in("/tmp").unwrap();
		let anchor = Address::unix_socket(directory.path().join("daemon.sock")).unwrap();
		let compact = compact_address(&anchor, WORKSPACE_DIGEST, false).unwrap();
		let Address::UnixSocket(compact_path) = &compact else {
			unreachable!("expected a Unix socket");
		};
		let _compact_listener = UnixListener::bind(compact_path.as_path()).unwrap();

		let home = directory.path().join("home");
		fs::create_dir(&home).unwrap();
		let home_path = home.join("legacy.sock");
		let home_address = Address::unix_socket(&home_path).unwrap();
		let resolve = |mode| {
			resolve_with(
				WORKSPACE_DIGEST,
				mode,
				|app, requested_mode| {
					if app == RUNTIME_DIRECTORY {
						assert_eq!(requested_mode, EndpointMode::LookupOnly);
						Ok(RuntimeEndpoint::Candidate(anchor.clone()))
					} else {
						assert_eq!(requested_mode, EndpointMode::LookupOnly);
						Ok(RuntimeEndpoint::UseHome)
					}
				},
				|_, directory, home_mode| {
					assert!(directory.is_none());
					assert_eq!(home_mode, EndpointMode::LookupOnly);
					Ok(Some(home_address.clone()))
				},
				|_, _| panic!("an existing runtime listener does not need a fallback"),
			)
			.unwrap()
			.unwrap()
		};
		let assert_precedence = |expected: &Address| {
			assert_eq!(&resolve(EndpointMode::Create), expected);
			assert_eq!(&resolve(EndpointMode::LookupOnly), expected);
		};

		assert_precedence(&compact);
		fs::write(&home_path, "").unwrap();
		assert_precedence(&compact);
		fs::remove_file(&home_path).unwrap();
		let home_listener = UnixListener::bind(&home_path).unwrap();
		assert_precedence(&home_address);
		drop(home_listener);
		assert!(home_path.exists());
		assert_precedence(&compact);
	}

	#[test]
	fn live_compact_endpoint_survives_legacy_runtime_becoming_writable() {
		let directory = tempfile::tempdir_in("/tmp").unwrap();
		let legacy = Address::unix_socket(directory.path().join("legacy.sock")).unwrap();
		let anchor = Address::unix_socket(directory.path().join("daemon.sock")).unwrap();
		let compact = compact_address(&anchor, WORKSPACE_DIGEST, false).unwrap();
		let Address::UnixSocket(compact_path) = &compact else {
			unreachable!();
		};
		let resolve = |mode, legacy_read_only| {
			resolve_with(
				WORKSPACE_DIGEST,
				mode,
				|app, requested_mode| {
					assert_eq!(requested_mode, EndpointMode::LookupOnly);
					let address = if app == RUNTIME_DIRECTORY {
						&anchor
					} else {
						&legacy
					};
					Ok(RuntimeEndpoint::Candidate(address.clone()))
				},
				|_, _, home_mode| {
					assert_eq!(home_mode, EndpointMode::LookupOnly);
					Ok(None)
				},
				|app, _| Ok(app != RUNTIME_DIRECTORY && legacy_read_only),
			)
			.unwrap()
			.unwrap()
		};
		assert_eq!(resolve(EndpointMode::Create, true), compact);
		let listener = UnixListener::bind(compact_path.as_path()).unwrap();
		assert_eq!(resolve(EndpointMode::Create, false), compact);
		assert_eq!(resolve(EndpointMode::LookupOnly, false), compact);
		drop(listener);
		assert_eq!(resolve(EndpointMode::Create, false), legacy);
	}

	#[test]
	fn absent_and_stale_runtime_sockets_fall_back_to_home_on_read_only_mounts() {
		let directory = tempfile::tempdir_in("/tmp").unwrap();
		let anchor = Address::unix_socket(directory.path().join("daemon.sock")).unwrap();
		let home = Address::unix_socket(directory.path().join("home.sock")).unwrap();
		for compact in [false, true] {
			let address = if compact {
				compact_address(&anchor, WORKSPACE_DIGEST, false).unwrap()
			} else {
				anchor.clone()
			};
			let Address::UnixSocket(path) = &address else {
				unreachable!();
			};
			let resolve = |mode, read_only: Option<bool>| {
				resolve_with(
					WORKSPACE_DIGEST,
					mode,
					|app, lookup_mode| {
						assert_eq!(lookup_mode, EndpointMode::LookupOnly);
						if (app == RUNTIME_DIRECTORY) == compact {
							Ok(RuntimeEndpoint::Candidate(anchor.clone()))
						} else {
							Ok(RuntimeEndpoint::UseHome)
						}
					},
					|_, _, home_mode| {
						if home_mode == EndpointMode::LookupOnly {
							Ok(None)
						} else {
							assert_eq!(home_mode, mode);
							Ok(Some(home.clone()))
						}
					},
					|app, probe| {
						assert_eq!(app == RUNTIME_DIRECTORY, compact);
						assert_eq!(probe, &anchor);
						Ok(read_only.expect("the mount check requires an absent or stale socket"))
					},
				)
				.unwrap()
			};
			let assert_home_fallback = || {
				assert_eq!(
					resolve(EndpointMode::Create, Some(true)),
					Some(home.clone())
				);
				assert_eq!(resolve(EndpointMode::LookupOnly, Some(true)), None);
			};
			assert_home_fallback();

			let listener = UnixListener::bind(path.as_path()).unwrap();
			assert_eq!(resolve(EndpointMode::Create, None), Some(address.clone()));
			assert_eq!(
				resolve(EndpointMode::LookupOnly, None),
				Some(address.clone())
			);
			drop(listener);
			assert!(path.as_path().exists());
			assert_home_fallback();
			assert_eq!(
				resolve(EndpointMode::Create, Some(false)),
				Some(address.clone())
			);
			fs::remove_file(path.as_path()).unwrap();

			fs::write(path.as_path(), "").unwrap();
			assert_eq!(resolve(EndpointMode::Create, None).as_ref(), Some(&address));
			fs::remove_file(path.as_path()).unwrap();
		}
	}

	// Cotter's home resolver uses the account database rather than HOME. Supply synthetic home
	// paths while exercising the real address constructor and its platform byte limit.
	fn home_address(
		base_len: usize,
		app: &str,
		directory: Option<&str>,
		host: &str,
	) -> io::Result<Option<Address>> {
		let base = PathBuf::from(format!("/{}", "h".repeat(base_len - 1)));
		let legacy = format!(".cotter-{app}");
		let directory = directory.unwrap_or(&legacy);
		Address::unix_socket(base.join(directory).join(host))
			.map(Some)
			.map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
	}

	#[test]
	fn home_resolution_preserves_legacy_addresses_and_budgets_the_compact_socket() {
		let legacy = "mandrel-0123456789abcdef0123456789abcdef";
		let host = "0123456789a";
		let digest = [1; 32];
		let mode = EndpointMode::LookupOnly;
		let address = resolve_home(legacy, digest, mode, |app, directory, actual_mode| {
			assert_eq!(actual_mode, mode);
			home_address(30, app, directory, host)
		})
		.unwrap()
		.unwrap();
		assert_eq!(Some(address), home_address(30, legacy, None, host).unwrap());

		let limit = if cfg!(target_os = "linux") { 107 } else { 103 };
		let base_len = limit - HOME_DIRECTORY.len() - 26 - 2;
		let address = resolve_home(legacy, digest, mode, |app, directory, actual_mode| {
			assert_eq!(actual_mode, mode);
			home_address(base_len, app, directory, host)
		})
		.unwrap()
		.unwrap();
		let Address::UnixSocket(path) = address else {
			panic!("expected a Unix socket")
		};
		assert_eq!(path.as_path().as_os_str().len(), limit);
		assert_eq!(
			path.as_path().parent().unwrap().file_name().unwrap(),
			HOME_DIRECTORY
		);
		let other_host = resolve_home(legacy, digest, mode, |app, directory, _| {
			home_address(base_len, app, directory, "0123456789b")
		})
		.unwrap()
		.unwrap();
		assert_ne!(Address::from(path), other_host);
	}

	#[test]
	fn home_without_a_usable_path_is_absent_for_stop_and_clear_for_start() {
		let legacy = "mandrel-0123456789abcdef0123456789abcdef";
		let host = "0123456789a";
		let stop = resolve_home(
			legacy,
			[0; 32],
			EndpointMode::LookupOnly,
			|app, directory, mode| {
				assert_eq!(mode, EndpointMode::LookupOnly);
				home_address(108, app, directory, host)
			},
		);
		assert_eq!(stop.unwrap(), None);
		let start = resolve_home(
			legacy,
			[0; 32],
			EndpointMode::Create,
			|app, directory, mode| {
				assert_eq!(mode, EndpointMode::Create);
				home_address(108, app, directory, host)
			},
		);
		assert!(start.unwrap_err().to_string().contains("XDG_RUNTIME_DIR"));
		let missing = resolve_home(legacy, [0; 32], EndpointMode::LookupOnly, |_, _, _| {
			Err(io::ErrorKind::NotFound.into())
		});
		assert_eq!(missing.unwrap(), None);
	}
}
