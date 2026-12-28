//! Versioned compiled-program artifacts for Mandrel.
//!
//! An [`Artifact`] is the complete input a runtime needs to execute a compiled Mandrel program:
//! the wasm component bytes and the WIT packages of the world the program was built for. Code
//! generation and the compiler produce artifacts; the runtime consumes them. Neither needs to
//! depend on the other.
//!
//! The on-disk encoding is a fixed magic, a little-endian format version, and a
//! [postcard](https://docs.rs/postcard) payload. Artifacts can stay in memory for embedders or be
//! written to a file for the daemon-to-runtime-process handoff.

use std::{
	fs,
	io::{self, Read as _, Write as _},
	path::{Path, PathBuf},
};

use mandrel_wit::{WitPackages, World, WorldError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identifies an encoded Mandrel artifact.
const MAGIC: &[u8; 8] = b"MNDRART\0";

/// The artifact format version produced by this crate.
pub const FORMAT_VERSION: u16 = 1;

/// The complete, self-describing output of compiling an Mandrel program.
///
/// The component bytes are opaque to this crate: they are validated only by the runtime that
/// compiles them with wasmtime. Strict runtime loading also requires the component itself to
/// embed matching WIT metadata (see `mandrel_wit::WitPackages::embed_in_component`). The WIT
/// packages are the exact packages the program's world was
/// resolved from, so [`Artifact::world`] reconstructs the world without reference to the project
/// directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
	component: Vec<u8>,
	world: WitPackages,
}

impl Artifact {
	/// Creates an artifact from component bytes and the WIT packages of its world.
	pub fn new(component: impl Into<Vec<u8>>, world: WitPackages) -> Self {
		Self {
			component: component.into(),
			world,
		}
	}

	/// Creates an artifact from component bytes and a resolved [`World`].
	pub fn from_world(component: impl Into<Vec<u8>>, world: &World) -> Self {
		Self::new(component, world.to_packages())
	}

	/// Returns the encoded wasm component bytes.
	pub fn component(&self) -> &[u8] {
		&self.component
	}

	/// Returns the WIT packages of the artifact's world.
	pub fn world_packages(&self) -> &WitPackages {
		&self.world
	}

	/// Resolves the artifact's world from its stored packages.
	pub fn world(&self) -> Result<World, WorldError> {
		World::from_packages(self.world.clone())
	}

	/// Consumes the artifact, returning its component bytes and WIT packages.
	pub fn into_parts(self) -> (Vec<u8>, WitPackages) {
		(self.component, self.world)
	}

	/// Encodes the artifact into its versioned on-disk format.
	pub fn to_bytes(&self) -> Result<Vec<u8>, ArtifactError> {
		let payload =
			postcard::to_allocvec(self).map_err(|error| ArtifactError::Encode(error.to_string()))?;
		let mut bytes = Vec::with_capacity(MAGIC.len() + size_of::<u16>() + payload.len());
		bytes.extend_from_slice(MAGIC);
		bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
		bytes.extend_from_slice(&payload);
		Ok(bytes)
	}

	/// Decodes an artifact from its versioned on-disk format.
	pub fn from_bytes(bytes: &[u8]) -> Result<Self, ArtifactError> {
		let header_len = MAGIC.len() + size_of::<u16>();
		if bytes.len() < MAGIC.len() {
			return Err(ArtifactError::Truncated);
		}
		if &bytes[..MAGIC.len()] != MAGIC {
			return Err(ArtifactError::BadMagic);
		}
		if bytes.len() < header_len {
			return Err(ArtifactError::Truncated);
		}
		let version = u16::from_le_bytes([bytes[MAGIC.len()], bytes[MAGIC.len() + 1]]);
		if version != FORMAT_VERSION {
			return Err(ArtifactError::UnsupportedVersion {
				found: version,
				supported: FORMAT_VERSION,
			});
		}
		let (artifact, remainder): (Self, &[u8]) = postcard::take_from_bytes(&bytes[header_len..])
			.map_err(|error| ArtifactError::InvalidPayload(error.to_string()))?;
		if !remainder.is_empty() {
			return Err(ArtifactError::InvalidPayload(format!(
				"{} trailing bytes after the artifact payload",
				remainder.len()
			)));
		}
		if artifact.component.is_empty() {
			return Err(ArtifactError::EmptyComponent);
		}
		Ok(artifact)
	}

	/// Writes the encoded artifact to `path`, atomically replacing the destination entry.
	/// If `path` is a symlink, the artifact replaces the link itself.
	pub fn write(&self, path: impl AsRef<Path>) -> Result<(), ArtifactError> {
		if self.component.is_empty() {
			return Err(ArtifactError::EmptyComponent);
		}
		let path = path.as_ref();
		let bytes = self.to_bytes()?;
		write_replacement(path, |file| file.write_all(&bytes)).map_err(|source| ArtifactError::Write {
			path: path.to_path_buf(),
			source,
		})
	}

