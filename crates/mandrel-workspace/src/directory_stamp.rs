use std::{path::Path, time::SystemTime};

use crate::directory_identity::DirectoryIdentity;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirectoryStamp {
	identity: DirectoryIdentity,
	modified: SystemTime,
	#[cfg(unix)]
	changed: (i64, i64),
}

#[cfg(unix)]
pub(super) fn directory_stamp(path: &Path) -> Option<DirectoryStamp> {
	use std::os::unix::fs::MetadataExt as _;

	let metadata = std::fs::symlink_metadata(path).ok()?;
	if !metadata.is_dir() {
		return None;
	}
	Some(DirectoryStamp {
		identity: DirectoryIdentity::from_metadata(&metadata)?,
		modified: metadata.modified().ok()?,
		changed: (metadata.ctime(), metadata.ctime_nsec()),
	})
}

#[cfg(windows)]
pub(super) fn directory_stamp(path: &Path) -> Option<DirectoryStamp> {
	use cap_std::{ambient_authority, fs::Dir};

	let directory = Dir::open_ambient_dir(path, ambient_authority()).ok()?;
	let metadata = directory.dir_metadata().ok()?;
	Some(DirectoryStamp {
		identity: DirectoryIdentity::from_metadata(&metadata)?,
		modified: metadata.modified().ok()?.into_std(),
	})
}

#[cfg(not(any(unix, windows)))]
pub(super) fn directory_stamp(_: &Path) -> Option<DirectoryStamp> {
	None
}
