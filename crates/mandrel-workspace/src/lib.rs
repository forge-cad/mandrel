//! Source identity and project loading for Mandrel.
//!
//! This crate is the bottom of the compiler stack and performs no compilation. It provides:
//!
//! - [`SourceId`] and [`Span`], the stable identity of a source and a byte range within it;
//! - [`SourceSet`], an in-memory collection of sources that an embedder can build without
//!   touching the filesystem;
//! - [`Workspace`], a project rooted at a directory containing `mandrel.kdl`, with stamped file
//!   reads that skip re-reading unchanged files.
//!
//! It has no dependency on cotter, pulsars, or wasmtime.

mod confined_file;
mod directory_identity;
mod directory_key;
mod directory_stamp;
mod directory_watch;
mod edit_paths;
mod file_identity;
mod path_blocker;
mod pending_file_paths;
mod retry_key;

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;
use std::{
	fmt, fs,
	io::{self, Read as _},
};

use thiserror::Error;

use crate::confined_file::RootDirectory;
use crate::directory_identity::DirectoryIdentity;
use crate::directory_key::DirectoryKey;
use crate::edit_paths::EditPaths;
use crate::path_blocker::{BlockerKind, PathBlocker};
use crate::pending_file_paths::PendingFilePaths;

/// The name of the file that marks an Mandrel project root.
pub const MANIFEST_FILE: &str = "mandrel.kdl";

/// The stable identity of one source within a [`SourceSet`].
///
/// A [`SourceId`] remains valid, and keeps naming the same source, while that source's text is
/// edited through [`SourceSet::insert`] or [`SourceSet::set_text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(u32);

impl SourceId {
	/// Returns the zero-based index of this source in its [`SourceSet`].
	pub const fn index(self) -> u32 {
		self.0
	}

	fn from_index(index: usize) -> Self {
		let index = u32::try_from(index).expect("a source set cannot hold more than u32::MAX sources");
		Self(index)
	}
}

impl fmt::Display for SourceId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "source#{}", self.0)
	}
}

/// A half-open byte range `[start, end)` within one source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
	start: u32,
	end: u32,
}

impl Span {
	/// Creates a span from byte offsets. `start` must not be greater than `end`.
	pub const fn new(start: u32, end: u32) -> Self {
		Self { start, end }
	}

	/// Returns the first byte offset of the span.
	pub const fn start(self) -> u32 {
		self.start
	}

	/// Returns the one-past-the-end byte offset of the span.
	pub const fn end(self) -> u32 {
		self.end
	}

	/// Returns the length of the span in bytes.
	pub const fn len(self) -> u32 {
		self.end.saturating_sub(self.start)
	}

	/// Returns whether the span covers no bytes.
	pub const fn is_empty(self) -> bool {
		self.start >= self.end
	}

	/// Returns whether `offset` lies inside the half-open span.
	pub const fn contains(self, offset: u32) -> bool {
		self.start <= offset && offset < self.end
	}
}

/// The filesystem stamp of a disk-backed source: its byte length and modification time.
///
/// A source is re-read only when its stamp changes. An edit that preserves both length and
/// modification time is not detected, which is the accepted trade-off of avoiding a read (and a
/// content hash) for every unchanged file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
	len: u64,
	modified: Option<SystemTime>,
}

impl FileStamp {
	/// Captures the stamp of open file metadata.
	pub fn from_metadata(metadata: &fs::Metadata) -> Self {
		Self {
			len: metadata.len(),
			modified: metadata.modified().ok(),
		}
	}

	/// Returns the file length in bytes recorded in the stamp.
	pub const fn byte_len(self) -> u64 {
		self.len
	}

	/// Returns the modification time recorded in the stamp, if the platform provided one.
	pub const fn modified(self) -> Option<SystemTime> {
		self.modified
	}
}

/// One source file: a path label, an optional disk layer, and an optional overlay layer.
///
/// A source is backed by disk, by an overlay, or by both. The effective text is the overlay when
/// one is present, otherwise the disk text. Overlays model unsaved editor buffers and other host
/// edits: refreshing the disk layer through [`Workspace::read`] never discards an overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
	path: PathBuf,
	disk: Option<DiskLayer>,
	overlay: Option<String>,
}

/// The cached text and stamp of a file read from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DiskLayer {
	text: String,
	stamp: FileStamp,
	parent: Option<DirectoryKey>,
}

impl Source {
	/// Creates an in-memory source whose text is an overlay and which has no disk layer.
	pub fn new(path: impl Into<PathBuf>, text: impl Into<String>) -> Self {
		Self {
			path: path.into(),
			disk: None,
			overlay: Some(text.into()),
		}
	}

	/// Creates a source with a disk layer and no overlay.
	pub fn with_stamp(path: impl Into<PathBuf>, text: impl Into<String>, stamp: FileStamp) -> Self {
		Self {
			path: path.into(),
			disk: Some(DiskLayer {
				text: text.into(),
				stamp,
				parent: None,
			}),
			overlay: None,
		}
	}

	/// Returns the path of the source.
	pub fn path(&self) -> &Path {
		&self.path
	}

	/// Returns the effective text: the overlay when present, otherwise the disk layer.
	pub fn text(&self) -> &str {
		match (&self.overlay, &self.disk) {
			(Some(overlay), _) => overlay,
			(None, Some(disk)) => &disk.text,
			(None, None) => unreachable!("a source always has a disk layer or an overlay"),
		}
	}

	/// Returns the disk-layer text, if this source has been read from or written to disk.
	pub fn disk_text(&self) -> Option<&str> {
		self.disk.as_ref().map(|disk| disk.text.as_str())
	}

	/// Returns the overlay text, if this source has an overlay.
	pub fn overlay_text(&self) -> Option<&str> {
		self.overlay.as_deref()
	}

	/// Returns whether this source has an overlay taking precedence over its disk text.
	pub fn has_overlay(&self) -> bool {
		self.overlay.is_some()
	}

	/// Returns the stamp of the disk layer, if one exists.
	///
	/// While an overlay is active this stamp describes the last verified disk read, not the
	/// effective text.
	pub fn stamp(&self) -> Option<FileStamp> {
		self.disk.as_ref().map(|disk| disk.stamp)
	}

	/// Returns the effective text covered by `span`, or `None` if the range is out of bounds or does
	/// not fall on UTF-8 character boundaries.
	pub fn slice(&self, span: Span) -> Option<&str> {
		let start = usize::try_from(span.start()).ok()?;
		let end = usize::try_from(span.end()).ok()?;
		self.text().get(start..end)
	}
}