	/// Reads and decodes the artifact stored in the regular file at `path`.
	pub fn read(path: impl AsRef<Path>) -> Result<Self, ArtifactError> {
		let path = path.as_ref();
		let bytes = read_regular_file(path).map_err(|source| ArtifactError::Read {
			path: path.to_path_buf(),
			source,
		})?;
		Self::from_bytes(&bytes)
	}
}

fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
	let not_regular = || {
		io::Error::new(
			io::ErrorKind::InvalidInput,
			"expected a regular artifact file",
		)
	};
	if !fs::metadata(path)?.is_file() {
		return Err(not_regular());
	}
	#[cfg(unix)]
	let mut file = {
		use rustix::fs::{open, Mode, OFlags};
		// An entry replaced after the metadata check must not block on open.
		let descriptor = open(
			path,
			OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
			Mode::empty(),
		)?;
		fs::File::from(descriptor)
	};
	#[cfg(not(unix))]
	let mut file = fs::File::open(path)?;
	if !file.metadata()?.is_file() {
		return Err(not_regular());
	}
	let mut bytes = Vec::new();
	file.read_to_end(&mut bytes)?;
	Ok(bytes)
}

fn write_replacement(
	path: &Path,
	write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
	let parent = path
		.parent()
		.filter(|parent| !parent.as_os_str().is_empty())
		.unwrap_or_else(|| Path::new("."));
	let mut builder = tempfile::Builder::new();
	builder.prefix(".mandrel-artifact-");
	#[cfg(unix)]
	let permissions = {
		use std::os::unix::fs::PermissionsExt as _;

		let permissions = match fs::symlink_metadata(path) {
			Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
			Ok(_) => None,
			Err(error) if error.kind() == io::ErrorKind::NotFound => None,
			Err(error) => return Err(error),
		};
		if permissions.is_none() {
			builder.permissions(fs::Permissions::from_mode(0o666));
		}
		permissions
	};
	let mut file = builder.tempfile_in(parent)?;
	write(file.as_file_mut())?;
	#[cfg(unix)]
	if let Some(permissions) = permissions {
		file.as_file().set_permissions(permissions)?;
	}
	file.as_file().sync_all()?;
	file.persist(path).map_err(|error| error.error)?;
	Ok(())
}

/// Errors from encoding, decoding, or reading and writing an artifact.
#[derive(Debug, Error)]
pub enum ArtifactError {
	/// The byte stream ended before the artifact header or payload was complete.
	#[error("artifact is truncated")]
	Truncated,
	/// The byte stream does not start with the Mandrel artifact magic.
	#[error("not an Mandrel artifact (bad magic)")]
	BadMagic,
	/// The artifact was written by a newer or incompatible format version.
	#[error("unsupported artifact format version {found} (this build supports {supported})")]
	UnsupportedVersion {
		/// The version found in the byte stream.
		found: u16,
		/// The version this build reads and writes.
		supported: u16,
	},
	/// The payload after the header could not be decoded.
	#[error("artifact payload is invalid: {0}")]
	InvalidPayload(String),
	/// The payload could not be encoded.
	#[error("failed to encode artifact: {0}")]
	Encode(String),
	/// The artifact carries no component bytes.
	#[error("artifact has an empty component")]
	EmptyComponent,
	/// An artifact file could not be read.
	#[error("failed to read artifact from {path}")]
	Read {
		/// The path being read.
		path: PathBuf,
		/// The underlying I/O error.
		#[source]
		source: io::Error,
	},
	/// An artifact file could not be written.
	#[error("failed to write artifact to {path}")]
	Write {
		/// The path being written.
		path: PathBuf,
		/// The underlying I/O error.
		#[source]
		source: io::Error,
	},
}

#[cfg(test)]
mod tests {
	use std::{
		fs,
		io::{self, Write as _},
	};

	use mandrel_wit::{WitPackages, WitSource};

	use super::{write_replacement, Artifact};

	#[test]
	fn partial_replacement_leaves_the_original_artifact_intact() {
		let directory = tempfile::tempdir().unwrap();
		let path = directory.path().join("program.artifact");
		let packages = WitPackages::single(WitSource::new("world.wit", "package test:p; world w {}"));
		let artifact = Artifact::new(b"original component".to_vec(), packages);
		artifact.write(&path).unwrap();
		let original = fs::read(&path).unwrap();
		let error = write_replacement(&path, |file| {
			file.write_all(b"partial bytes")?;
			Err(io::ErrorKind::StorageFull.into())
		})
		.unwrap_err();
		assert_eq!(error.kind(), io::ErrorKind::StorageFull);
		assert_eq!(fs::read(&path).unwrap(), original);
		assert_eq!(Artifact::read(&path).unwrap(), artifact);
		assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
	}
}
