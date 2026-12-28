use std::{fs::Metadata, path::Path};

/// Checks two regular-file lookups in the same verified directory for a shared entry.
#[cfg(unix)]
pub(super) fn same_file_entry(parent: &Path, left: &Metadata, right: &Metadata) -> bool {
	use std::{fs, os::unix::fs::MetadataExt as _};

	let matches = |metadata: &Metadata| {
		metadata.is_file() && metadata.dev() == left.dev() && metadata.ino() == left.ino()
	};
	if !left.is_file() || left.ino() == 0 || !matches(right) {
		return false;
	}
	if left.nlink() == 1 && right.nlink() == 1 {
		return true;
	}

	// Shared inode numbers alone cannot distinguish separate hard links in this directory.
	let Ok(entries) = fs::read_dir(parent) else {
		return false;
	};
	let mut found = false;
	for entry in entries {
		let Ok(metadata) = entry.and_then(|entry| entry.metadata()) else {
			return false;
		};
		if matches(&metadata) {
			if found {
				return false;
			}
			found = true;
		}
	}
	found
}

#[cfg(not(unix))]
pub(super) fn same_file_entry(_: &Path, _: &Metadata, _: &Metadata) -> bool {
	false
}

#[cfg(all(test, unix))]
mod tests {
	use std::fs;

	use super::same_file_entry;

	#[test]
	fn file_identity_requires_a_unique_entry_in_the_parent() {
		let temp = tempfile::tempdir().unwrap();
		let parent = temp.path().join("parent");
		fs::create_dir(&parent).unwrap();
		let file = parent.join("draft.mndrl");
		fs::write(&file, "on disk").unwrap();
		let metadata = fs::metadata(&file).unwrap();
		assert!(same_file_entry(&parent, &metadata, &metadata));

		fs::hard_link(&file, temp.path().join("outside.mndrl")).unwrap();
		let metadata = fs::metadata(&file).unwrap();
		assert!(same_file_entry(&parent, &metadata, &metadata));

		let other = parent.join("other.mndrl");
		fs::hard_link(&file, &other).unwrap();
		assert!(!same_file_entry(
			&parent,
			&fs::metadata(file).unwrap(),
			&fs::metadata(other).unwrap()
		));
	}
}