/// An ordered collection of sources with stable [`SourceId`]s.
///
/// [`SourceSet`] is purely in-memory: embedders can supply sources under logical paths without a
/// project directory. Inserting a path that already exists updates its in-place overlay and keeps
/// its [`SourceId`], which lets incremental compilation key caches by source identity. A disk-
/// backed source can be refreshed through [`Workspace::read`] without losing its overlay.
/// Discarded overlay-only sources leave a tombstone so their ids are never reused.
#[derive(Clone, Debug, Default)]
pub struct SourceSet {
	sources: Vec<Option<Source>>,
	live: usize,
	by_path: HashMap<PathBuf, SourceId>,
	directory_paths: HashMap<PathBuf, SourceId>,
	edit_paths: EditPaths,
	file_paths: HashMap<DirectoryKey, FilePathBucket>,
	indexed_paths: HashMap<SourceId, IndexedFilePath>,
	pending_file_paths: PendingFilePaths,
}

#[derive(Clone, Debug, Default)]
struct FilePathBucket {
	by_name: HashMap<String, Vec<SourceId>>,
	fallback: Vec<SourceId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct IndexedFilePath {
	parent: DirectoryKey,
	canonical_alias: Option<PathBuf>,
	short_name_candidate: bool,
}

impl SourceSet {
	/// Creates an empty source set.
	pub fn new() -> Self {
		Self::default()
	}

	/// Inserts a source, or sets the overlay of the source already stored under `path`.
	///
	/// The returned [`SourceId`] is stable across replacements. An existing disk layer and its
	/// stamp are preserved; [`Workspace::read`] continues to refresh the disk layer underneath the
	/// overlay.
	/// Directory-only spellings such as `main.mndrl/.` have a separate id from `main.mndrl`.
	pub fn insert(&mut self, path: impl Into<PathBuf>, text: impl Into<String>) -> SourceId {
		let path = path.into();
		if let Some(id) = self.id_by_path(&path) {
			self.set_text(id, text);
			return id;
		}
		let track_file = path.is_absolute() && !requires_directory(&path);
		let id = self.push_source(Source::new(path, text));
		if track_file {
			self.pending_file_paths.insert(id);
		}
		id
	}

	fn push_source(&mut self, source: Source) -> SourceId {
		let id = SourceId::from_index(self.sources.len());
		self.claim_path(source.path.clone(), id);
		self.sources.push(Some(source));
		self.live += 1;
		id
	}

	fn claim_path(&mut self, path: PathBuf, id: SourceId) {
		// Path equality ignores trailing separators and `/.`.
		if requires_directory(&path) {
			self.directory_paths.insert(path, id);
		} else {
			self.edit_paths.remove(&path);
			self.by_path.insert(path, id);
		}
	}

	/// Updates the disk layer of the source stored under `path`, creating it if needed.
	///
	/// An existing overlay is left in place.
	fn set_disk(
		&mut self,
		path: PathBuf,
		text: String,
		stamp: FileStamp,
		parent: DirectoryKey,
		existing: Option<SourceId>,
	) -> SourceId {
		let disk = Some(DiskLayer {
			text,
			stamp,
			parent: Some(parent.clone()),
		});
		if let Some(id) = existing {
			let source = self.sources[id.index() as usize]
				.as_mut()
				.expect("a live path maps to a live source");
			source.disk = disk;
			return id;
		}
		let id = self.push_source(Source {
			path,
			disk,
			overlay: None,
		});
		self.track_file_path(id, parent, None, false);
		id
	}

	/// Moves a source to a new path without changing its id or layers, returning the old path.
	fn rekey(
		&mut self,
		id: SourceId,
		new_path: PathBuf,
		parent: DirectoryKey,
		missing: bool,
	) -> Option<PathBuf> {
		let source = self.source(id)?;
		if source.path == new_path {
			return Some(new_path);
		}
		if self.by_path.contains_key(&new_path) {
			return None;
		}
		let old_path = source.path.clone();
		self.untrack_file_path(id);
		self.by_path.remove(&old_path);
		self.sources[id.index() as usize]
			.as_mut()
			.expect("a live path maps to a live source")
			.path = new_path.clone();
		self.claim_path(new_path, id);
		self.track_file_path(id, parent, None, missing);
		Some(old_path)
	}

	/// Discards an overlay-only source without changing the ids of other sources.
	///
	/// Returns `false` if the id is unknown, was already discarded, or names a source with a disk
	/// layer to fall back to.
	pub fn discard_overlay(&mut self, id: SourceId) -> bool {
		let Some(source) = self.source(id) else {
			return false;
		};
		if source.overlay.is_none() || source.disk.is_some() {
			return false;
		}
		let path = source.path.clone();
		if requires_directory(&path) {
			self.directory_paths.remove(&path);
		} else {
			self.by_path.remove(&path);
		}
		self.edit_paths.remove_source(id);
		self.pending_file_paths.remove(id);
		self.untrack_file_path(id);
		self.sources[id.index() as usize] = None;
		self.live -= 1;
		true
	}

	/// Sets the overlay text of the source named by `id`, returning `false` if the id is unknown.
	///
	/// Any disk layer and stamp are preserved.
	pub fn set_text(&mut self, id: SourceId, text: impl Into<String>) -> bool {
		let Some(Some(source)) = self.sources.get_mut(id.index() as usize) else {
			return false;
		};
		source.overlay = Some(text.into());
		true
	}

	/// Removes the overlay of the source named by `id`, revealing its disk text.
	///
	/// Returns `false` if the id is unknown, has no overlay, or is overlay-only (with no disk layer
	/// to fall back to), in which case the source is left unchanged.
	pub fn clear_overlay(&mut self, id: SourceId) -> bool {
		let Some(Some(source)) = self.sources.get_mut(id.index() as usize) else {
			return false;
		};
		if source.overlay.is_none() || source.disk.is_none() {
			return false;
		}
		source.overlay = None;
		true
	}

	/// Returns whether the source named by `id` has an overlay.
	pub fn has_overlay(&self, id: SourceId) -> bool {
		self.source(id).is_some_and(Source::has_overlay)
	}

	/// Returns the source named by `id`.
	pub fn source(&self, id: SourceId) -> Option<&Source> {
		self.sources.get(id.index() as usize)?.as_ref()
	}

	/// Returns the id assigned to the current source path or a retained edit spelling.
	pub fn id_by_path(&self, path: impl AsRef<Path>) -> Option<SourceId> {
		let path = path.as_ref();
		if requires_directory(path) {
			return self.directory_paths.get(path).copied();
		}
		self
			.by_path
			.get(path)
			.copied()
			.or_else(|| self.edit_paths.get(path))
	}

	/// Returns the source currently assigned to `path`, with its id.
	pub fn source_by_path(&self, path: impl AsRef<Path>) -> Option<(SourceId, &Source)> {
		let id = self.id_by_path(path)?;
		Some((id, self.source(id)?))
	}

	/// Returns the number of live sources in the set.
	pub fn len(&self) -> usize {
		self.live
	}

