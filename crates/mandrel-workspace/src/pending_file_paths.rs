use std::{
	collections::{HashMap, HashSet},
	ffi::OsStr,
	fs, io,
	path::{Component, Path, PathBuf},
};

use crate::directory_key::DirectoryKey;
use crate::directory_stamp::DirectoryStamp;
use crate::directory_watch::DirectoryWatch;
use crate::path_blocker::{BlockerKind, PathBlocker};
use crate::retry_key::{indexed_names, lookup_names, RetryKey};
use crate::{resolve_path_components, source_parent, PathResolution, SourceId};

#[derive(Clone, Debug, Default)]
pub(super) struct PendingFilePaths {
	fresh: HashSet<SourceId>,
	blocked: HashMap<PathBlocker, HashSet<SourceId>>,
	blockers: HashMap<SourceId, DeferredDraft>,
	routes: HashMap<RetryKey, HashSet<SourceId>>,
	paths: HashMap<PathBuf, DeferredPath>,
	watched_entries: HashMap<PathBuf, WatchedEntry>,
	directories: HashMap<PathBuf, DirectoryWatch>,
	unbatched_paths: HashSet<PathBuf>,
}

#[derive(Clone, Debug)]
struct DeferredDraft {
	blocker: PathBlocker,
	keys: Vec<RetryKey>,
	paths: Vec<PathBuf>,
	watched_entry: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
struct WatchedEntry {
	missing: HashSet<SourceId>,
	non_directory: HashSet<SourceId>,
	non_regular_destination: HashSet<SourceId>,
}

#[derive(Clone, Debug)]
struct DeferredPath {
	observation: PathObservation,
	directories: Option<HashSet<PathBuf>>,
	drafts: HashSet<SourceId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PathObservation {
	file_type: Result<fs::FileType, io::ErrorKind>,
	target: Option<PathBuf>,
	resolved: Result<PathBuf, io::ErrorKind>,
}

impl PendingFilePaths {
	pub(super) fn insert(&mut self, id: SourceId) {
		self.fresh.insert(id);
	}

	pub(super) fn defer<'a>(
		&mut self,
		id: SourceId,
		blocker: PathBlocker,
		entry: &Path,
		aliases: impl IntoIterator<Item = &'a OsStr>,
		paths: Vec<PathBuf>,
	) {
		let mut keys = vec![RetryKey::Spelling(
			dunce::simplified(&blocker.prefix).to_path_buf(),
		)];
		// External entries can trigger retries but cannot be canonical lookup keys.
		if blocker.kind != BlockerKind::OutsideWorkspace
			&& let (Some(parent), Some(name)) = (entry.parent(), entry.file_name())
		{
			for key in DirectoryKey::for_parent(parent).with_path(parent) {
				keys.extend(indexed_names(name).map(|name| RetryKey::Entry(key.clone(), name)));
			}
		}
		// Keep the name fallback when we may not be able to identify every directory to watch.
		if matches!(
			blocker.kind,
			BlockerKind::OutsideWorkspace | BlockerKind::Unverified
		) {
			keys.extend(
				aliases
					.into_iter()
					.flat_map(indexed_names)
					.map(RetryKey::Alias),
			);
		}
		self.remove(id);
		for key in &keys {
			self.routes.entry(key.clone()).or_default().insert(id);
		}
		for path in &paths {
			self
				.paths
				.entry(path.clone())
				.or_insert_with(|| {
					let observation = observe_path(path);
					let directories = path_directories(path, &observation);
					if let Some(directories) = &directories {
						for directory in directories {
							let watch = self.directories.entry(directory.clone()).or_default();
							watch.paths.insert(path.clone());
							watch.invalidate();
						}
					} else {
						self.unbatched_paths.insert(path.clone());
					}
					DeferredPath {
						observation,
						directories,
						drafts: HashSet::new(),
					}
				})
				.drafts
				.insert(id);
		}
		let watched_entry = matches!(
			blocker.kind,
			BlockerKind::MissingDirectory
				| BlockerKind::NonDirectory
				| BlockerKind::NonRegularDestination
		)
		.then(|| entry.to_path_buf());
		if let Some(path) = &watched_entry {
			let directory = dunce::simplified(source_parent(path));
			let watch = self.directories.entry(directory.to_path_buf()).or_default();
			if watch.entries.insert(path.clone()) {
				watch.invalidate();
			}
			let drafts = self.watched_entries.entry(path.clone()).or_default();
			if blocker.kind == BlockerKind::MissingDirectory {
				drafts.missing.insert(id);
			} else if blocker.kind == BlockerKind::NonDirectory {
				drafts.non_directory.insert(id);
			} else {
				drafts.non_regular_destination.insert(id);
			}
		}
		self.blocked.entry(blocker.clone()).or_default().insert(id);
		self.blockers.insert(
			id,
			DeferredDraft {
				blocker,
				keys,
				paths,
				watched_entry,
			},
		);
	}

