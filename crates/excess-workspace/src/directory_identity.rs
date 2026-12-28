use std::path::Path;

#[cfg(not(target_os = "macos"))]
use cap_fs_ext::MetadataExt;
#[cfg(target_os = "macos")]
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct DirectoryIdentity {
	volume: u64,
	index: u64,
}

impl DirectoryIdentity {
	pub(super) fn to_bytes(self) -> [u8; 16] {
		let mut bytes = [0; 16];
		bytes[..8].copy_from_slice(&self.volume.to_le_bytes());
		bytes[8..].copy_from_slice(&self.index.to_le_bytes());
		bytes
	}

	pub(super) fn from_metadata(metadata: &impl MetadataExt) -> Option<Self> {
		let index = metadata.ino();
		(index != 0).then(|| Self {
			volume: metadata.dev(),
			index,
		})
	}

	#[cfg(unix)]
	pub(super) fn for_path(path: &Path) -> Option<Self> {
		let metadata = std::fs::metadata(path).ok()?;
		if !metadata.is_dir() {
			return None;
		}
		Self::from_metadata(&metadata)
	}

	#[cfg(windows)]
	pub(super) fn for_path(path: &Path) -> Option<Self> {
		use cap_std::{ambient_authority, fs::Dir};

		let directory = Dir::open_ambient_dir(path, ambient_authority()).ok()?;
		Self::from_metadata(&directory.dir_metadata().ok()?)
	}

	#[cfg(not(any(unix, windows)))]
	pub(super) fn for_path(_: &Path) -> Option<Self> {
		None
	}
}