	/// Returns whether the set contains no live sources.
	pub fn is_empty(&self) -> bool {
		self.live == 0
	}

	/// Iterates over live sources and their ids in insertion order.
	pub fn iter(&self) -> impl Iterator<Item = (SourceId, &Source)> {
		self.sources.iter().enumerate().filter_map(|(index, slot)| {
			slot
				.as_ref()
				.map(|source| (SourceId::from_index(index), source))
		})
	}

	fn track_file_path(
		&mut self,
		id: SourceId,
		parent: DirectoryKey,
		canonical_alias: Option<PathBuf>,
		missing: bool,
	) {
		self.pending_file_paths.remove(id);
		let mut index = IndexedFilePath {
			parent,
			canonical_alias,
			short_name_candidate: false,
		};
		index.short_name_candidate =
			cfg!(windows) && missing && could_be_short_filename(self.indexed_path(id, &index));
		if self.indexed_paths.get(&id) == Some(&index) {
			return;
		}
		self.untrack_file_path(id);
		let path = self.indexed_path(id, &index);
		let (key, fallback) = filename_keys(path);
		for parent in index.parent.with_path(source_parent(path)) {
			let bucket = self.file_paths.entry(parent).or_default();
			if let Some(key) = &key {
				bucket.by_name.entry(key.clone()).or_default().push(id);
			}
			if fallback || index.short_name_candidate {
				bucket.fallback.push(id);
			}
		}
		self.indexed_paths.insert(id, index);
	}

	fn indexed_path<'a>(&'a self, id: SourceId, index: &'a IndexedFilePath) -> &'a Path {
		index.canonical_alias.as_deref().unwrap_or_else(|| {
			self
				.source(id)
				.expect("only live sources have indexed paths")
				.path()
		})
	}

	fn untrack_file_path(&mut self, id: SourceId) {
		let Some(index) = self.indexed_paths.remove(&id) else {
			return;
		};
		let path = self.indexed_path(id, &index);
		let (key, fallback) = filename_keys(path);
		for parent in index.parent.with_path(source_parent(path)) {
			let Some(bucket) = self.file_paths.get_mut(&parent) else {
				continue;
			};
			if let Some(key) = &key
				&& let Some(ids) = bucket.by_name.get_mut(key)
			{
				ids.retain(|candidate| *candidate != id);
				if ids.is_empty() {
					bucket.by_name.remove(key);
				}
			}
			if fallback || index.short_name_candidate {
				bucket.fallback.retain(|candidate| *candidate != id);
			}
			if bucket.by_name.is_empty() && bucket.fallback.is_empty() {
				self.file_paths.remove(&parent);
			}
		}
	}

	fn file_path_candidates(
		&self,
		parent: &DirectoryKey,
		parent_path: &Path,
		target_name: &OsStr,
	) -> HashSet<SourceId> {
		let mut candidates = HashSet::new();
		let key = target_name
			.to_str()
			.filter(|name| name.is_ascii())
			.map(str::to_ascii_lowercase);
		for parent in parent.with_path(parent_path) {
			let Some(bucket) = self.file_paths.get(&parent) else {
				continue;
			};
			if let Some(key) = &key {
				candidates.extend(bucket.by_name.get(key).into_iter().flatten().copied());
			} else {
				// The filesystem can equate names that have different lowercase keys.
				candidates.extend(bucket.by_name.values().flatten().copied());
			}
			candidates.extend(bucket.fallback.iter().copied());
		}
		candidates
	}
}

fn filename_keys(path: &Path) -> (Option<String>, bool) {
	match path.file_name().and_then(|name| name.to_str()) {
		Some(name) => (Some(name.to_lowercase()), !name.is_ascii()),
		None => (None, true),
	}
}

fn could_be_short_filename(path: &Path) -> bool {
	let Some(name) = path.file_name().and_then(OsStr::to_str) else {
		return false;
	};
	let (stem, extension) = name.split_once('.').unwrap_or((name, ""));
	// Include assigned short names without a tilde. The filesystem verifies the match.
	(1..=8).contains(&stem.len()) && extension.len() <= 3 && !extension.contains('.')
}

fn source_parent(path: &Path) -> &Path {
	path.parent().unwrap_or(path)
}

impl<P, S> FromIterator<(P, S)> for SourceSet
where
	P: Into<PathBuf>,
	S: Into<String>,
{
	fn from_iter<I: IntoIterator<Item = (P, S)>>(iter: I) -> Self {
		let mut set = Self::new();
		for (path, text) in iter {
			set.insert(path, text);
		}
		set
	}
}

/// A disk-backed Mandrel project root and the sources read through it.
#[derive(Clone, Debug)]
pub struct Workspace {
	root: PathBuf,
	root_identity: Option<DirectoryIdentity>,
	// Keep the original inode allocated until the last workspace clone is dropped.
	#[cfg(unix)]
	_root_handle: std::sync::Arc<RootDirectory>,
	sources: SourceSet,
}

impl Workspace {
	/// Opens the nearest ancestor of `start` that contains `mandrel.kdl`, including `start` itself.
	/// If the path ends in missing components, discovery starts from the nearest existing directory.
	/// A marker entry that cannot be opened as a regular file produces an I/O error.
	pub fn discover(start: impl AsRef<Path>) -> Result<Self, WorkspaceError> {
		let start = start.as_ref();
		let absolute = if start.is_absolute() {
			start.to_path_buf()
		} else {
			std::env::current_dir()
				.map_err(WorkspaceError::CurrentDir)?
				.join(start)
		};
		let absolute = match resolve_path_components(Path::new(""), &absolute) {
			Ok(PathResolution::Complete { path, .. }) => path,
			Ok(PathResolution::Blocked { entry, blocker, .. })
				if blocker.kind == BlockerKind::MissingDirectory
					&& absolute.strip_prefix(&blocker.prefix).is_ok_and(|suffix| {
						suffix
							.components()
							.all(|part| matches!(part, Component::Normal(_)))
					}) =>
			{
				source_parent(&entry).to_path_buf()
			}
			Ok(PathResolution::Blocked { source, .. }) | Err(source) => {
				return Err(WorkspaceError::Io {
					path: absolute,
					source,
				});
			}
		};
		for directory in absolute.ancestors() {
			if has_manifest_entry(directory)? {
				return Self::open_marked_root(directory.to_path_buf());
			}
		}
		Err(WorkspaceError::ProjectNotFound {
			start: start.to_path_buf(),
		})
	}

