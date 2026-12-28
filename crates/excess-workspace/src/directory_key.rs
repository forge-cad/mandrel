use std::path::{Path, PathBuf};

use crate::directory_identity::DirectoryIdentity;

/// A directory identity is an index key. Callers still verify candidate paths before rekeying.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum DirectoryKey {
	Filesystem(DirectoryIdentity),
	Path(PathBuf),
}

impl DirectoryKey {
	pub(super) fn for_parent(parent: &Path) -> Self {
		DirectoryIdentity::for_path(parent)
			.map(Self::Filesystem)
			.unwrap_or_else(|| Self::path(parent))
	}

	pub(super) fn path(parent: &Path) -> Self {
		Self::Path(dunce::simplified(parent).to_path_buf())
	}

	pub(super) fn with_path(&self, parent: &Path) -> impl Iterator<Item = Self> + use<> {
		let path = Self::path(parent);
		let fallback = (path != *self).then_some(path);
		std::iter::once(self.clone()).chain(fallback)
	}
}
