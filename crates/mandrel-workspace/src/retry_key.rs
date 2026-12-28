use std::{ffi::OsStr, path::PathBuf};

use crate::directory_key::DirectoryKey;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum RetryKey {
	Spelling(PathBuf),
	Entry(DirectoryKey, RetryName),
	Alias(RetryName),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum RetryName {
	Lowercase(String),
	NonAscii,
	Any,
}

pub(super) fn indexed_names(name: &OsStr) -> impl Iterator<Item = RetryName> {
	let name = name.to_str();
	let lowercase = name.map(|name| RetryName::Lowercase(name.to_lowercase()));
	let fallback = (!name.is_some_and(str::is_ascii)).then_some(RetryName::NonAscii);
	std::iter::once(RetryName::Any)
		.chain(lowercase)
		.chain(fallback)
}

pub(super) fn lookup_names(name: &OsStr) -> impl Iterator<Item = RetryName> {
	let (key, fallback) = match name.to_str() {
		Some(name) if name.is_ascii() => (
			RetryName::Lowercase(name.to_ascii_lowercase()),
			Some(RetryName::NonAscii),
		),
		// A filesystem can equate Unicode spellings with different lowercase forms.
		_ => (RetryName::Any, None),
	};
	std::iter::once(key).chain(fallback)
}