	/// Opens the project rooted at `root`, which must contain `mandrel.kdl`.
	///
	/// Use [`Self::validate_manifest`] to check the contents separately.
	/// The root is stored in its platform-canonical form (verbatim on Windows) for containment
	/// checks. [`Workspace::root`] exposes it in the simplified form when the platform permits.
	pub fn open(root: impl AsRef<Path>) -> Result<Self, WorkspaceError> {
		let root = root.as_ref();
		let root = fs::canonicalize(root).map_err(|source| WorkspaceError::Io {
			path: root.to_path_buf(),
			source,
		})?;
		if !has_manifest_entry(&root)? {
			return Err(WorkspaceError::MissingManifest { root });
		}
		Self::open_marked_root(root)
	}

	fn open_marked_root(root: PathBuf) -> Result<Self, WorkspaceError> {
		let root_error = |source| WorkspaceError::Io {
			path: root.clone(),
			source,
		};
		let directory = confined_file::open_root(&root).map_err(root_error)?;
		let root_identity = confined_file::root_identity(&directory).map_err(root_error)?;
		let path = dunce::simplified(&root).join(MANIFEST_FILE);
		open_manifest(&directory, &path).map_err(|source| WorkspaceError::Io { path, source })?;
		Ok(Self {
			root_identity,
			root,
			#[cfg(unix)]
			_root_handle: std::sync::Arc::new(directory),
			sources: SourceSet::new(),
		})
	}

	/// Returns the canonical project root, in the simplified platform form when possible.
	pub fn root(&self) -> &Path {
		dunce::simplified(&self.root)
	}

	/// Returns the host-local filesystem identity of the directory opened for this workspace.
	/// The identity is intended for live workspace lookup and can be recycled after deletion.
	pub fn root_filesystem_id(&self) -> Option<[u8; 16]> {
		self.root_identity.map(DirectoryIdentity::to_bytes)
	}

	/// Returns the path of the project's `mandrel.kdl`.
	pub fn manifest_path(&self) -> PathBuf {
		self.root().join(MANIFEST_FILE)
	}

	/// Reads the current manifest of this workspace and checks that it is a valid KDL v2 document.
	pub fn validate_manifest(&self) -> Result<(), WorkspaceError> {
		self.validated_manifest_root().map(|_| ())
	}

	/// Validates the current manifest and returns the canonical root used for that read.
	pub fn validated_manifest_root(&self) -> Result<PathBuf, WorkspaceError> {
		let (root, directory) = self.verified_root()?;
		Self::validate_manifest_in(&root, &directory)
	}

	/// Validates the manifest at an absolute location of the same workspace directory and returns
	/// the canonical root used for that read.
	pub fn validated_manifest_root_at(&self, root: &Path) -> Result<PathBuf, WorkspaceError> {
		let io_error = |source| WorkspaceError::Io {
			path: root.to_path_buf(),
			source,
		};
		if !root.is_absolute() {
			return Err(io_error(io::Error::new(
				io::ErrorKind::InvalidInput,
				"expected an absolute workspace root",
			)));
		}
		let canonical = fs::canonicalize(root).map_err(io_error)?;
		let directory = confined_file::open_root(&canonical).map_err(io_error)?;
		let found = confined_file::root_identity(&directory).map_err(io_error)?;
		if self.root_identity.is_none() || self.root_identity != found {
			return Err(io_error(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the directory does not match this workspace",
			)));
		}
		Self::validate_manifest_in(&canonical, &directory)
	}

	fn validate_manifest_in(
		root: &Path,
		directory: &RootDirectory,
	) -> Result<PathBuf, WorkspaceError> {
		let root = dunce::simplified(root);
		let path = root.join(MANIFEST_FILE);
		let io_error = |source| WorkspaceError::Io {
			path: path.clone(),
			source,
		};
		let mut file = open_manifest(directory, &path).map_err(io_error)?;
		let mut text = String::new();
		file.read_to_string(&mut text).map_err(io_error)?;
		kdl::KdlDocument::parse_v2(&text).map_err(|error| {
			let diagnostic = error.diagnostics.first().map_or_else(
				|| error.to_string(),
				|issue| format!("{issue} (byte {})", issue.span.offset()),
			);
			WorkspaceError::InvalidManifest { path, diagnostic }
		})?;
		Ok(root.to_path_buf())
	}

	/// Returns the sources read through this workspace.
	pub fn sources(&self) -> &SourceSet {
		&self.sources
	}

	/// Returns mutable access to the source set, for host-supplied in-memory edits and overlays.
	///
	/// Absolute file paths inside the workspace participate in path reconciliation on the next
	/// disk read or workspace overlay update. A symlink alias tracks its first verified destination.
	/// Use [`Self::set_overlay`] to resolve a path relative to the project root and report path
	/// errors when setting an overlay.
	pub fn sources_mut(&mut self) -> &mut SourceSet {
		&mut self.sources
	}

	/// Consumes the workspace and returns its sources.
	pub fn into_sources(self) -> SourceSet {
		self.sources
	}

	/// Sets an overlay for `path` using the same path resolution as [`Workspace::read`].
	///
	/// A missing file path can hold a draft. An existing path must resolve to a regular source
	/// file. If the path resolves to a source already in the set (for example,
	/// one previously loaded with [`Workspace::read`]), its id is returned and its disk layer is
	/// preserved underneath the overlay. A later [`Workspace::read`] of the same path returns the
	/// same id and keeps the overlay.
	pub fn set_overlay(
		&mut self,
		path: impl AsRef<Path>,
		text: impl Into<String>,
	) -> Result<SourceId, WorkspaceError> {
		let path = path.as_ref();
		let (canonical, _directory) = self.resolve_canonical(path)?;
		let resolved = dunce::simplified(&canonical).to_path_buf();
		let io_error = |source| WorkspaceError::Io {
			path: resolved.clone(),
			source,
		};
		let metadata = match fs::symlink_metadata(&canonical) {
			Ok(metadata) if metadata.is_file() => Some(metadata),
			Ok(_) => return Err(io_error(non_regular_source())),
			Err(error) if error.kind() == io::ErrorKind::NotFound => None,
			Err(source) => return Err(io_error(source)),
		};
		let parent = DirectoryKey::for_parent(source_parent(&canonical));
		if let Some(id) = self.reconcile_file_paths(path, &canonical, &parent, metadata.as_ref())? {
			self.sources.set_text(id, text);
			return Ok(id);
		}
		let id = self.sources.push_source(Source::new(resolved, text));
		self
			.sources
			.track_file_path(id, parent, None, metadata.is_none());
		Ok(id)
	}