	pub(super) fn remove(&mut self, id: SourceId) {
		self.fresh.remove(&id);
		if let Some(draft) = self.blockers.remove(&id) {
			remove_member(&mut self.blocked, &draft.blocker, id);
			for key in draft.keys {
				remove_member(&mut self.routes, &key, id);
			}
			for path in draft.paths {
				if let Some(watched) = self.paths.get_mut(&path) {
					watched.drafts.remove(&id);
					if watched.drafts.is_empty() {
						if let Some(directories) = &watched.directories {
							for directory in directories {
								remove_watch(&mut self.directories, directory, &path, |watch| {
									&mut watch.paths
								});
							}
						} else {
							self.unbatched_paths.remove(&path);
						}
						self.paths.remove(&path);
					}
				}
			}
			if let Some(path) = draft.watched_entry
				&& let Some(drafts) = self.watched_entries.get_mut(&path)
			{
				drafts.missing.remove(&id);
				drafts.non_directory.remove(&id);
				drafts.non_regular_destination.remove(&id);
				if drafts.missing.is_empty()
					&& drafts.non_directory.is_empty()
					&& drafts.non_regular_destination.is_empty()
				{
					let directory = dunce::simplified(source_parent(&path));
					remove_watch(&mut self.directories, directory, &path, |watch| {
						&mut watch.entries
					});
					self.watched_entries.remove(&path);
				}
			}
		}
	}

	fn take_changed(
		&mut self,
		mut directory_stamp: impl FnMut(&Path) -> Option<DirectoryStamp>,
		mut entry_metadata: impl FnMut(&Path) -> io::Result<fs::Metadata>,
	) -> HashSet<SourceId> {
		let mut entries = HashSet::new();
		let mut paths = self.unbatched_paths.iter().collect::<HashSet<_>>();
		for (directory, watch) in &mut self.directories {
			if watch.needs_check(directory_stamp(directory)) {
				entries.extend(&watch.entries);
				paths.extend(&watch.paths);
			}
		}
		let mut changed = HashSet::new();
		for path in paths {
			let watched = &self.paths[path];
			let observation = observe_path(path);
			if observation != watched.observation
				|| (watched.directories.is_some()
					&& path_directories(path, &observation) != watched.directories)
			{
				changed.extend(&watched.drafts);
			}
		}
		// A blocked entry can become a symlink whose destination is absent from the retry index.
		for entry in entries {
			let drafts = &self.watched_entries[entry];
			match entry_metadata(entry) {
				Ok(metadata) => {
					let is_symlink = metadata.file_type().is_symlink();
					changed.extend(&drafts.missing);
					if metadata.is_dir() || is_symlink {
						changed.extend(&drafts.non_directory);
					}
					if metadata.is_file() || is_symlink {
						changed.extend(&drafts.non_regular_destination);
					}
				}
				Err(error) if error.kind() == io::ErrorKind::NotFound => {
					// A missing destination stays pending through the gap in a replacement.
					changed.extend(&drafts.non_directory);
				}
				Err(_) => {}
			}
		}
		for &id in &changed {
			self.remove(id);
		}
		changed
	}

