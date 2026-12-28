use std::{
	collections::{HashMap, HashSet},
	path::{Path, PathBuf},
};

use crate::SourceId;

/// Previous spellings retained for in-memory edits after a source path is updated.
#[derive(Clone, Debug, Default)]
pub(super) struct EditPaths {
	by_path: HashMap<PathBuf, SourceId>,
	by_source: HashMap<SourceId, HashSet<PathBuf>>,
}

impl EditPaths {
	pub(super) fn get(&self, path: &Path) -> Option<SourceId> {
		self.by_path.get(path).copied()
	}

	pub(super) fn insert(&mut self, path: PathBuf, id: SourceId) {
		self.remove(&path);
		self.by_path.insert(path.clone(), id);
		self.by_source.entry(id).or_default().insert(path);
	}

	pub(super) fn remove(&mut self, path: &Path) {
		if let Some(id) = self.by_path.remove(path)
			&& let Some(paths) = self.by_source.get_mut(&id)
		{
			paths.remove(path);
			if paths.is_empty() {
				self.by_source.remove(&id);
			}
		}
	}

	pub(super) fn remove_source(&mut self, id: SourceId) {
		if let Some(paths) = self.by_source.remove(&id) {
			for path in paths {
				self.by_path.remove(&path);
			}
		}
	}
}