	/// Reads `path` relative to the project root (or an absolute path inside it) into the source set.
	///
	/// The target is resolved to its canonical path before the containment check, which both handles
	/// platform path forms (such as Windows extended-length prefixes) uniformly and rejects a target
	/// that resolves through a symlink to a location outside the project root. The file is then
	/// opened relative to a workspace directory handle that also enforces containment. Paths that
	/// do not exist are classified by canonicalizing their nearest existing ancestor: a missing target
	/// outside the root is [`WorkspaceError::PathEscapes`], while a missing target inside it is
	/// [`WorkspaceError::Io`].
	///
	/// This refreshes the disk layer only. If the parent directory, length, and modification time
	/// are unchanged, the cached disk text is kept and the existing [`SourceId`]
	/// is returned without reading the file. An overlay on the source is preserved and keeps
	/// precedence over the refreshed disk text. If the project directory has been replaced, reopen
	/// the workspace to read from the replacement.
	pub fn read(&mut self, path: impl AsRef<Path>) -> Result<SourceId, WorkspaceError> {
		let path = path.as_ref();
		let (canonical, directory) = self.resolve_canonical(path)?;
		let resolved = dunce::simplified(&canonical).to_path_buf();
		let io_error = |source| WorkspaceError::Io {
			path: resolved.clone(),
			source,
		};
		let mut file =
			confined_file::open_source(&directory, &self.root, &canonical).map_err(io_error)?;
		let metadata = file.metadata().map_err(io_error)?;
		if !metadata.is_file() {
			return Err(io_error(non_regular_source()));
		}
		let stamp = FileStamp::from_metadata(&metadata);
		let parent = DirectoryKey::for_parent(source_parent(&canonical));
		let existing = self.reconcile_file_paths(path, &canonical, &parent, Some(&metadata))?;
		if let Some(id) = existing
			&& let Some(disk) = self
				.sources
				.source(id)
				.and_then(|source| source.disk.as_ref())
			&& disk.stamp == stamp
			&& disk.parent.as_ref() == Some(&parent)
		{
			return Ok(id);
		}
		let mut bytes = Vec::new();
		file.read_to_end(&mut bytes).map_err(io_error)?;
		let text = String::from_utf8(bytes).map_err(|_| WorkspaceError::NotUtf8 {
			path: resolved.clone(),
		})?;
		Ok(
			self
				.sources
				.set_disk(resolved, text, stamp, parent, existing),
		)
	}

	/// Discards an overlay-only source, returning whether it was removed.
	///
	/// This can resolve a [`WorkspaceError::ConflictingSources`] while preserving the ids of the
	/// remaining sources.
	pub fn discard_overlay(&mut self, id: SourceId) -> bool {
		self.sources.discard_overlay(id)
	}

	fn resolve_canonical(&mut self, path: &Path) -> Result<(PathBuf, RootDirectory), WorkspaceError> {
		let (root, directory) = self.verified_root()?;
		self.root = root;
		let io_error = |source| WorkspaceError::Io {
			path: if path.is_absolute() {
				path.to_path_buf()
			} else {
				self.root().join(path)
			},
			source,
		};
		match resolve_path_components(&self.root, path).map_err(io_error)? {
			PathResolution::Complete { path, .. } if path.starts_with(&self.root) => {
				Ok((path, directory))
			}
			PathResolution::Blocked {
				blocker,
				entry,
				source,
				..
			} if blocker.kind != BlockerKind::MissingDirectory
				|| dunce::simplified(source_parent(&entry)).starts_with(self.root()) =>
			{
				Err(io_error(source))
			}
			_ => Err(WorkspaceError::PathEscapes {
				root: self.root.clone(),
				path: path.to_path_buf(),
			}),
		}
	}

	fn verified_root(&self) -> Result<(PathBuf, RootDirectory), WorkspaceError> {
		let io_error = |source| WorkspaceError::Io {
			path: self.root.clone(),
			source,
		};
		let canonical = fs::canonicalize(&self.root).map_err(io_error)?;
		// A spelling change must still reach the original directory through both paths.
		// In particular, a symlink at the old path cannot redirect an open workspace.
		if canonical != self.root
			&& !self.root_identity.is_some_and(|identity| {
				confined_file::open_root(&self.root)
					.and_then(|directory| confined_file::root_identity(&directory))
					.is_ok_and(|found| found == Some(identity))
			}) {
			return Err(WorkspaceError::PathEscapes {
				root: self.root.clone(),
				path: canonical,
			});
		}
		let directory = confined_file::open_root(&canonical).map_err(io_error)?;
		if let Some(identity) = self.root_identity
			&& confined_file::root_identity(&directory).map_err(io_error)? != Some(identity)
		{
			return Err(io_error(io::Error::other(
				"the project directory was replaced. Reopen the workspace to continue",
			)));
		}
		Ok((canonical, directory))
	}

