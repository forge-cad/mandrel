use std::{
	fs, io,
	path::{Path, PathBuf},
};

use crate::{resolve_path_components, PathResolution};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum BlockerKind {
	MissingDirectory,
	DanglingLink,
	NonDirectory,
	NonRegularDestination,
	Unverified,
	OutsideWorkspace,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct PathBlocker {
	pub(super) prefix: PathBuf,
	pub(super) kind: BlockerKind,
}

impl PathBlocker {
	pub(super) fn is_ready(&self, root: &Path) -> bool {
		// Probe the original prefix in case a symlink earlier in the path changed.
		match resolve_path_components(Path::new(""), &self.prefix) {
			Ok(PathResolution::Complete { path, .. }) => match self.kind {
				BlockerKind::MissingDirectory => fs::symlink_metadata(path).is_ok(),
				BlockerKind::NonDirectory => match fs::metadata(path) {
					Ok(metadata) => metadata.is_dir(),
					Err(error) => error.kind() == io::ErrorKind::NotFound,
				},
				BlockerKind::NonRegularDestination => match fs::symlink_metadata(path) {
					Ok(metadata) => metadata.is_file(),
					Err(error) => error.kind() == io::ErrorKind::NotFound,
				},
				BlockerKind::DanglingLink | BlockerKind::Unverified => true,
				BlockerKind::OutsideWorkspace => path.starts_with(root),
			},
			Ok(PathResolution::Blocked { blocker, .. }) => {
				blocker.kind == BlockerKind::MissingDirectory && blocker != *self
			}
			Err(_) => false,
		}
	}
}