	pub(super) fn take_ready(
		&mut self,
		requested: &Path,
		canonical: &Path,
		root: &Path,
		mut is_ready: impl FnMut(&PathBlocker) -> bool,
		directory_stamp: impl FnMut(&Path) -> Option<DirectoryStamp>,
		entry_metadata: impl FnMut(&Path) -> io::Result<fs::Metadata>,
	) -> HashSet<SourceId> {
		let mut ready = std::mem::take(&mut self.fresh);
		ready.extend(self.take_changed(directory_stamp, entry_metadata));
		if self.blocked.is_empty() {
			return ready;
		}
		let mut candidates = HashSet::new();
		let mut collect = |key| {
			if let Some(ids) = self.routes.get(&key) {
				candidates.extend(ids.iter().map(|id| &self.blockers[id].blocker));
			}
		};
		for prefix in dunce::simplified(requested).ancestors() {
			collect(RetryKey::Spelling(prefix.to_path_buf()));
		}
		for entry in canonical.ancestors().take_while(|entry| *entry != root) {
			if let (Some(parent), Some(name)) = (entry.parent(), entry.file_name()) {
				let parent_key = DirectoryKey::for_parent(parent);
				let fallback = DirectoryKey::path(parent);
				for name in lookup_names(name) {
					collect(RetryKey::Entry(parent_key.clone(), name.clone()));
					if parent_key != fallback {
						collect(RetryKey::Entry(fallback.clone(), name));
					}
				}
			}
		}
		if let Some(name) = canonical.file_name() {
			for name in lookup_names(name) {
				collect(RetryKey::Alias(name));
			}
		}
		let unblocked = candidates
			.into_iter()
			.filter(|blocker| is_ready(blocker))
			.cloned()
			.collect::<Vec<_>>();
		for blocker in unblocked {
			let Some(ids) = self.blocked.remove(&blocker) else {
				continue;
			};
			for id in ids {
				self.remove(id);
				ready.insert(id);
			}
		}
		ready
	}
}

fn observe_path(path: &Path) -> PathObservation {
	let file_type = fs::symlink_metadata(path)
		.map(|metadata| metadata.file_type())
		.map_err(|error| error.kind());
	let target = if file_type
		.as_ref()
		.is_ok_and(|file_type| file_type.is_symlink())
	{
		fs::read_link(path).ok()
	} else {
		None
	};
	PathObservation {
		file_type,
		target,
		resolved: fs::canonicalize(path).map_err(|error| error.kind()),
	}
}

fn path_directories(path: &Path, observation: &PathObservation) -> Option<HashSet<PathBuf>> {
	let parent = source_parent(path);
	let target = match (&observation.target, &observation.file_type) {
		(Some(target), _) => parent.join(target),
		(None, Ok(file_type)) if !file_type.is_symlink() => path.to_path_buf(),
		(None, Err(io::ErrorKind::NotFound)) => path.to_path_buf(),
		_ => return None,
	};
	if target.components().any(|part| part == Component::ParentDir) {
		return None;
	}
	let same_spelling =
		|left: &Path, right: &Path| dunce::simplified(left) == dunce::simplified(right);
	let target_parent = match &observation.resolved {
		Ok(resolved) if same_spelling(&target, resolved) => source_parent(resolved).to_path_buf(),
		Err(io::ErrorKind::NotFound) => match resolve_path_components(Path::new(""), &target).ok()? {
			PathResolution::Complete { path, .. } if same_spelling(&target, &path) => {
				source_parent(&path).to_path_buf()
			}
			PathResolution::Blocked { entry, blocker, .. }
				if blocker.kind == BlockerKind::MissingDirectory
					&& same_spelling(&entry, &blocker.prefix) =>
			{
				source_parent(&entry).to_path_buf()
			}
			_ => return None,
		},
		// A chained or unverified target still needs an exact observation.
		_ => return None,
	};
	// Ancestors matter when a target's containing directory is itself moved or replaced.
	Some(
		parent
			.ancestors()
			.chain(target_parent.ancestors())
			.filter(|directory| directory.is_absolute())
			.map(|directory| dunce::simplified(directory).to_path_buf())
			.collect(),
	)
}

fn remove_watch(
	watches: &mut HashMap<PathBuf, DirectoryWatch>,
	directory: &Path,
	path: &Path,
	members: impl FnOnce(&mut DirectoryWatch) -> &mut HashSet<PathBuf>,
) {
	if let Some(watch) = watches.get_mut(directory) {
		members(watch).remove(path);
		if watch.entries.is_empty() && watch.paths.is_empty() {
			watches.remove(directory);
		}
	}
}

fn remove_member<K: Eq + std::hash::Hash>(
	buckets: &mut HashMap<K, HashSet<SourceId>>,
	key: &K,
	id: SourceId,
) {
	if let Some(ids) = buckets.get_mut(key) {
		ids.remove(&id);
		if ids.is_empty() {
			buckets.remove(key);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::fs;

	use crate::{Workspace, MANIFEST_FILE};

	use crate::directory_stamp::directory_stamp;
	use crate::path_blocker::BlockerKind;

	#[test]
	fn deferred_drafts_share_one_probe_for_a_blocked_parent() {
		let temp = tempfile::tempdir().unwrap();
		fs::write(temp.path().join(MANIFEST_FILE), "").unwrap();
		fs::write(temp.path().join("main.mndrl"), "on disk").unwrap();
		let mut workspace = Workspace::open(temp.path()).unwrap();
		let parent = workspace.root().join("generated");
		fs::write(&parent, "not a directory").unwrap();
		for index in 0..1_000 {
			workspace
				.sources_mut()
				.insert(parent.join(format!("draft-{index}.mndrl")), "draft");
		}
		let cached = workspace.read("main.mndrl").unwrap();
		let root = workspace.root.clone();
		let path = root.join("main.mndrl");
		let saved = parent.join("draft-1.mndrl");
		let pending = &mut workspace.sources.pending_file_paths;
		assert_eq!(pending.blockers.len(), 1_000);
		let mut entry_probes = 0;
		let ready = pending.take_ready(
			&path,
			&path,
			&root,
			|_| panic!("an unrelated read must not resolve a blocked path"),
			directory_stamp,
			|entry| {
				entry_probes += 1;
				assert_eq!(dunce::simplified(entry), parent);
				fs::symlink_metadata(entry)
			},
		);
		assert_eq!(entry_probes, 1);
		assert!(ready.is_empty());

		fs::remove_file(&parent).unwrap();
		assert_eq!(workspace.read(&path).unwrap(), cached);
		let pending = &mut workspace.sources.pending_file_paths;
		let mut blocker_probes = 0;
		let mut entry_probes = 0;
		let ready = pending.take_ready(
			&saved,
			&saved,
			&root,
			|blocker| {
				blocker_probes += 1;
				assert_eq!(blocker.kind, BlockerKind::MissingDirectory);
				blocker.is_ready(&root)
			},
			directory_stamp,
			|entry| {
				entry_probes += 1;
				assert_eq!(dunce::simplified(entry), parent);
				fs::symlink_metadata(entry)
			},
		);
		assert_eq!(blocker_probes, 1);
		assert_eq!(entry_probes, 1);
		assert!(ready.is_empty());
		assert_eq!(workspace.read(path).unwrap(), cached);

		fs::create_dir(&parent).unwrap();
		let draft = workspace.sources().id_by_path(&saved).unwrap();
		fs::write(&saved, "saved").unwrap();
		assert_eq!(workspace.read(saved).unwrap(), draft);
		assert_eq!(workspace.sources().source(draft).unwrap().text(), "draft");
		assert!(workspace
			.sources
			.pending_file_paths
			.watched_entries
			.is_empty());
	}

	#[test]
	fn unrelated_cached_reads_skip_distinct_blockers_with_the_same_filename() {
		let temp = tempfile::tempdir().unwrap();
		fs::write(temp.path().join(MANIFEST_FILE), "").unwrap();
		fs::write(temp.path().join("main.mndrl"), "on disk").unwrap();
		let mut workspace = Workspace::open(temp.path()).unwrap();
		let root = workspace.root.clone();
		for index in 0..1_000 {
			workspace
				.sources_mut()
				.insert(root.join(format!("missing-{index}/main.mndrl")), "draft");
		}
		let id = workspace.read("main.mndrl").unwrap();
		let cached = root.join("main.mndrl");
		assert_eq!(workspace.read(&cached).unwrap(), id);
		assert_eq!(workspace.sources.pending_file_paths.blocked.len(), 1_000);
		for _ in 0..100 {
			let mut directory_checks = 0;
			let ready = workspace.sources.pending_file_paths.take_ready(
				&cached,
				&cached,
				&root,
				|_| panic!("an unrelated read must not resolve a blocked path"),
				|directory| {
					directory_checks += 1;
					assert_eq!(directory, dunce::simplified(&root));
					directory_stamp(directory)
				},
				|_| panic!("an unchanged directory must not trigger entry probes"),
			);
			assert_eq!(directory_checks, 1);
			assert!(ready.is_empty());
			assert_eq!(workspace.read(&cached).unwrap(), id);
		}
		let folder = root.join("missing-1");
		let saved = folder.join("main.mndrl");
		let draft = workspace.sources().id_by_path(&saved).unwrap();
		fs::create_dir(&folder).unwrap();
		fs::write(&saved, "saved").unwrap();
		assert_eq!(workspace.read(&saved).unwrap(), draft);
		assert_eq!(workspace.sources().source(draft).unwrap().text(), "draft");
		assert_eq!(workspace.sources.pending_file_paths.blocked.len(), 999);
		assert_eq!(
			workspace.sources.pending_file_paths.watched_entries.len(),
			999
		);
	}
}