	fn track_pending_file_paths(&mut self, pending: HashSet<SourceId>) {
		for id in pending {
			let Some(source) = self.sources.source(id) else {
				continue;
			};
			let path = source.path().to_path_buf();
			let path = path.as_path();
			let (canonical, links) = match resolve_path_components(&self.root, path) {
				Ok(PathResolution::Complete {
					path: canonical,
					links,
				}) => {
					if !canonical.starts_with(&self.root) {
						if !links.is_empty() {
							self.defer_external_path(id, path, &canonical, links);
						}
						continue;
					}
					(canonical, links)
				}
				Ok(PathResolution::Blocked {
					entry,
					blocker,
					links,
					..
				}) => {
					if entry.starts_with(&self.root) {
						self.defer_pending_path(id, path, &entry, blocker, links);
					} else if !links.is_empty()
						|| path
							.strip_prefix(&blocker.prefix)
							.is_ok_and(|suffix| suffix.components().any(|part| part == Component::ParentDir))
					{
						self.defer_external_path(id, path, &entry, links);
					}
					continue;
				}
				_ => continue,
			};
			let missing = match fs::symlink_metadata(&canonical) {
				Ok(metadata) if metadata.is_file() => false,
				Err(error) if error.kind() == io::ErrorKind::NotFound => true,
				result => {
					let kind = if result.is_ok() {
						BlockerKind::NonRegularDestination
					} else {
						BlockerKind::Unverified
					};
					let blocker = PathBlocker {
						prefix: path.to_path_buf(),
						kind,
					};
					self.defer_pending_path(id, path, &canonical, blocker, links);
					continue;
				}
			};
			let resolved = dunce::simplified(&canonical);
			let uses_symlink = path != resolved
				&& (path_has_symlink(source_parent(path))
					|| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()));
			let uses_windows_alias = cfg!(windows) && filename_keys(path).0 != filename_keys(resolved).0;
			let traverses_parent = path.components().any(|part| part == Component::ParentDir);
			let parent = DirectoryKey::for_parent(source_parent(&canonical));
			if traverses_parent
				&& !uses_symlink
				&& !uses_windows_alias
				&& let Some(old_path) =
					self
						.sources
						.rekey(id, resolved.to_path_buf(), parent.clone(), missing)
			{
				self.sources.edit_paths.insert(old_path, id);
				continue;
			}
			// Index the verified destination so a different alias spelling cannot hide the draft.
			let alias =
				(uses_symlink || uses_windows_alias || traverses_parent).then(|| resolved.to_path_buf());
			self.sources.track_file_path(id, parent, alias, missing);
		}
	}

	fn defer_external_path(
		&mut self,
		id: SourceId,
		path: &Path,
		entry: &Path,
		mut paths: Vec<PathBuf>,
	) {
		let alias_name = (!paths.is_empty()).then(|| path.file_name()).flatten();
		// An outside entry may let the path return inside the workspace once it can be traversed.
		if !paths.iter().any(|path| path == entry) {
			paths.push(entry.to_path_buf());
		}
		let blocker = PathBlocker {
			prefix: path.to_path_buf(),
			kind: BlockerKind::OutsideWorkspace,
		};
		self
			.sources
			.pending_file_paths
			.defer(id, blocker, entry, alias_name, paths);
	}

	fn defer_pending_path(
		&mut self,
		id: SourceId,
		path: &Path,
		entry: &Path,
		blocker: PathBlocker,
		mut watched_paths: Vec<PathBuf>,
	) {
		let target = if blocker.prefix == path {
			fs::read_link(entry).ok()
		} else {
			None
		};
		if (target.is_some() || blocker.kind == BlockerKind::Unverified)
			&& !watched_paths.iter().any(|path| path == entry)
		{
			watched_paths.push(entry.to_path_buf());
		}
		let alias_name = (!watched_paths.is_empty())
			.then(|| path.file_name())
			.flatten();
		let aliases = alias_name
			.into_iter()
			.chain(target.as_deref().and_then(Path::file_name));
		self
			.sources
			.pending_file_paths
			.defer(id, blocker, entry, aliases, watched_paths);
	}

	fn reconcile_file_paths(
		&mut self,
		requested: &Path,
		canonical: &Path,
		parent: &DirectoryKey,
		metadata: Option<&fs::Metadata>,
	) -> Result<Option<SourceId>, WorkspaceError> {
		let root = &self.root;
		let requested = root.join(requested);
		let pending = self.sources.pending_file_paths.take_ready(
			&requested,
			canonical,
			root,
			|blocker| blocker.is_ready(root),
			directory_stamp::directory_stamp,
			|entry| fs::symlink_metadata(entry),
		);
		self.track_pending_file_paths(pending);
		self.reconcile_indexed_file_paths(canonical, parent, metadata)
	}

	fn reconcile_indexed_file_paths(
		&mut self,
		canonical: &Path,
		parent: &DirectoryKey,
		metadata: Option<&fs::Metadata>,
	) -> Result<Option<SourceId>, WorkspaceError> {
		let (Some(target_parent), Some(target_name)) = (canonical.parent(), canonical.file_name())
		else {
			return Ok(None);
		};

		let simplified = dunce::simplified(canonical);
		let mut exact = self.sources.by_path.get(simplified).copied();
		if let Some(id) = exact
			&& let Some(index) = self.sources.indexed_paths.get(&id)
			&& let Some(bound_path) = &index.canonical_alias
		{
			// The old spelling now resolves to itself. Free the key for the new file.
			if let Some(&other) = self.sources.by_path.get(bound_path) {
				return Err(self.conflicting_overlays(bound_path, &[id, other]));
			}
			self
				.sources
				.rekey(id, bound_path.clone(), index.parent.clone(), false)
				.expect("the alias still names a live source and its destination is free");
			exact = None;
		}
		let mut matches = exact.into_iter().collect::<Vec<_>>();
		for id in self
			.sources
			.file_path_candidates(parent, target_parent, target_name)
		{
			if Some(id) == exact {
				continue;
			}
			let Some(source) = self.sources.source(id) else {
				continue;
			};
			let candidate_path = self
				.sources
				.indexed_paths
				.get(&id)
				.and_then(|index| index.canonical_alias.as_deref())
				.unwrap_or_else(|| source.path());
			let candidate_parent = source_parent(candidate_path);
			let parent_matches = candidate_parent == dunce::simplified(target_parent)
				|| fs::canonicalize(candidate_parent).is_ok_and(|parent| parent == target_parent)
				|| (matches!(parent, DirectoryKey::Filesystem(_))
					&& DirectoryKey::for_parent(candidate_parent) == *parent);
			if !parent_matches || path_has_symlink(candidate_parent) {
				continue;
			}
			let same_source = match (metadata, fs::symlink_metadata(candidate_path)) {
				(Some(metadata), Ok(candidate_metadata)) if candidate_metadata.is_file() => {
					fs::canonicalize(candidate_path).is_ok_and(|source| source == canonical)
						|| file_identity::same_file_entry(target_parent, &candidate_metadata, metadata)
				}
				(None, Err(error)) if error.kind() == io::ErrorKind::NotFound => {
					// The verified parent identifies the directory. Missing names must match exactly.
					candidate_path.file_name() == Some(target_name)
				}
				_ => false,
			};
			if same_source {
				matches.push(id);
			}
		}

		match matches.as_slice() {
			[] => Ok(None),
			[id] => {
				let alias = self
					.sources
					.indexed_paths
					.get(id)
					.is_some_and(|index| index.canonical_alias.is_some());
				if alias || exact == Some(*id) {
					let bound_path = alias.then(|| simplified.to_path_buf());
					self
						.sources
						.track_file_path(*id, parent.clone(), bound_path, metadata.is_none());
				} else if let Some(old_path) = self.sources.rekey(
					*id,
					simplified.to_path_buf(),
					parent.clone(),
					metadata.is_none(),
				) {
					self.sources.edit_paths.insert(old_path, *id);
				} else {
					return Err(self.conflicting_overlays(canonical, &matches));
				}
				Ok(Some(*id))
			}
			_ => Err(self.conflicting_overlays(canonical, &matches)),
		}
	}

	fn conflicting_overlays(&self, canonical: &Path, ids: &[SourceId]) -> WorkspaceError {
		let sources = ids
			.iter()
			.filter_map(|id| {
				self
					.sources
					.source(*id)
					.map(|source| source.path().to_path_buf())
			})
			.collect();
		WorkspaceError::ConflictingSources {
			path: canonical.to_path_buf(),
			sources,
		}
	}
}

fn non_regular_source() -> io::Error {
	io::Error::new(
		io::ErrorKind::InvalidInput,
		"expected a regular source file",
	)
}

fn has_manifest_entry(root: &Path) -> Result<bool, WorkspaceError> {
	let path = root.join(MANIFEST_FILE);
	match fs::symlink_metadata(&path) {
		Ok(_) => Ok(true),
		// Discovery can start at a file, which cannot contain a marker entry.
		Err(error)
			if matches!(
				error.kind(),
				io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
			) =>
		{
			Ok(false)
		}
		Err(source) => Err(WorkspaceError::Io { path, source }),
	}
}

