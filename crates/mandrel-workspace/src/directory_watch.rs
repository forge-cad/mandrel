use std::{collections::HashSet, path::PathBuf};

use crate::directory_stamp::DirectoryStamp;

#[derive(Clone, Debug, Default)]
pub(super) struct DirectoryWatch {
	stamp: Option<DirectoryStamp>,
	pub(super) entries: HashSet<PathBuf>,
	pub(super) paths: HashSet<PathBuf>,
}

impl DirectoryWatch {
	pub(super) fn invalidate(&mut self) {
		self.stamp = None;
	}

	pub(super) fn needs_check(&mut self, stamp: Option<DirectoryStamp>) -> bool {
		let changed = stamp.is_none() || self.stamp != stamp;
		self.stamp = stamp;
		changed
	}
}
