use std::path::{Path, PathBuf};

use cotter::rpc::Codec;

/// A workspace path carried losslessly over the local RPC connection.
#[derive(Clone, Debug, PartialEq, Eq, Codec)]
pub struct WorkspacePath {
	bytes: Vec<u8>,
}

impl From<&Path> for WorkspacePath {
	fn from(path: &Path) -> Self {
		#[cfg(unix)]
		let bytes = {
			use std::os::unix::ffi::OsStrExt as _;
			path.as_os_str().as_bytes().to_vec()
		};
		#[cfg(windows)]
		let bytes = {
			use std::os::windows::ffi::OsStrExt as _;
			path
				.as_os_str()
				.encode_wide()
				.flat_map(u16::to_le_bytes)
				.collect()
		};
		Self { bytes }
	}
}

impl WorkspacePath {
	/// Decodes the path, rejecting malformed native encodings.
	pub fn into_path(self) -> Option<PathBuf> {
		#[cfg(unix)]
		{
			use std::{ffi::OsString, os::unix::ffi::OsStringExt as _};
			Some(PathBuf::from(OsString::from_vec(self.bytes)))
		}
		#[cfg(windows)]
		{
			use std::{ffi::OsString, os::windows::ffi::OsStringExt as _};
			let (units, remainder) = self.bytes.as_chunks::<2>();
			if !remainder.is_empty() {
				return None;
			}
			let wide = units
				.iter()
				.copied()
				.map(u16::from_le_bytes)
				.collect::<Vec<_>>();
			Some(PathBuf::from(OsString::from_wide(&wide)))
		}
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _, path::Path};

	use super::WorkspacePath;

	#[test]
	fn preserves_a_non_utf8_path() {
		let path = Path::new(OsStr::from_bytes(b"/workspace/\xff"));
		assert_eq!(WorkspacePath::from(path).into_path().as_deref(), Some(path));
	}
}