fn open_manifest(_directory: &RootDirectory, path: &Path) -> io::Result<fs::File> {
	let non_regular = || {
		io::Error::new(
			io::ErrorKind::InvalidInput,
			"expected a regular workspace manifest",
		)
	};
	#[cfg(unix)]
	let file = {
		use rustix::fs::{openat, statat, AtFlags, FileType, Mode, OFlags};

		let name = path
			.file_name()
			.expect("a workspace manifest has a filename");
		let metadata = statat(_directory, name, AtFlags::empty())?;
		if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
			return Err(non_regular());
		}
		// Follow a manifest symlink, including one to an external file. Nonblocking
		// access protects against a special file substituted after the metadata check.
		fs::File::from(openat(
			_directory,
			name,
			OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
			Mode::empty(),
		)?)
	};
	#[cfg(not(unix))]
	let file = {
		// The caller holds the verified directory open while accessing its manifest.
		if !fs::metadata(path)?.is_file() {
			return Err(non_regular());
		}
		fs::File::open(path)?
	};
	if !file.metadata()?.is_file() {
		return Err(non_regular());
	}
	Ok(file)
}

enum PathResolution {
	Complete {
		path: PathBuf,
		links: Vec<PathBuf>,
	},
	Blocked {
		entry: PathBuf,
		blocker: PathBlocker,
		links: Vec<PathBuf>,
		source: io::Error,
	},
}

/// Resolves path components in filesystem order, following symlinks before a following `..`.
/// A final missing component is permitted, but traversing through a missing component is rejected.
/// Existing components followed by more path are required to be directories, and original path
/// syntax that names a directory requires the final target to be one.
fn resolve_path_components(base: &Path, path: &Path) -> io::Result<PathResolution> {
	let requires_directory = requires_directory(path);
	let mut current = if path.is_absolute() {
		PathBuf::new()
	} else {
		base.to_path_buf()
	};
	let blocked = |kind, entry, count, links, source| PathResolution::Blocked {
		entry,
		blocker: PathBlocker {
			kind,
			prefix: path.components().take(count).collect(),
		},
		links,
		source,
	};
	let mut links = Vec::new();
	let mut must_be_directory = false;
	let mut components = path.components().enumerate().peekable();
	while let Some((index, component)) = components.next() {
		if must_be_directory {
			match fs::metadata(&current) {
				Ok(metadata) if metadata.is_dir() => {}
				Ok(_) => {
					return Ok(blocked(
						BlockerKind::NonDirectory,
						current,
						index,
						links,
						io::Error::new(
							io::ErrorKind::NotADirectory,
							"path component is not a directory",
						),
					))
				}
				Err(source) => {
					return Ok(blocked(
						BlockerKind::Unverified,
						current,
						index,
						links,
						source,
					))
				}
			}
		}
		match component {
			Component::Prefix(_) | Component::RootDir => {
				current.push(component.as_os_str());
				must_be_directory = false;
			}
			Component::CurDir => {}
			Component::ParentDir => {
				current.pop();
				must_be_directory = false;
			}
			Component::Normal(part) => {
				let candidate = current.join(part);
				let can_track_link = !base.as_os_str().is_empty();
				match canonicalize_entry(&candidate) {
					Ok(EntryResolution::Existing(canonical)) => {
						if can_track_link
							&& canonical != candidate
							&& fs::symlink_metadata(&candidate)
								.is_ok_and(|metadata| metadata.file_type().is_symlink())
						{
							links.push(candidate.clone());
						}
						current = canonical;
						must_be_directory = true;
					}
					Ok(EntryResolution::Dangling(source)) => {
						if can_track_link {
							links.push(candidate.clone());
						}
						return Ok(blocked(
							BlockerKind::DanglingLink,
							candidate,
							index + 1,
							links,
							source,
						));
					}
					Ok(EntryResolution::Missing) => {
						if components.peek().is_some() {
							return Ok(blocked(
								BlockerKind::MissingDirectory,
								candidate,
								index + 1,
								links,
								io::Error::new(
									io::ErrorKind::NotFound,
									"path traverses a missing directory",
								),
							));
						}
						if requires_directory {
							return Ok(blocked(
								BlockerKind::MissingDirectory,
								candidate,
								index + 1,
								links,
								io::Error::new(
									io::ErrorKind::NotADirectory,
									"path does not name a directory",
								),
							));
						}
						must_be_directory = false;
						current = candidate;
					}
					Err(source) => {
						if can_track_link
							&& fs::symlink_metadata(&candidate)
								.is_ok_and(|metadata| metadata.file_type().is_symlink())
						{
							links.push(candidate.clone());
						}
						return Ok(blocked(
							BlockerKind::Unverified,
							candidate,
							index + 1,
							links,
							source,
						));
					}
				}
			}
		}
	}
	if requires_directory && !current.is_dir() {
		return Err(io::Error::new(
			io::ErrorKind::NotADirectory,
			"path does not name a directory",
		));
	}
	Ok(PathResolution::Complete {
		path: current,
		links,
	})
}

/// Returns whether the original path syntax requires its final target to resolve to a directory,
/// such as a trailing separator or a trailing `.` segment.
fn requires_directory(path: &Path) -> bool {
	fn is_separator(byte: u8) -> bool {
		byte == b'/' || (cfg!(windows) && byte == b'\\')
	}

	let bytes = path.as_os_str().as_encoded_bytes();
	let mut end = bytes.len();
	let mut trailing_separator = false;
	while end > 0 && is_separator(bytes[end - 1]) {
		end -= 1;
		trailing_separator = true;
	}
	if trailing_separator {
		return true;
	}
	let start = bytes[..end]
		.iter()
		.rposition(|byte| is_separator(*byte))
		.map_or(0, |index| index + 1);
	&bytes[start..end] == b"."
}

fn path_has_symlink(path: &Path) -> bool {
	for ancestor in path.ancestors() {
		match fs::symlink_metadata(ancestor) {
			Ok(metadata) if metadata.file_type().is_symlink() => return true,
			Ok(_) => {}
			Err(_) => return true,
		}
	}
	false
}

enum EntryResolution {
	Existing(PathBuf),
	Missing,
	Dangling(io::Error),
}

fn canonicalize_entry(path: &Path) -> io::Result<EntryResolution> {
	match fs::canonicalize(path) {
		Ok(canonical) => Ok(EntryResolution::Existing(canonical)),
		Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(path) {
			Ok(metadata) if metadata.file_type().is_symlink() => Ok(EntryResolution::Dangling(error)),
			Ok(_) => Err(error),
			Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => {
				Ok(EntryResolution::Missing)
			}
			Err(metadata_error) => Err(metadata_error),
		},
		Err(error) => Err(error),
	}
}

