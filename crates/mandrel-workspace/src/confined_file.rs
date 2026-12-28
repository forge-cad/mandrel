use std::{fs, io, path::Path};

use crate::directory_identity::DirectoryIdentity;

#[cfg(target_os = "macos")]
pub(super) type RootDirectory = fs::File;
#[cfg(not(target_os = "macos"))]
pub(super) type RootDirectory = cap_std::fs::Dir;

pub(super) fn open_source(
	directory: &RootDirectory,
	root: &Path,
	canonical: &Path,
) -> io::Result<fs::File> {
	let relative = canonical
		.strip_prefix(root)
		.expect("the resolved source is inside the workspace");
	let relative = if relative.as_os_str().is_empty() {
		Path::new(".")
	} else {
		relative
	};
	open_relative(directory, relative)
}

pub(super) fn root_identity(directory: &RootDirectory) -> io::Result<Option<DirectoryIdentity>> {
	#[cfg(target_os = "macos")]
	let metadata = directory.metadata()?;
	#[cfg(not(target_os = "macos"))]
	let metadata = directory.dir_metadata()?;
	Ok(DirectoryIdentity::from_metadata(&metadata))
}

#[cfg(target_os = "macos")]
fn no_symlinks() -> rustix::fs::OFlags {
	rustix::fs::OFlags::from_bits_retain(libc::O_NOFOLLOW_ANY as _)
}

#[cfg(target_os = "macos")]
pub(super) fn open_root(root: &Path) -> io::Result<RootDirectory> {
	use rustix::fs::{open, Mode, OFlags};

	// Search-only access lets the kernel traverse directories whose entries cannot be listed.
	// Canonicalization has already resolved allowed links, so refuse links introduced afterward.
	let search = OFlags::from_bits_retain(libc::O_SEARCH as _);
	Ok(fs::File::from(open(
		root,
		search | no_symlinks() | OFlags::CLOEXEC,
		Mode::empty(),
	)?))
}

#[cfg(target_os = "macos")]
fn open_relative(directory: &RootDirectory, relative: &Path) -> io::Result<fs::File> {
	use rustix::fs::{openat, Mode, OFlags};

	let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | no_symlinks();
	Ok(fs::File::from(openat(
		directory,
		relative,
		flags,
		Mode::empty(),
	)?))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn open_root(root: &Path) -> io::Result<RootDirectory> {
	use cap_fs_ext::DirExt as _;
	use cap_std::{ambient_authority, fs::Dir};

	let volume = root
		.ancestors()
		.last()
		.expect("a canonical workspace has a filesystem root");
	let mut directory = Dir::open_ambient_dir(volume, ambient_authority())?;
	// Open the canonical root one component at a time so replacing one of its ancestors with
	// a link cannot redirect the workspace. Keep the handles local to this read on Windows.
	let root_path = root
		.strip_prefix(volume)
		.expect("the workspace is inside its filesystem root");
	for component in root_path.components() {
		directory = directory.open_dir_nofollow(component.as_os_str())?;
	}
	Ok(directory)
}

#[cfg(not(target_os = "macos"))]
fn open_relative(directory: &RootDirectory, relative: &Path) -> io::Result<fs::File> {
	use cap_std::fs::OpenOptions;

	let mut options = OpenOptions::new();
	options.read(true);
	#[cfg(unix)]
	{
		use cap_fs_ext::OpenOptionsSyncExt as _;
		options.nonblock(true);
	}
	directory
		.open_with(relative, &options)
		.map(cap_std::fs::File::into_std)
}

#[cfg(all(test, unix))]
mod tests {
	use super::{open_root, open_source};
	use std::{fs, os::unix::fs::symlink};

	#[test]
	fn confined_open_rejects_links_outside_the_workspace() {
		let temp = tempfile::tempdir().unwrap();
		let root = temp.path().join("workspace");
		let sibling = temp.path().join("sibling");
		fs::create_dir(&root).unwrap();
		fs::create_dir(&sibling).unwrap();
		fs::write(root.join("source.mndrl"), "workspace source").unwrap();
		fs::write(sibling.join("source.mndrl"), "another workspace").unwrap();
		let root = fs::canonicalize(root).unwrap();
		let directory = open_root(&root).unwrap();
		assert!(open_source(&directory, &root, &root.join("source.mndrl")).is_ok());
		symlink(&sibling, root.join("sibling")).unwrap();
		assert!(open_source(&directory, &root, &root.join("sibling/source.mndrl")).is_err());

		symlink(&root, temp.path().join("alias")).unwrap();
		let noncanonical = root.parent().unwrap().join("alias");
		assert!(open_root(&noncanonical).is_err());
	}
}