/// Errors from opening a workspace or reading a source.
#[derive(Debug, Error)]
pub enum WorkspaceError {
	/// The current directory could not be determined while resolving a relative start path.
	#[error("could not determine the current directory")]
	CurrentDir(#[source] io::Error),
	/// No directory containing `mandrel.kdl` was found at or above the start path.
	#[error("no project containing {MANIFEST_FILE} found from {start} or any ancestor")]
	ProjectNotFound {
		/// The path the search started from.
		start: PathBuf,
	},
	/// The chosen project root has no `mandrel.kdl`.
	#[error("project root {root} does not contain {MANIFEST_FILE}")]
	MissingManifest {
		/// The directory that was opened as a project root.
		root: PathBuf,
	},
	/// The manifest contains invalid KDL.
	#[error("invalid KDL in {path}: {diagnostic}")]
	InvalidManifest {
		/// Path of the manifest that failed to parse.
		path: PathBuf,
		/// Parser diagnostic indicating the issue and its position.
		diagnostic: String,
	},
	/// A requested path resolves to a location outside the project root.
	#[error("path {path} escapes the project root {root}")]
	PathEscapes {
		/// The canonical project root.
		root: PathBuf,
		/// The path as requested by the caller.
		path: PathBuf,
	},
	/// Multiple sources resolve to one file.
	#[error("multiple sources resolve to {path}: {sources:?}")]
	ConflictingSources {
		/// The canonical file path.
		path: PathBuf,
		/// The source paths that claim the same file.
		sources: Vec<PathBuf>,
	},
	/// A filesystem operation failed.
	#[error("failed to access {path}")]
	Io {
		/// The path being accessed.
		path: PathBuf,
		/// The underlying I/O error.
		#[source]
		source: io::Error,
	},
	/// A source file was not valid UTF-8.
	#[error("{path} is not valid UTF-8")]
	NotUtf8 {
		/// The path of the non-UTF-8 file.
		path: PathBuf,
	},
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(unix)]
	#[test]
	fn a_workspace_clone_pins_a_deleted_root() {
		let temp = tempfile::tempdir().unwrap();
		let root = temp.path().join("project");
		fs::create_dir(&root).unwrap();
		fs::write(root.join(MANIFEST_FILE), "").unwrap();
		fs::write(root.join("main.mndrl"), "original source").unwrap();
		let mut workspace = Workspace::open(&root).unwrap();
		let id = workspace
			.set_overlay("main.mndrl", "unsaved draft")
			.unwrap();
		let identity = workspace.root_identity.unwrap();
		let mut cloned = workspace.clone();
		drop(workspace);

		fs::remove_dir_all(&root).unwrap();
		fs::create_dir(&root).unwrap();
		fs::write(root.join(MANIFEST_FILE), "").unwrap();
		fs::write(root.join("main.mndrl"), "replacement source").unwrap();
		let replacement = Workspace::open(&root).unwrap();
		assert_ne!(replacement.root_identity.unwrap(), identity);
		assert_eq!(
			confined_file::root_identity(&cloned._root_handle).unwrap(),
			Some(identity)
		);
		for error in [
			cloned.read("main.mndrl").unwrap_err(),
			cloned.set_overlay("main.mndrl", "edit").unwrap_err(),
			cloned.validate_manifest().unwrap_err(),
		] {
			assert!(
				matches!(&error, WorkspaceError::Io { source, .. }
				if source.to_string().contains("the project directory was replaced")),
				"{error:?}"
			);
		}
		assert_eq!(cloned.sources().source(id).unwrap().text(), "unsaved draft");
	}

	#[test]
	fn source_removal_and_new_primary_paths_release_retained_edit_keys() {
		let mut sources = SourceSet::new();
		let parent = DirectoryKey::path(Path::new("/root"));
		let original = PathBuf::from("/root/main.mndrl");
		let renamed = PathBuf::from("/root/Main.mndrl");
		let latest = PathBuf::from("/root/MAIN.mndrl");
		let first = sources.insert(&original, "first draft");
		for path in [&renamed, &latest] {
			let old = sources
				.rekey(first, path.clone(), parent.clone(), true)
				.unwrap();
			sources.edit_paths.insert(old, first);
		}
		assert_eq!(sources.id_by_path(&original), Some(first));
		let replacement = sources.push_source(Source::new(original.clone(), "different draft"));
		assert_eq!(sources.id_by_path(&original), Some(replacement));
		assert!(sources.discard_overlay(replacement));
		assert_eq!(sources.id_by_path(&original), None);
		assert_eq!(sources.id_by_path(&renamed), Some(first));
		assert!(sources.discard_overlay(first));
		assert_eq!(sources.id_by_path(&renamed), None);
		assert_eq!(sources.id_by_path(&latest), None);
	}

	#[test]
	fn candidate_lookup_uses_the_verified_alias_filename() {
		let mut sources = SourceSet::new();
		let directory = Path::new("/root");
		let parent = DirectoryKey::path(directory);
		let alias = directory.join("LONGFI~1.MND");
		let id = sources.insert(&alias, "draft");
		sources.track_file_path(
			id,
			parent.clone(),
			Some(directory.join("LongFileName.mndrl")),
			false,
		);
		let candidates =
			sources.file_path_candidates(&parent, directory, OsStr::new("LongFileName.mndrl"));
		assert_eq!(candidates, HashSet::from([id]));
		assert_eq!(sources.id_by_path(alias), Some(id));
		assert!(sources.discard_overlay(id));
		assert!(sources
			.file_path_candidates(&parent, directory, OsStr::new("LongFileName.mndrl"))
			.is_empty());
	}

	#[test]
	fn candidate_lookup_filters_ascii_targets_and_widens_unicode_targets() {
		let mut sources = SourceSet::new();
		let path = Path::new("/root");
		let parent = DirectoryKey::path(path);
		let mut track = |path: &Path, parent: DirectoryKey| {
			let id = sources.insert(path, "");
			sources.track_file_path(id, parent, None, false);
			id
		};
		let matching = track(&path.join("Draft.mndrl"), parent.clone());
		let unrelated = track(&path.join("other.mndrl"), parent.clone());
		let non_ascii = track(&path.join("Ä.mndrl"), parent.clone());
		let other_dir = Path::new("/other");
		let sibling = track(
			&other_dir.join("Draft.mndrl"),
			DirectoryKey::path(other_dir),
		);
		let candidates = sources.file_path_candidates(&parent, path, OsStr::new("draft.mndrl"));
		assert!(candidates.contains(&matching));
		assert!(!candidates.contains(&unrelated));
		assert!(candidates.contains(&non_ascii));
		assert!(!candidates.contains(&sibling));
		let candidates = sources.file_path_candidates(&parent, path, OsStr::new("ſcript.mndrl"));
		assert!(candidates.contains(&matching));
		assert!(candidates.contains(&unrelated));
		assert!(candidates.contains(&non_ascii));
		assert!(!candidates.contains(&sibling));
	}
}
