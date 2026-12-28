//! Integration tests for source sets and workspace loading.

use std::fs;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;

use excess_workspace::{FileStamp, SourceSet, Span, Workspace, WorkspaceError};

fn assert_io_kind(error: WorkspaceError, kind: std::io::ErrorKind) {
	assert!(
		matches!(&error, WorkspaceError::Io { source, .. } if source.kind() == kind),
		"{error:?}"
	);
}

#[test]
fn inserting_a_path_twice_keeps_its_id_and_replaces_the_text() {
	let mut sources = SourceSet::new();
	let first = sources.insert("main.xs", "let x = 1;");
	let other = sources.insert("lib.xs", "let y = 2;");
	assert_ne!(first, other);

	let replaced = sources.insert("main.xs", "let x = 3;");
	assert_eq!(replaced, first);
	assert_eq!(sources.len(), 2);

	let source = sources.source(first).expect("source exists");
	assert_eq!(source.text(), "let x = 3;");
	assert_eq!(source.stamp(), None);
	assert_eq!(sources.id_by_path("main.xs"), Some(first));
	assert_eq!(
		sources.source_by_path("main.xs").map(|(id, _)| id),
		Some(first)
	);
}

#[test]
fn set_text_edits_in_place_and_rejects_unknown_ids() {
	let mut sources: SourceSet = [("a.xs", "one"), ("b.xs", "two")].into_iter().collect();
	let id = sources.id_by_path("a.xs").unwrap();
	assert!(sources.set_text(id, "three"));
	assert_eq!(sources.source(id).unwrap().text(), "three");

	// An id from a larger set cannot name a source in this two-source set.
	let mut larger = SourceSet::new();
	for index in 0..100 {
		larger.insert(format!("f{index}.xs"), "");
	}
	let unknown = larger.iter().last().unwrap().0;
	assert!(!sources.set_text(unknown, "nope"));
}

#[test]
fn slices_are_half_open_byte_ranges() {
	let source = excess_workspace::Source::new("main.xs", "hello world");
	assert_eq!(source.slice(Span::new(0, 5)), Some("hello"));
	assert_eq!(source.slice(Span::new(6, 11)), Some("world"));
	assert_eq!(source.slice(Span::new(11, 11)), Some(""));
	assert_eq!(source.slice(Span::new(0, 12)), None);
	assert_eq!(source.slice(Span::new(6, 1)), None);

	let span = Span::new(2, 7);
	assert_eq!(span.len(), 5);
	assert!(!span.is_empty());
	assert!(span.contains(2));
	assert!(span.contains(6));
	assert!(!span.contains(7));
	assert!(Span::new(4, 4).is_empty());
}

#[test]
fn discover_walks_up_to_the_nearest_manifest() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let nested = root.join("src").join("nested");
	fs::create_dir_all(&nested).unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let workspace = Workspace::discover(&nested).unwrap();
	let opened = Workspace::open(&root).unwrap();
	assert!(workspace.root().is_absolute());
	assert_eq!(workspace.root(), opened.root());
	assert_eq!(
		workspace.manifest_path(),
		workspace.root().join("excess.kdl")
	);
	workspace.validate_manifest().unwrap();
	let source = nested.join("main.xs");
	fs::write(&source, "").unwrap();
	for path in [&source, &nested.join("generated/deeper/draft.xs")] {
		assert_eq!(Workspace::discover(path).unwrap().root(), opened.root());
	}
	assert_io_kind(
		Workspace::discover(nested.join("generated/../main.xs")).unwrap_err(),
		std::io::ErrorKind::NotFound,
	);
	assert_io_kind(
		Workspace::discover(source.join("deeper/draft.xs")).unwrap_err(),
		std::io::ErrorKind::NotADirectory,
	);
}

#[cfg(unix)]
#[test]
fn discovery_reports_a_broken_nested_manifest() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let parent = Workspace::open(temp.path()).unwrap();
	let child = parent.root().join("child");
	fs::create_dir(&child).unwrap();
	let manifest = child.join("excess.kdl");
	symlink("missing.kdl", &manifest).unwrap();

	for result in [
		Workspace::discover(&child),
		Workspace::discover(child.join("missing/deeper/draft.xs")),
		Workspace::open(&child),
	] {
		let error = result.unwrap_err();
		assert!(
			matches!(&error, WorkspaceError::Io { path, source }
			if path == &manifest && source.kind() == ErrorKind::NotFound),
			"{error:?}"
		);
	}
}

#[test]
fn a_wit_world_does_not_mark_a_workspace() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("empty");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("world.wit"), "package test:p; world w {}").unwrap();

	let error = Workspace::open(&root).unwrap_err();
	assert!(matches!(error, WorkspaceError::MissingManifest { .. }));

	let error = Workspace::discover(&root).unwrap_err();
	assert!(matches!(error, WorkspaceError::ProjectNotFound { .. }));
}

#[test]
fn manifest_validation_reports_errors_and_reads_edits() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "broken {").unwrap();
	let workspace = Workspace::discover(temp.path()).unwrap();
	let error = workspace.validate_manifest().unwrap_err();
	match error {
		WorkspaceError::InvalidManifest { path, diagnostic } => {
			assert_eq!(path, workspace.manifest_path());
			assert!(diagnostic.contains("byte"), "{diagnostic}");
		}
		other => panic!("{other}"),
	}
	fs::write(workspace.manifest_path(), "// Valid empty manifest\n").unwrap();
	workspace.validate_manifest().unwrap();
}

#[cfg(unix)]
#[test]
fn manifest_validation_follows_a_regular_symlink_outside_the_workspace() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir(&root).unwrap();
	let target = temp.path().join("shared.kdl");
	fs::write(&target, "broken {").unwrap();
	std::os::unix::fs::symlink(&target, root.join("excess.kdl")).unwrap();
	let workspace = Workspace::open(&root).unwrap();
	assert!(matches!(
		workspace.validate_manifest(),
		Err(WorkspaceError::InvalidManifest { .. })
	));
	fs::write(&target, "// valid manifest\n").unwrap();
	workspace.validate_manifest().unwrap();
}

#[cfg(unix)]
#[test]
fn manifest_validation_rejects_a_fifo_after_discovery() {
	use std::{process::Command, sync::mpsc, thread, time::Duration};

	let temp = tempfile::tempdir().unwrap();
	let manifest = temp.path().join("excess.kdl");
	fs::write(&manifest, "").unwrap();
	let workspace = Workspace::open(temp.path()).unwrap();
	let expected_path = workspace.manifest_path();
	fs::remove_file(&manifest).unwrap();
	assert!(Command::new("mkfifo")
		.arg(&manifest)
		.status()
		.unwrap()
		.success());

	let (send, receive) = mpsc::channel();
	let worker = thread::spawn(move || send.send(workspace.validate_manifest()).unwrap());
	let error = receive
		.recv_timeout(Duration::from_secs(5))
		.expect("manifest validation blocked")
		.unwrap_err();
	worker.join().unwrap();
	assert!(matches!(&error, WorkspaceError::Io { path, .. } if path == &expected_path));
	assert_io_kind(error, std::io::ErrorKind::InvalidInput);
}

#[test]
fn reads_same_basename_in_many_independent_directories() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	let paths: Vec<_> = (0..1000)
		.map(|index| {
			let dir = PathBuf::from(format!("src{index}"));
			fs::create_dir(root.join(&dir)).unwrap();
			let path = dir.join("main.xs");
			fs::write(root.join(&path), index.to_string()).unwrap();
			path
		})
		.collect();
	let mut workspace = Workspace::open(root).unwrap();
	let start = std::time::Instant::now();
	for (index, path) in paths.iter().enumerate() {
		let id = workspace.read(path).unwrap();
		let source = workspace.sources().source(id).unwrap();
		assert_eq!(source.text().parse::<usize>().unwrap(), index);
		assert_eq!(id.index() as usize, index);
		if matches!(index + 1, 250 | 500 | 1000) {
			eprintln!("read {} sources in {:?}", index + 1, start.elapsed());
		}
	}
	assert_eq!(workspace.sources().len(), paths.len());
}

#[test]
fn read_reuses_unchanged_sources_and_reloads_changed_ones() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "one").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let first = workspace.read("main.xs").unwrap();
	let first_source = workspace.sources().source(first).unwrap().clone();
	assert_eq!(first_source.text(), "one");
	let stamp: FileStamp = first_source.stamp().unwrap();
	assert_eq!(stamp.byte_len(), 3);
	assert!(stamp.modified().is_some());

	let again = workspace.read("main.xs").unwrap();
	assert_eq!(again, first);
	assert_eq!(workspace.sources().source(again).unwrap().text(), "one");

	fs::write(root.join("main.xs"), "three").unwrap();
	let changed = workspace.read("main.xs").unwrap();
	assert_eq!(changed, first);
	assert_eq!(workspace.sources().source(changed).unwrap().text(), "three");
	assert_ne!(
		workspace.sources().source(changed).unwrap().stamp(),
		Some(stamp)
	);
}

#[test]
fn read_rejects_paths_that_escape_the_root() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("outside.xs"), "secret").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let error = workspace.read("../outside.xs").unwrap_err();
	assert!(matches!(error, WorkspaceError::PathEscapes { .. }));

	let absolute: PathBuf = temp.path().join("outside.xs");
	let error = workspace.read(&absolute).unwrap_err();
	assert!(matches!(error, WorkspaceError::PathEscapes { .. }));

	let missing_outside = workspace.read("../missing.xs").unwrap_err();
	assert!(matches!(
		missing_outside,
		WorkspaceError::PathEscapes { .. }
	));

	for missing_outside in [
		PathBuf::from("../missing/deeper.xs"),
		temp.path().join("missing/deeper.xs"),
		PathBuf::from("../missing/../project/main.xs"),
	] {
		assert!(matches!(
			workspace.read(&missing_outside),
			Err(WorkspaceError::PathEscapes { .. })
		));
		assert!(matches!(
			workspace.set_overlay(&missing_outside, "draft"),
			Err(WorkspaceError::PathEscapes { .. })
		));
	}
	let inside = workspace.read("a/../main.xs");
	assert!(matches!(inside, Err(WorkspaceError::Io { .. })));
}

#[test]
fn read_accepts_an_absolute_path_built_from_the_uncanonicalized_root() {
	let temp = tempfile::tempdir().unwrap();
	let raw_root = temp.path().join("project");
	fs::create_dir_all(&raw_root).unwrap();
	fs::write(raw_root.join("excess.kdl"), "").unwrap();
	fs::write(raw_root.join("main.xs"), "hello").unwrap();

	let mut workspace = Workspace::open(&raw_root).unwrap();
	let absolute_inside = raw_root.join("main.xs");
	let id = workspace.read(&absolute_inside).unwrap();
	assert_eq!(workspace.sources().source(id).unwrap().text(), "hello");
}

#[cfg(unix)]
#[test]
fn read_rejects_a_symlink_that_resolves_outside_the_root() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let outside = temp.path().join("outside");
	fs::create_dir_all(&root).unwrap();
	fs::create_dir_all(&outside).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(outside.join("secret.xs"), "secret").unwrap();
	std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let error = workspace.read("link/secret.xs").unwrap_err();
	assert!(matches!(error, WorkspaceError::PathEscapes { .. }));
	assert!(matches!(
		workspace.read("link/missing/deeper.xs"),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert!(matches!(
		workspace.set_overlay("link/missing/deeper.xs", "draft"),
		Err(WorkspaceError::PathEscapes { .. })
	));
}

#[test]
fn overlays_survive_disk_refreshes_and_reveal_the_latest_disk_text() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "disk one").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let id = workspace.read("main.xs").unwrap();
	let original_stamp = workspace.sources().source(id).unwrap().stamp().unwrap();

	assert!(workspace.sources_mut().set_text(id, "overlay"));
	let source = workspace.sources().source(id).unwrap();
	assert_eq!(source.text(), "overlay");
	assert_eq!(source.disk_text(), Some("disk one"));
	assert_eq!(source.overlay_text(), Some("overlay"));
	assert!(source.has_overlay());
	assert!(workspace.sources().has_overlay(id));

	// An unchanged disk file does not disturb the overlay.
	assert_eq!(workspace.read("main.xs").unwrap(), id);
	assert_eq!(workspace.sources().source(id).unwrap().text(), "overlay");

	// A changed disk file refreshes only the disk layer; the overlay still wins.
	fs::write(root.join("main.xs"), "disk two, longer").unwrap();
	assert_eq!(workspace.read("main.xs").unwrap(), id);
	let source = workspace.sources().source(id).unwrap();
	assert_eq!(source.text(), "overlay");
	assert_eq!(source.disk_text(), Some("disk two, longer"));
	assert_ne!(source.stamp(), Some(original_stamp));

	// Clearing the overlay reveals the refreshed disk text.
	assert!(workspace.sources_mut().clear_overlay(id));
	let source = workspace.sources().source(id).unwrap();
	assert!(!source.has_overlay());
	assert_eq!(source.text(), "disk two, longer");
	assert!(!workspace.sources_mut().clear_overlay(id));
}

#[test]
fn insert_sets_an_overlay_without_losing_the_disk_layer() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "disk").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let disk_id = workspace.read("main.xs").unwrap();
	let resolved = workspace
		.sources()
		.source(disk_id)
		.unwrap()
		.path()
		.to_path_buf();
	let overlay_id = workspace.sources_mut().insert(&resolved, "overlay");
	assert_eq!(overlay_id, disk_id);
	let source = workspace.sources().source(disk_id).unwrap();
	assert_eq!(source.text(), "overlay");
	assert_eq!(source.disk_text(), Some("disk"));

	// Overlay-only sources cannot be cleared: there is no disk layer to fall back to.
	let memory_only = workspace.sources_mut().insert("memory.xs", "virtual");
	assert!(!workspace.sources_mut().clear_overlay(memory_only));
	assert_eq!(
		workspace.sources().source(memory_only).unwrap().text(),
		"virtual"
	);
}

#[test]
fn directory_only_overlays_do_not_shadow_regular_files() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "disk").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let file = workspace.root().join("main.xs");
	let dotted = file.join(".");
	let with_separator = file.join("");

	let draft = workspace.sources_mut().insert(&dotted, "directory draft");
	assert_eq!(workspace.sources().id_by_path(&file), None);
	let disk = workspace.read("main.xs").unwrap();
	assert_ne!(disk, draft);
	assert_eq!(workspace.sources().source(disk).unwrap().text(), "disk");

	assert_eq!(workspace.sources_mut().insert(&file, "file draft"), disk);
	assert_eq!(
		workspace
			.sources_mut()
			.insert(&with_separator, "directory edit"),
		draft
	);
	assert_eq!(workspace.sources().id_by_path(&dotted), Some(draft));
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"directory edit"
	);
	assert!(workspace.set_overlay(&dotted, "invalid").is_err());
	assert!(workspace.sources_mut().discard_overlay(draft));
	assert_eq!(workspace.sources().id_by_path(&dotted), None);
	let new_draft = workspace
		.sources_mut()
		.insert(&with_separator, "new directory draft");
	assert_ne!(new_draft, disk);
	assert_eq!(workspace.sources().id_by_path(&dotted), Some(new_draft));
	assert_eq!(workspace.read("main.xs").unwrap(), disk);
	assert_eq!(
		workspace.sources().source(disk).unwrap().text(),
		"file draft"
	);
}

#[test]
fn read_rejects_non_utf8_sources() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("binary.xs"), [0xff, 0xfe, 0xfd]).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let error = workspace.read("binary.xs").unwrap_err();
	assert!(matches!(error, WorkspaceError::NotUtf8 { .. }));
}

#[test]
fn set_overlay_before_the_first_read_shares_the_disk_sources_id() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "disk").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let overlay_id = workspace.set_overlay("main.xs", "overlay").unwrap();
	let disk_id = workspace.read("main.xs").unwrap();
	assert_eq!(overlay_id, disk_id);
	let source = workspace.sources().source(disk_id).unwrap();
	assert_eq!(source.text(), "overlay");
	assert_eq!(source.disk_text(), Some("disk"));
}

#[test]
fn set_overlay_works_for_a_file_that_does_not_exist_yet() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let overlay_id = workspace.set_overlay("new.xs", "draft").unwrap();
	{
		let source = workspace.sources().source(overlay_id).unwrap();
		assert_eq!(source.text(), "draft");
		assert_eq!(source.disk_text(), None);
	}
	fs::write(root.join("new.xs"), "from disk").unwrap();
	let disk_id = workspace.read("new.xs").unwrap();
	assert_eq!(overlay_id, disk_id);
	let source = workspace.sources().source(disk_id).unwrap();
	assert_eq!(source.text(), "draft");
	assert_eq!(source.disk_text(), Some("from disk"));
}

#[test]
fn set_overlay_rejects_directories_and_preserves_existing_drafts() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::create_dir(root.join("src")).unwrap();

	let mut workspace = Workspace::open(root).unwrap();
	let draft = workspace.set_overlay("main.xs", "existing draft").unwrap();
	fs::create_dir(root.join("main.xs")).unwrap();
	for path in ["src", "src/", "main.xs"] {
		let error = workspace.set_overlay(path, "other draft").unwrap_err();
		assert_io_kind(error, std::io::ErrorKind::InvalidInput);
	}
	assert_eq!(workspace.sources().len(), 1);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"existing draft"
	);

	fs::remove_dir(root.join("main.xs")).unwrap();
	fs::write(root.join("main.xs"), "saved file").unwrap();
	assert_eq!(workspace.read("main.xs").unwrap(), draft);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"existing draft"
	);
}

#[test]
fn set_overlay_rejects_paths_that_escape_the_root() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let error = workspace.set_overlay("../outside.xs", "nope").unwrap_err();
	assert!(matches!(error, WorkspaceError::PathEscapes { .. }));
}

#[cfg(windows)]
#[test]
fn read_accepts_relative_and_absolute_paths_in_a_long_root() {
	use std::os::windows::ffi::OsStrExt;

	let temp = tempfile::tempdir().unwrap();
	let mut root = temp.path().to_path_buf();
	while root.as_os_str().encode_wide().count() <= 320 {
		root.push("a-long-project-directory-name-for-windows-path-checks");
	}
	let nested = root.join("src");
	fs::create_dir_all(&nested).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(nested.join("main.xs"), "long root").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let relative = workspace.read("src/main.xs").unwrap();
	let absolute = workspace.read(nested.join("main.xs")).unwrap();
	assert_eq!(relative, absolute);
	assert_eq!(
		workspace.sources().source(absolute).unwrap().text(),
		"long root"
	);
}

#[cfg(unix)]
#[test]
fn resolves_symlinks_before_parent_components() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let inner = root.join("inner");
	fs::create_dir_all(inner.join("subdir")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "outer").unwrap();
	fs::write(inner.join("main.xs"), "inner").unwrap();
	symlink("inner/subdir", root.join("alias")).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let id = workspace.read("alias/../main.xs").unwrap();
	assert_eq!(workspace.sources().source(id).unwrap().text(), "inner");

	let overlay = workspace.set_overlay("alias/../main.xs", "draft").unwrap();
	assert_eq!(overlay, id);
	assert_eq!(
		workspace.sources().source(id).unwrap().overlay_text(),
		Some("draft")
	);

	// Missing tails after a symlink resolve from the symlink target.
	let missing = workspace.set_overlay("alias/new.xs", "new draft").unwrap();
	fs::write(inner.join("subdir/new.xs"), "new disk").unwrap();
	let disk = workspace.read("alias/new.xs").unwrap();
	assert_eq!(disk, missing);
	assert_eq!(
		workspace.sources().source(disk).unwrap().disk_text(),
		Some("new disk")
	);
}

#[cfg(unix)]
#[test]
fn set_overlay_rejects_a_dangling_symlink() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	symlink("missing.xs", root.join("link.xs")).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let error = workspace.set_overlay("link.xs", "draft").unwrap_err();
	assert!(matches!(error, WorkspaceError::Io { .. }), "{error:?}");
	assert!(workspace.sources().is_empty());

	fs::write(root.join("missing.xs"), "on disk").unwrap();
	let id = workspace.read("link.xs").unwrap();
	assert_eq!(workspace.sources().source(id).unwrap().text(), "on disk");
}

#[test]
fn rejects_traversal_through_regular_files() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "main").unwrap();

	fs::create_dir(root.join("sub")).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let main = workspace.read("main.xs").unwrap();
	assert_eq!(workspace.sources().source(main).unwrap().text(), "main");
	assert_eq!(workspace.read("sub/../main.xs").unwrap(), main);

	for invalid in ["main.xs/../world.wit", "main.xs/", "main.xs/."] {
		assert_io_kind(
			workspace.read(invalid).unwrap_err(),
			std::io::ErrorKind::NotADirectory,
		);
		assert_io_kind(
			workspace.set_overlay(invalid, "draft").unwrap_err(),
			std::io::ErrorKind::NotADirectory,
		);
	}
	for invalid in [
		"missing/../main.xs",
		"missing/new.xs",
		"missing/../main.xs/../world.wit",
	] {
		assert_io_kind(
			workspace.read(invalid).unwrap_err(),
			std::io::ErrorKind::NotFound,
		);
		assert_io_kind(
			workspace.set_overlay(invalid, "draft").unwrap_err(),
			std::io::ErrorKind::NotFound,
		);
	}
	assert_eq!(workspace.sources().len(), 1);

	let overlay = workspace.set_overlay("new.xs", "draft").unwrap();
	assert_eq!(
		workspace.sources().source(overlay).unwrap().overlay_text(),
		Some("draft")
	);
}

#[cfg(unix)]
#[test]
fn discover_resolves_symlinks_before_parent_components() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let outer = temp.path().join("outer");
	let inner = outer.join("inner");
	fs::create_dir_all(inner.join("sub")).unwrap();
	fs::write(outer.join("excess.kdl"), "").unwrap();
	fs::write(inner.join("excess.kdl"), "").unwrap();
	symlink("inner/sub", outer.join("alias")).unwrap();

	let discovered = Workspace::discover(outer.join("alias/..")).unwrap();
	let expected = Workspace::open(&inner).unwrap();
	assert_eq!(discovered.root(), expected.root());
	symlink("missing", outer.join("broken")).unwrap();
	assert_io_kind(
		Workspace::discover(outer.join("broken/deeper/draft.xs")).unwrap_err(),
		std::io::ErrorKind::NotFound,
	);
}

#[test]
fn provisional_overlay_follows_case_insensitive_file_creation() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let overlay = workspace.set_overlay("draft.xs", "draft").unwrap();
	fs::write(root.join("Draft.xs"), "on disk").unwrap();
	if !root.join("draft.xs").exists() {
		return;
	}

	let disk = workspace.read("Draft.xs").unwrap();
	assert_eq!(disk, overlay);
	let source = workspace.sources().source(disk).unwrap();
	assert_eq!(source.text(), "draft");
	assert_eq!(source.disk_text(), Some("on disk"));

	let updated = workspace.set_overlay("draft.xs", "updated draft").unwrap();
	assert_eq!(updated, overlay);
	let source = workspace.sources().source(overlay).unwrap();
	assert_eq!(source.text(), "updated draft");
	assert_eq!(source.disk_text(), Some("on disk"));
}

#[cfg(unix)]
#[test]
fn hard_links_with_distinct_case_spellings_keep_separate_sources() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let upper = temp.path().join("Draft.xs");
	let lower = temp.path().join("draft.xs");
	fs::write(&upper, "on disk").unwrap();
	if lower.exists() {
		return;
	}
	fs::hard_link(&upper, &lower).unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let draft = workspace.set_overlay("Draft.xs", "unsaved draft").unwrap();
	let linked = workspace.read("draft.xs").unwrap();
	assert_ne!(linked, draft);
	assert_eq!(
		workspace.sources().source(linked).unwrap().text(),
		"on disk"
	);
	assert_eq!(workspace.read("Draft.xs").unwrap(), draft);
}

#[test]
fn cached_overlay_follows_a_case_only_rename() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("example.xs"), "original disk text").unwrap();
	let mut workspace = Workspace::open(root).unwrap();
	let id = workspace.read("example.xs").unwrap();
	assert_eq!(
		workspace.set_overlay("example.xs", "unsaved edit").unwrap(),
		id
	);

	fs::rename(root.join("example.xs"), root.join("intermediate.xs")).unwrap();
	fs::rename(root.join("intermediate.xs"), root.join("Example.xs")).unwrap();
	if fs::canonicalize(root.join("example.xs")).ok()
		!= Some(fs::canonicalize(root.join("Example.xs")).unwrap())
	{
		return;
	}
	fs::write(root.join("Example.xs"), "revised disk text after rename").unwrap();
	assert_eq!(workspace.read("example.xs").unwrap(), id);
	assert_eq!(workspace.sources().len(), 1);
	let source = workspace.sources().source(id).unwrap();
	assert_eq!(source.text(), "unsaved edit");
	assert_eq!(source.disk_text(), Some("revised disk text after rename"));
	assert_eq!(
		workspace.set_overlay("Example.xs", "next edit").unwrap(),
		id
	);
	assert!(workspace.sources_mut().clear_overlay(id));
	assert_eq!(
		workspace.sources().source(id).unwrap().text(),
		"revised disk text after rename"
	);
}

#[test]
fn direct_file_overlays_follow_case_only_renames() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let original = root.join("Main.xs");
	let renamed = root.join("main.xs");
	fs::write(&original, "disk text").unwrap();
	let overlay = workspace.sources_mut().insert(&original, "unsaved edit");
	let draft = workspace
		.sources_mut()
		.insert(root.join("Draft.xs"), "new buffer");
	let discarded = workspace
		.sources_mut()
		.insert(root.join("DRAFT.xs"), "closed buffer");
	let logical = workspace.sources_mut().insert("main.xs", "virtual source");
	assert!(workspace.sources_mut().discard_overlay(discarded));

	let intermediate = root.join("intermediate.xs");
	fs::rename(&original, &intermediate).unwrap();
	fs::rename(&intermediate, &renamed).unwrap();
	if fs::canonicalize(&original).ok() != Some(fs::canonicalize(&renamed).unwrap()) {
		return;
	}
	assert_eq!(workspace.read("main.xs").unwrap(), overlay);
	let source = workspace.sources().source(overlay).unwrap();
	assert_eq!(source.path(), renamed);
	assert_eq!(source.text(), "unsaved edit");
	assert_eq!(source.disk_text(), Some("disk text"));

	fs::write(root.join("draft.xs"), "saved buffer").unwrap();
	assert_eq!(workspace.read("draft.xs").unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "new buffer");
	assert_eq!(source.disk_text(), Some("saved buffer"));
	assert_eq!(workspace.sources().id_by_path("main.xs"), Some(logical));
	assert_eq!(workspace.sources().len(), 3);
}

#[test]
fn direct_draft_waits_for_its_parent_directory() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let original = root.join("generated/src/Draft.xs");
	let draft = workspace.sources_mut().insert(&original, "unsaved draft");
	fs::write(root.join("main.xs"), "unrelated").unwrap();
	workspace.read("main.xs").unwrap();
	fs::create_dir_all(root.join("generated/src")).unwrap();
	let saved = root.join("generated/src/draft.xs");
	fs::write(&saved, "saved text").unwrap();
	if !original.exists() {
		return;
	}
	assert_eq!(workspace.read(&saved).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved text"));
}

#[cfg(unix)]
#[test]
fn direct_draft_waits_for_its_symlink_target() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let alias = root.join("alias.xs");
	symlink("generated/target.xs", &alias).unwrap();
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}
	assert!(
		matches!(workspace.read(&alias), Err(WorkspaceError::Io { source, .. })
		if source.kind() == ErrorKind::NotFound)
	);

	fs::create_dir(root.join("generated")).unwrap();
	workspace.read("main.xs").unwrap();
	fs::write(root.join("generated/target.xs"), "saved text").unwrap();
	assert_eq!(workspace.read("generated/target.xs").unwrap(), draft);
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved text"));
}

#[cfg(unix)]
#[test]
fn a_new_destination_adopts_its_retargeted_deferred_draft() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let alias = root.join("alias.xs");
	symlink("old.xs", &alias).unwrap();
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	workspace.read("main.xs").unwrap();

	fs::write(root.join("new.xs"), "saved text").unwrap();
	fs::remove_file(&alias).unwrap();
	symlink("new.xs", &alias).unwrap();
	assert_eq!(workspace.read("new.xs").unwrap(), draft);
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved text"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn a_retargeted_deferred_draft_conflicts_with_a_cached_destination() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("new.xs"), "disk text").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let target = workspace.root().join("new.xs");
	let cached = workspace.read(&target).unwrap();
	let alias = workspace.root().join("alias.xs");
	symlink("old.xs", &alias).unwrap();
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	assert_eq!(workspace.read(&target).unwrap(), cached);

	fs::remove_file(&alias).unwrap();
	symlink("new.xs", &alias).unwrap();
	for requested in [&target, &alias] {
		let error = workspace.read(requested).unwrap_err();
		assert!(matches!(
			error,
			WorkspaceError::ConflictingSources { path, sources }
				if path == target && sources == [target.clone(), alias.clone()]
		));
	}
	assert_eq!(workspace.sources().len(), 2);
	assert_eq!(
		workspace.sources().source(cached).unwrap().text(),
		"disk text"
	);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"unsaved draft"
	);
	assert!(workspace.discard_overlay(draft));
	assert_eq!(workspace.read(&alias).unwrap(), cached);
}

#[cfg(unix)]
#[test]
fn a_deferred_draft_follows_a_symlink_created_at_its_missing_parent() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	fs::create_dir(temp.path().join("src")).unwrap();
	fs::write(temp.path().join("src/run.xs"), "saved text").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let missing = workspace.root().join("missing");
	let alias = missing.join("run.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	workspace.read("main.xs").unwrap();

	symlink("src", &missing).unwrap();
	assert_eq!(workspace.read("src/run.xs").unwrap(), draft);
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved text"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn a_deferred_draft_follows_a_retargeted_symlink_above_the_workspace() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let project = temp.path().join("project");
	fs::create_dir_all(project.join("first")).unwrap();
	fs::create_dir_all(project.join("second/generated")).unwrap();
	fs::create_dir_all(temp.path().join("outside/generated")).unwrap();
	fs::write(project.join("excess.kdl"), "").unwrap();
	fs::write(project.join("main.xs"), "unrelated").unwrap();
	fs::write(project.join("second/generated/draft.xs"), "saved").unwrap();
	fs::write(temp.path().join("outside/generated/draft.xs"), "outside").unwrap();
	let mut workspace = Workspace::open(&project).unwrap();
	let link = temp.path().join("alias");
	symlink("project/first", &link).unwrap();
	let edit_path = link.join("generated/draft.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}

	fs::remove_file(&link).unwrap();
	symlink("outside", &link).unwrap();
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}
	assert!(matches!(
		workspace.read(&edit_path),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert_eq!(workspace.sources().source(draft).unwrap().disk_text(), None);

	fs::remove_file(&link).unwrap();
	symlink("project/second", &link).unwrap();
	assert_eq!(workspace.read("second/generated/draft.xs").unwrap(), draft);
	assert_eq!(workspace.read(&edit_path).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn an_unbound_draft_can_follow_an_external_link_corrected_to_point_inside() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let project = temp.path().join("project");
	fs::create_dir(&project).unwrap();
	fs::write(project.join("excess.kdl"), "").unwrap();
	fs::write(project.join("main.xs"), "unrelated").unwrap();
	fs::write(temp.path().join("outside.xs"), "outside text").unwrap();
	let mut workspace = Workspace::open(&project).unwrap();
	let alias = workspace.root().join("alias.xs");
	symlink("../outside.xs", &alias).unwrap();
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	workspace.read("main.xs").unwrap();
	assert!(matches!(
		workspace.read(&alias),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert_eq!(workspace.sources().source(draft).unwrap().disk_text(), None);

	fs::write(project.join("inside.xs"), "inside text").unwrap();
	fs::remove_file(&alias).unwrap();
	symlink("inside.xs", &alias).unwrap();
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	assert_eq!(workspace.read("inside.xs").unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("inside text"));
}

#[cfg(unix)]
#[test]
fn a_deferred_draft_follows_a_link_created_beneath_an_external_alias() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let project = temp.path().join("project");
	let outside = temp.path().join("outside");
	fs::create_dir(&project).unwrap();
	fs::create_dir(&outside).unwrap();
	fs::write(project.join("excess.kdl"), "").unwrap();
	fs::write(project.join("main.xs"), "unrelated").unwrap();
	fs::write(project.join("saved.xs"), "on disk").unwrap();
	symlink("../outside", project.join("link")).unwrap();
	let mut workspace = Workspace::open(&project).unwrap();
	let edit_path = workspace.root().join("link/generated/draft.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}

	let generated = outside.join("generated");
	fs::create_dir(&generated).unwrap();
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}
	assert!(matches!(
		workspace.read(&edit_path),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert_eq!(workspace.sources().source(draft).unwrap().disk_text(), None);

	symlink("../../project/saved.xs", generated.join("draft.xs")).unwrap();
	assert_eq!(workspace.read("saved.xs").unwrap(), draft);
	assert_eq!(workspace.read(&edit_path).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn direct_draft_survives_temporary_search_permission_denial() {
	use std::{
		io::ErrorKind,
		os::unix::fs::{symlink, PermissionsExt as _},
	};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let target = root.join("target");
	fs::create_dir(&target).unwrap();
	fs::write(target.join("draft.xs"), "on disk").unwrap();
	symlink("target", root.join("link")).unwrap();
	let alias = root.join("link/draft.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");

	let permissions = fs::metadata(&target).unwrap().permissions();
	fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
	let unrelated = workspace.read("main.xs");
	let denied = workspace.read(&alias);
	fs::set_permissions(&target, permissions).unwrap();
	unrelated.unwrap();
	if let Err(error) = denied {
		assert_io_kind(error, ErrorKind::PermissionDenied);
	}
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	assert_eq!(workspace.read("target/draft.xs").unwrap(), draft);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"unsaved draft"
	);
}

#[cfg(unix)]
#[test]
fn a_deferred_draft_follows_a_symlink_after_search_permission_returns() {
	use std::{
		io::ErrorKind,
		os::unix::fs::{symlink, PermissionsExt as _},
	};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	fs::write(temp.path().join("saved.xs"), "on disk").unwrap();
	let blocked = temp.path().join("blocked");
	fs::create_dir(&blocked).unwrap();
	symlink("../saved.xs", blocked.join("draft.xs")).unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let edit_path = workspace.root().join("blocked/draft.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");

	let permissions = fs::metadata(&blocked).unwrap().permissions();
	fs::set_permissions(&blocked, fs::Permissions::from_mode(0o600)).unwrap();
	let unrelated = workspace.read("main.xs");
	let denied = workspace.read(&edit_path);
	fs::set_permissions(&blocked, permissions).unwrap();
	unrelated.unwrap();
	if let Err(error) = denied {
		assert_io_kind(error, ErrorKind::PermissionDenied);
	}
	assert_eq!(workspace.read("saved.xs").unwrap(), draft);
	assert_eq!(workspace.read(&edit_path).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn direct_draft_waits_for_a_non_regular_alias_destination() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	let destination = root.join("src/draft.xs");
	fs::create_dir_all(&destination).unwrap();
	symlink("src", root.join("link")).unwrap();
	let alias = root.join("link/draft.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	workspace.read("main.xs").unwrap();
	assert_io_kind(workspace.read(&alias).unwrap_err(), ErrorKind::InvalidInput);

	fs::remove_dir(&destination).unwrap();
	fs::write(&destination, "saved text").unwrap();
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	assert_eq!(workspace.read(&destination).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved text"));
}

#[cfg(unix)]
#[test]
fn a_draft_follows_a_symlink_replacing_its_non_regular_destination() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("draft.xs"), "unrelated").unwrap();
	fs::write(temp.path().join("saved.xs"), "on disk").unwrap();
	fs::create_dir_all(temp.path().join("src/draft.xs")).unwrap();
	symlink("src", temp.path().join("link")).unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let alias = workspace.root().join("link/draft.xs");
	let blocked = workspace.root().join("src/draft.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	let unrelated = workspace.read("draft.xs").unwrap();
	assert_eq!(workspace.read("draft.xs").unwrap(), unrelated);

	fs::remove_dir(&blocked).unwrap();
	assert_eq!(workspace.read("draft.xs").unwrap(), unrelated);
	symlink("../saved.xs", &blocked).unwrap();
	assert_eq!(workspace.read("saved.xs").unwrap(), draft);
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert_eq!(workspace.sources().len(), 2);
}

#[test]
fn a_draft_waits_for_a_missing_directory_before_parent_traversal() {
	let temp = tempfile::tempdir().unwrap();
	let project = temp.path().join("project");
	fs::create_dir(&project).unwrap();
	fs::write(project.join("excess.kdl"), "").unwrap();
	fs::write(project.join("main.xs"), "unrelated").unwrap();
	fs::write(project.join("draft.xs"), "on disk").unwrap();
	fs::write(temp.path().join("outside.xs"), "outside").unwrap();
	let mut workspace = Workspace::open(&project).unwrap();
	let edit_path = workspace.root().join("../future/../project/draft.xs");
	let outside_path = workspace.root().join("../future/../outside.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");
	let outside = workspace
		.sources_mut()
		.insert(&outside_path, "external draft");
	for _ in 0..2 {
		workspace.read("main.xs").unwrap();
	}

	fs::create_dir(temp.path().join("future")).unwrap();
	assert_eq!(workspace.read("draft.xs").unwrap(), draft);
	assert_eq!(workspace.read(&edit_path).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert!(matches!(
		workspace.read(&outside_path),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert_eq!(
		workspace.sources().source(outside).unwrap().disk_text(),
		None
	);
	assert_eq!(workspace.sources().len(), 3);
}

#[test]
fn direct_overlay_keeps_its_edit_key_after_canonicalization() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::create_dir(temp.path().join("src")).unwrap();
	fs::write(temp.path().join("main.xs"), "on disk").unwrap();
	fs::write(temp.path().join("other.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let resolved = workspace.root().join("main.xs");
	let edit_path = workspace.root().join("src/../main.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");
	workspace.read("other.xs").unwrap();
	fs::remove_dir(temp.path().join("src")).unwrap();
	assert_eq!(workspace.read(&resolved).unwrap(), draft);
	assert_eq!(workspace.sources().source(draft).unwrap().path(), resolved);
	assert_eq!(
		workspace.sources_mut().insert(&edit_path, "another edit"),
		draft
	);
	assert_eq!(workspace.sources().id_by_path(&edit_path), Some(draft));
	assert_eq!(workspace.sources().id_by_path(&resolved), Some(draft));
	assert_eq!(workspace.read(&resolved).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "another edit");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn direct_draft_waits_for_a_non_directory_parent_to_be_replaced() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(root).unwrap();
	let root = workspace.root().to_path_buf();
	let blocker = root.join("generated");
	fs::write(&blocker, "not a directory").unwrap();
	let edit_path = blocker.join("draft.xs");
	let draft = workspace.sources_mut().insert(&edit_path, "unsaved draft");
	workspace.read("main.xs").unwrap();
	assert_io_kind(
		workspace.read(&edit_path).unwrap_err(),
		ErrorKind::NotADirectory,
	);

	fs::create_dir(root.join("src")).unwrap();
	fs::write(root.join("src/draft.xs"), "saved").unwrap();
	fs::remove_file(&blocker).unwrap();
	symlink("src", &blocker).unwrap();
	assert_eq!(workspace.read("src/draft.xs").unwrap(), draft);
	assert_eq!(workspace.read(&edit_path).unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("saved"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn deferred_draft_uses_the_current_parent_alias_before_binding() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	fs::write(temp.path().join("main.xs"), "unrelated").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	fs::create_dir(root.join("first")).unwrap();
	let link = root.join("link");
	symlink("first", &link).unwrap();
	let alias = link.join("generated/draft.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	workspace.read("main.xs").unwrap();

	fs::create_dir_all(root.join("second/generated")).unwrap();
	fs::write(root.join("second/generated/draft.xs"), "saved").unwrap();
	fs::remove_file(&link).unwrap();
	symlink("second", &link).unwrap();
	assert_eq!(workspace.read("second/generated/draft.xs").unwrap(), draft);
	assert_eq!(workspace.read(alias).unwrap(), draft);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"unsaved draft"
	);
}

#[cfg(windows)]
#[test]
fn direct_draft_follows_its_windows_short_name() {
	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let long_name = "LongFileName.xs";
	fs::write(temp.path().join(long_name), "on disk").unwrap();
	let Some(short_name) = windows_short_name(temp.path(), long_name) else {
		return;
	};
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let alias = workspace.root().join(short_name);
	let overlay = workspace.sources_mut().insert(&alias, "unsaved edit");
	assert_eq!(workspace.read(&alias).unwrap(), overlay);
	assert_eq!(workspace.read(long_name).unwrap(), overlay);
	let source = workspace.sources().source(overlay).unwrap();
	assert_eq!(source.text(), "unsaved edit");
	assert_eq!(source.disk_text(), Some("on disk"));
	assert_eq!(workspace.sources().len(), 1);
}

#[cfg(windows)]
#[test]
fn provisional_draft_follows_its_windows_short_name_after_saving() {
	let long_name = "LongFileName.xs";
	for use_workspace_overlay in [false, true] {
		for read_short_name in [false, true] {
			let temp = tempfile::tempdir().unwrap();
			fs::write(temp.path().join("excess.kdl"), "").unwrap();
			fs::write(temp.path().join("control.xs"), "unrelated").unwrap();
			let saved = temp.path().join(long_name);
			fs::write(&saved, "probe").unwrap();
			let Some(short_name) = windows_short_name(temp.path(), long_name) else {
				return;
			};
			fs::remove_file(&saved).unwrap();

			let mut workspace = Workspace::open(temp.path()).unwrap();
			let short_name = workspace.root().join(short_name);
			assert_eq!(
				fs::metadata(&short_name).unwrap_err().kind(),
				std::io::ErrorKind::NotFound
			);
			let overlay = if use_workspace_overlay {
				workspace.set_overlay(&short_name, "unsaved edit").unwrap()
			} else {
				workspace.sources_mut().insert(&short_name, "unsaved edit")
			};
			// Index the draft while the short spelling still has no destination.
			assert_ne!(workspace.read("control.xs").unwrap(), overlay);
			fs::write(&saved, "on disk").unwrap();
			assert_eq!(
				fs::canonicalize(&short_name).unwrap(),
				fs::canonicalize(&saved).unwrap()
			);

			let first = if read_short_name {
				&short_name
			} else {
				Path::new(long_name)
			};
			assert_eq!(workspace.read(first).unwrap(), overlay);
			assert_eq!(workspace.read(&short_name).unwrap(), overlay);
			assert_eq!(workspace.read(long_name).unwrap(), overlay);
			let source = workspace.sources().source(overlay).unwrap();
			assert_eq!(source.text(), "unsaved edit");
			assert_eq!(source.disk_text(), Some("on disk"));
			assert_eq!(
				workspace.sources_mut().insert(&short_name, "next edit"),
				overlay
			);
			assert_eq!(workspace.sources().len(), 2);
		}
	}
}

#[cfg(windows)]
fn windows_short_name(directory: &Path, long_name: &str) -> Option<String> {
	use std::process::Command;

	let output = Command::new("cmd.exe")
		.current_dir(directory)
		.args([
			"/d",
			"/c",
			&format!("for %I in ({long_name}) do @echo %~snxI"),
		])
		.output()
		.unwrap();
	assert!(output.status.success(), "{output:?}");
	let short_name = String::from_utf8(output.stdout).unwrap();
	let short_name = short_name.trim();
	assert!(!short_name.is_empty());
	(!short_name.eq_ignore_ascii_case(long_name)).then(|| short_name.to_owned())
}

#[cfg(unix)]
#[test]
fn direct_overlay_keeps_its_verified_symlink_destination() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let root = workspace.root().to_path_buf();
	for (directory, text) in [("src", "original disk"), ("other", "other disk")] {
		fs::create_dir(root.join(directory)).unwrap();
		fs::write(root.join(directory).join("main.xs"), text).unwrap();
	}
	let link = root.join("link");
	symlink("src", &link).unwrap();
	let alias = link.join("main.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	assert_eq!(workspace.read("src/main.xs").unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("original disk"));
	assert_eq!(workspace.sources_mut().insert(&alias, "next edit"), draft);
	let original = root.join("src/main.xs");
	fs::remove_file(&original).unwrap();
	assert_eq!(
		workspace.set_overlay(&alias, "edit while missing").unwrap(),
		draft
	);
	fs::write(&original, "restored disk").unwrap();

	fs::remove_file(&link).unwrap();
	symlink("other", &link).unwrap();
	let other = workspace.read(&alias).unwrap();
	assert_ne!(other, draft);
	assert_eq!(
		workspace.sources().source(other).unwrap().text(),
		"other disk"
	);
	assert_eq!(workspace.read("src/main.xs").unwrap(), draft);

	fs::remove_file(&link).unwrap();
	fs::create_dir(&link).unwrap();
	fs::write(&alias, "replacement disk").unwrap();
	let competing = workspace.sources_mut().insert(&original, "competing draft");
	let error = workspace.read(&alias).unwrap_err();
	assert!(
		matches!(&error, WorkspaceError::ConflictingSources { path, sources }
		if path == &original && sources.len() == 2),
		"{error:?}"
	);
	assert!(workspace.discard_overlay(competing));
	let replacement = workspace.read(&alias).unwrap();
	assert_ne!(replacement, draft);
	assert_eq!(
		workspace.sources().source(replacement).unwrap().text(),
		"replacement disk"
	);
	assert_eq!(workspace.read("src/main.xs").unwrap(), draft);
	assert_eq!(
		workspace.sources().source(draft).unwrap().text(),
		"edit while missing"
	);
}

#[cfg(unix)]
#[test]
fn a_bound_overlay_survives_replacement_of_its_destination_directory() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::create_dir(root.join("src")).unwrap();
	fs::create_dir(root.join("replacement")).unwrap();
	let source = root.join("src/main.xs");
	let replacement = root.join("replacement/main.xs");
	fs::write(&source, "old disk").unwrap();
	fs::write(&replacement, "new disk").unwrap();
	fs::File::open(&replacement)
		.unwrap()
		.set_modified(fs::metadata(&source).unwrap().modified().unwrap())
		.unwrap();
	symlink("src", root.join("link")).unwrap();
	let mut workspace = Workspace::open(root).unwrap();
	let alias = workspace.root().join("link/main.xs");
	let draft = workspace.sources_mut().insert(&alias, "unsaved draft");
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	let stamp = workspace.sources().source(draft).unwrap().stamp();

	fs::rename(root.join("src"), root.join("previous")).unwrap();
	fs::rename(root.join("replacement"), root.join("src")).unwrap();
	assert_eq!(workspace.read("src/main.xs").unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.stamp(), stamp);
	assert_eq!(source.text(), "unsaved draft");
	assert_eq!(source.disk_text(), Some("new disk"));
	assert_eq!(workspace.read(&alias).unwrap(), draft);
	assert_eq!(workspace.sources().len(), 1);
}

#[test]
fn a_unicode_spelling_can_adopt_an_ascii_draft() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("excess.kdl"), "").unwrap();
	let mut workspace = Workspace::open(root).unwrap();
	let draft = workspace.set_overlay("script.xs", "unsaved edit").unwrap();
	fs::write(root.join("ſcript.xs"), "on disk").unwrap();
	let same_path = fs::canonicalize(root.join("script.xs")).ok()
		== Some(fs::canonicalize(root.join("ſcript.xs")).unwrap());
	let disk = workspace.read("ſcript.xs").unwrap();
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "unsaved edit");
	if same_path {
		assert_eq!(disk, draft);
		assert_eq!(source.disk_text(), Some("on disk"));
		assert_eq!(workspace.sources().len(), 1);
	} else {
		assert_ne!(disk, draft);
		assert_eq!(source.disk_text(), None);
	}
}

#[cfg(unix)]
#[test]
fn source_reads_and_overlays_reject_fifos() {
	use std::{process::Command, sync::mpsc, thread, time::Duration};

	let temp = tempfile::tempdir().unwrap();
	fs::write(temp.path().join("excess.kdl"), "").unwrap();
	let fifo = temp.path().join("pipe.xs");
	assert!(Command::new("mkfifo")
		.arg(&fifo)
		.status()
		.unwrap()
		.success());
	let mut workspace = Workspace::open(temp.path()).unwrap();
	let (send, receive) = mpsc::channel();
	let worker = thread::spawn(move || {
		let read = workspace.read("pipe.xs");
		let overlay = workspace.set_overlay("pipe.xs", "draft");
		send
			.send((read, overlay, workspace.sources().len()))
			.unwrap();
	});
	let (read, overlay, source_count) = receive
		.recv_timeout(Duration::from_secs(5))
		.expect("source read or overlay blocked");
	worker.join().unwrap();
	assert_io_kind(read.unwrap_err(), std::io::ErrorKind::InvalidInput);
	assert_io_kind(overlay.unwrap_err(), std::io::ErrorKind::InvalidInput);
	assert_eq!(source_count, 0);
}

#[cfg(unix)]
#[test]
fn source_reads_only_need_search_permission_on_directories() {
	use std::os::unix::fs::PermissionsExt as _;

	let temp = tempfile::tempdir().unwrap();
	let ancestor = temp.path().join("search-only");
	let root = ancestor.join("workspace");
	let nested = root.join("nested");
	fs::create_dir_all(&nested).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	let file = nested.join("file.xs");
	fs::write(&file, "contents").unwrap();
	let mut workspace = Workspace::open(&root).unwrap();
	fs::set_permissions(&nested, fs::Permissions::from_mode(0o100)).unwrap();
	fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o100)).unwrap();
	let listing = fs::read_dir(&ancestor);
	let direct_read = fs::read_to_string(&file);
	let workspace_read = workspace.read("nested/file.xs");
	fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o700)).unwrap();
	fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();
	if let Err(error) = listing {
		assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
	}
	assert_eq!(direct_read.unwrap(), "contents");
	let id = workspace_read.unwrap();
	assert_eq!(workspace.sources().source(id).unwrap().text(), "contents");
}

#[test]
fn conflicting_case_variant_overlays_are_rejected() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let lower = workspace.set_overlay("draft.xs", "lower draft").unwrap();
	let upper = workspace.set_overlay("DRAFT.xs", "upper draft").unwrap();
	fs::write(root.join("Draft.xs"), "on disk").unwrap();
	let canonical = match fs::canonicalize(root.join("draft.xs")) {
		Ok(path) => path,
		Err(_) => return,
	};
	if canonical != fs::canonicalize(root.join("DRAFT.xs")).unwrap() {
		return;
	}
	assert_ne!(lower, upper);

	for requested in ["draft.xs", "DRAFT.xs", "Draft.xs"] {
		let error = workspace.read(requested).unwrap_err();
		assert!(
			matches!(&error, WorkspaceError::ConflictingSources { sources, .. } if sources.len() == 2),
			"{error:?}"
		);
	}
	let error = workspace
		.set_overlay("draft.xs", "another draft")
		.unwrap_err();
	assert!(matches!(error, WorkspaceError::ConflictingSources { .. }));
	assert_eq!(workspace.sources().len(), 2);
	assert_eq!(
		workspace.sources().source(lower).unwrap().text(),
		"lower draft"
	);
	assert_eq!(
		workspace.sources().source(upper).unwrap().text(),
		"upper draft"
	);

	assert!(workspace.discard_overlay(upper));
	assert_eq!(workspace.sources().len(), 1);
	assert!(workspace.sources().source(upper).is_none());
	assert!(!workspace.sources_mut().set_text(upper, "ignored"));

	let loaded = workspace.read("draft.xs").unwrap();
	assert_eq!(loaded, lower);
	let source = workspace.sources().source(loaded).unwrap();
	assert_eq!(source.text(), "lower draft");
	assert_eq!(source.disk_text(), Some("on disk"));
}

#[cfg(unix)]
#[test]
fn provisional_overlay_does_not_follow_a_new_symlink() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let provisional = workspace
		.set_overlay("new-file.xs", "virtual draft")
		.unwrap();
	fs::write(root.join("existing.xs"), "existing text").unwrap();
	symlink("existing.xs", root.join("new-file.xs")).unwrap();

	let existing = workspace.read("existing.xs").unwrap();
	assert_ne!(existing, provisional);
	let source = workspace.sources().source(existing).unwrap();
	assert_eq!(source.text(), "existing text");
	let draft = workspace.sources().source(provisional).unwrap();
	assert_eq!(draft.text(), "virtual draft");
	assert_eq!(draft.disk_text(), None);
}

#[test]
fn many_missing_overlays_keep_their_identities() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let mut ids = Vec::new();
	for index in 0..2000 {
		ids.push(
			workspace
				.set_overlay(format!("pending-{index}.xs"), "draft")
				.unwrap(),
		);
	}
	for id in &ids {
		let path = workspace.sources().source(*id).unwrap().path();
		assert_eq!(workspace.sources().id_by_path(path), Some(*id));
		assert_eq!(workspace.sources().source(*id).unwrap().text(), "draft");
	}
	assert_eq!(
		workspace.set_overlay("pending-0.xs", "updated").unwrap(),
		ids[0]
	);
	assert_eq!(
		workspace.sources().source(ids[0]).unwrap().text(),
		"updated"
	);
}

#[cfg(windows)]
#[test]
fn provisional_overlay_reconciliation_handles_long_paths() {
	use std::os::windows::ffi::OsStrExt;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("p");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	let mut relative = PathBuf::new();
	while root.join(&relative).as_os_str().encode_wide().count() < 280 {
		relative.push("a-long-directory-name-for-windows-overlays");
	}
	let directory = root.join(&relative);
	fs::create_dir_all(&directory).unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let lower = relative.join("draft.xs");
	let upper = relative.join("Draft.xs");
	let overlay = workspace.set_overlay(&lower, "draft").unwrap();
	fs::write(root.join(&upper), "on disk").unwrap();
	let canonical_lower = fs::canonicalize(root.join(&lower)).unwrap();
	assert_eq!(
		canonical_lower,
		fs::canonicalize(root.join(&upper)).unwrap()
	);

	let disk = workspace.read(&lower).unwrap();
	assert_eq!(disk, overlay);
	let source = workspace.sources().source(overlay).unwrap();
	assert_eq!(source.text(), "draft");
	assert_eq!(source.disk_text(), Some("on disk"));
}

#[test]
fn discarding_overlay_only_source_does_not_reuse_its_id() {
	let mut sources = SourceSet::new();
	let discarded = sources.insert("draft.xs", "discarded-payload-marker");
	let kept = sources.insert("kept.xs", "kept");
	assert!(sources.discard_overlay(discarded));
	assert!(!format!("{sources:?}").contains("discarded-payload-marker"));
	assert!(!sources.discard_overlay(discarded));
	assert!(!sources.set_text(discarded, "ignored"));
	assert_eq!(sources.len(), 1);
	assert!(sources.source(discarded).is_none());
	assert_eq!(sources.source(kept).unwrap().text(), "kept");

	let replacement = sources.insert("draft.xs", "replacement");
	assert_ne!(replacement, discarded);
	assert_eq!(sources.len(), 2);
}

#[test]
fn provisional_overlay_follows_case_insensitive_parent_rename() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(root.join("src")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let overlay = workspace.set_overlay("src/draft.xs", "draft").unwrap();
	fs::rename(root.join("src"), root.join("other")).unwrap();
	fs::rename(root.join("other"), root.join("Src")).unwrap();
	fs::write(root.join("Src/Draft.xs"), "on disk").unwrap();
	let canonical_lower = match fs::canonicalize(root.join("src/draft.xs")) {
		Ok(path) => path,
		Err(_) => return,
	};
	if canonical_lower != fs::canonicalize(root.join("Src/Draft.xs")).unwrap() {
		return;
	}

	let loaded = workspace.read("src/draft.xs").unwrap();
	assert_eq!(loaded, overlay);
	let source = workspace.sources().source(loaded).unwrap();
	assert_eq!(source.text(), "draft");
	assert_eq!(source.disk_text(), Some("on disk"));

	let updated = workspace
		.set_overlay("src/draft.xs", "updated draft")
		.unwrap();
	assert_eq!(updated, overlay);
	let source = workspace.sources().source(overlay).unwrap();
	assert_eq!(source.text(), "updated draft");
	assert_eq!(source.disk_text(), Some("on disk"));
}

#[test]
fn refreshing_many_loaded_files_keeps_their_ids() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	for index in 0..300 {
		fs::write(root.join(format!("source-{index}.xs")), "source").unwrap();
	}

	let mut workspace = Workspace::open(&root).unwrap();
	let mut ids = Vec::new();
	for index in 0..300 {
		ids.push(workspace.read(format!("source-{index}.xs")).unwrap());
	}
	for (index, id) in ids.iter().enumerate() {
		assert_eq!(workspace.read(format!("source-{index}.xs")).unwrap(), *id);
		assert_eq!(
			workspace.sources().source(*id).unwrap().disk_text(),
			Some("source")
		);
	}
}

#[test]
fn provisional_overlay_follows_parent_only_case_rename() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(root.join("src")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let overlay = workspace.set_overlay("src/Draft.xs", "draft").unwrap();
	fs::rename(root.join("src"), root.join("other")).unwrap();
	fs::rename(root.join("other"), root.join("Src")).unwrap();
	if fs::canonicalize(root.join("src")).ok() != Some(fs::canonicalize(root.join("Src")).unwrap()) {
		return;
	}
	let updated = workspace
		.set_overlay("src/Draft.xs", "updated before saving")
		.unwrap();
	assert_eq!(updated, overlay);
	assert_eq!(workspace.sources().len(), 1);

	fs::write(root.join("Src/Draft.xs"), "on disk").unwrap();
	let loaded = workspace.read("src/Draft.xs").unwrap();
	assert_eq!(loaded, overlay);
	let source = workspace.sources().source(loaded).unwrap();
	assert_eq!(source.text(), "updated before saving");
	assert_eq!(source.disk_text(), Some("on disk"));
}

#[test]
fn disk_backed_overlay_follows_parent_case_rename_while_missing() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::create_dir(root.join("src")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("src/main.xs"), "original disk text").unwrap();
	let mut workspace = Workspace::open(root).unwrap();
	let id = workspace.read("src/main.xs").unwrap();
	assert_eq!(workspace.set_overlay("src/main.xs", "draft").unwrap(), id);

	fs::remove_file(root.join("src/main.xs")).unwrap();
	fs::rename(root.join("src"), root.join("intermediate")).unwrap();
	fs::rename(root.join("intermediate"), root.join("Src")).unwrap();
	if fs::canonicalize(root.join("src")).ok() != Some(fs::canonicalize(root.join("Src")).unwrap()) {
		return;
	}
	assert_eq!(
		workspace
			.set_overlay("Src/main.xs", "updated draft")
			.unwrap(),
		id
	);
	let source = workspace.sources().source(id).unwrap();
	assert_eq!(source.text(), "updated draft");
	assert_eq!(source.disk_text(), Some("original disk text"));

	fs::write(root.join("Src/main.xs"), "saved text").unwrap();
	assert_eq!(workspace.read("Src/main.xs").unwrap(), id);
	let source = workspace.sources().source(id).unwrap();
	assert_eq!(source.text(), "updated draft");
	assert_eq!(source.disk_text(), Some("saved text"));
	assert_eq!(workspace.sources().len(), 1);
}

#[test]
fn open_workspace_follows_a_case_only_root_rename() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let intermediate = temp.path().join("intermediate");
	let renamed = temp.path().join("Project");
	fs::create_dir(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "disk").unwrap();
	let mut workspace = Workspace::open(&root).unwrap();
	let loaded = workspace.read("main.xs").unwrap();
	assert_eq!(workspace.set_overlay("main.xs", "edited").unwrap(), loaded);
	let draft = workspace.set_overlay("draft.xs", "draft").unwrap();

	fs::rename(&root, &intermediate).unwrap();
	fs::rename(&intermediate, &renamed).unwrap();
	if fs::canonicalize(&root).ok() != Some(fs::canonicalize(&renamed).unwrap()) {
		return;
	}

	assert_eq!(
		workspace
			.set_overlay(root.join("draft.xs"), "updated")
			.unwrap(),
		draft
	);
	assert_eq!(workspace.root(), Workspace::open(&renamed).unwrap().root());
	for path in [
		PathBuf::from("main.xs"),
		root.join("main.xs"),
		renamed.join("main.xs"),
	] {
		assert_eq!(workspace.read(path).unwrap(), loaded);
	}
	assert_eq!(workspace.sources().source(loaded).unwrap().text(), "edited");

	fs::write(renamed.join("draft.xs"), "saved").unwrap();
	assert_eq!(workspace.read("draft.xs").unwrap(), draft);
	let source = workspace.sources().source(draft).unwrap();
	assert_eq!(source.text(), "updated");
	assert_eq!(source.disk_text(), Some("saved"));
	assert_eq!(workspace.sources().len(), 2);
}

#[cfg(unix)]
#[test]
fn workspace_root_refresh_does_not_follow_a_replacement_symlink() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let moved = temp.path().join("moved");
	fs::create_dir(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "source").unwrap();
	let mut workspace = Workspace::open(&root).unwrap();
	let old_root = workspace.root().to_path_buf();
	fs::rename(&root, &moved).unwrap();
	symlink(moved, &root).unwrap();
	assert!(matches!(
		workspace.read("main.xs"),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert!(matches!(
		workspace.set_overlay("new.xs", "draft"),
		Err(WorkspaceError::PathEscapes { .. })
	));
	assert_eq!(workspace.root(), old_root);
	assert!(workspace.sources().is_empty());
}

#[test]
fn workspace_rejects_a_different_directory_at_the_same_path() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let moved = temp.path().join("original");
	fs::create_dir(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "original disk").unwrap();
	let mut workspace = Workspace::open(&root).unwrap();
	let canonical = fs::canonicalize(&root).unwrap();
	let id = workspace.read("main.xs").unwrap();
	assert_eq!(
		workspace.set_overlay("main.xs", "original draft").unwrap(),
		id
	);
	let original = workspace.sources().source(id).unwrap().clone();

	fs::rename(&root, &moved).unwrap();
	fs::create_dir(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "replacement disk").unwrap();

	for error in [
		workspace.read("main.xs").unwrap_err(),
		workspace.validate_manifest().unwrap_err(),
		workspace
			.set_overlay("main.xs", "replacement draft")
			.unwrap_err(),
	] {
		assert!(
			matches!(&error, WorkspaceError::Io { path, source }
				if path == &canonical && source.to_string().contains("Reopen the workspace")),
			"{error:?}"
		);
	}
	assert_eq!(workspace.sources().len(), 1);
	let cached = workspace.sources().source(id).unwrap();
	assert_eq!(cached.text(), original.text());
	assert_eq!(cached.disk_text(), original.disk_text());
	assert_eq!(cached.stamp(), original.stamp());

	let mut replacement = Workspace::open(&root).unwrap();
	let replacement_id = replacement.read("main.xs").unwrap();
	assert_eq!(
		replacement.sources().source(replacement_id).unwrap().text(),
		"replacement disk"
	);
	fs::rename(&root, temp.path().join("replacement")).unwrap();
	fs::rename(&moved, &root).unwrap();
	workspace.validate_manifest().unwrap();
	assert_eq!(workspace.read("main.xs").unwrap(), id);
	assert_eq!(
		workspace.sources().source(id).unwrap().text(),
		"original draft"
	);
}

#[test]
fn a_workspace_directory_can_be_moved_between_reads() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let moved = temp.path().join("moved");
	fs::create_dir(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "source").unwrap();
	let mut workspace = Workspace::open(&root).unwrap();
	let id = workspace.read("main.xs").unwrap();
	fs::rename(&root, &moved).unwrap();
	assert_io_kind(
		workspace.read("main.xs").unwrap_err(),
		std::io::ErrorKind::NotFound,
	);
	assert_eq!(workspace.sources().source(id).unwrap().text(), "source");
	fs::rename(&moved, &root).unwrap();
	assert_eq!(workspace.read("main.xs").unwrap(), id);
}

#[test]
fn parent_case_rename_reports_conflicting_same_basename_drafts() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(root.join("src")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let first = workspace
		.set_overlay("src/Draft.xs", "first draft")
		.unwrap();
	let second = workspace
		.set_overlay("src/draft.xs", "second draft")
		.unwrap();
	fs::rename(root.join("src"), root.join("other")).unwrap();
	fs::rename(root.join("other"), root.join("Src")).unwrap();
	fs::write(root.join("Src/Draft.xs"), "on disk").unwrap();
	let canonical = match fs::canonicalize(root.join("src/Draft.xs")) {
		Ok(path) => path,
		Err(_) => return,
	};
	if canonical != fs::canonicalize(root.join("Src/Draft.xs")).unwrap() {
		return;
	}
	assert_ne!(first, second);

	let error = workspace.read("src/Draft.xs").unwrap_err();
	assert!(
		matches!(&error, WorkspaceError::ConflictingSources { sources, .. } if sources.len() == 2),
		"{error:?}"
	);
}

#[cfg(unix)]
#[test]
fn provisional_overlay_does_not_follow_a_replaced_ancestor_symlink() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(root.join("src/subdir")).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let provisional = workspace
		.set_overlay("src/subdir/draft.xs", "unsaved draft")
		.unwrap();
	fs::rename(root.join("src"), root.join("old-src")).unwrap();
	fs::create_dir_all(root.join("replacement/subdir")).unwrap();
	fs::write(root.join("replacement/subdir/Draft.xs"), "other directory").unwrap();
	symlink("replacement", root.join("src")).unwrap();

	let loaded = workspace.read("replacement/subdir/Draft.xs").unwrap();
	assert_ne!(loaded, provisional);
	assert_eq!(
		workspace.sources().source(loaded).unwrap().text(),
		"other directory"
	);
	assert_eq!(
		workspace.sources().source(provisional).unwrap().text(),
		"unsaved draft"
	);
}

#[test]
fn unchanged_reads_ignore_unrelated_pending_overlays() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join("excess.kdl"), "").unwrap();
	fs::write(root.join("main.xs"), "on disk").unwrap();

	let mut workspace = Workspace::open(&root).unwrap();
	let main = workspace.read("main.xs").unwrap();
	for index in 0..400 {
		workspace
			.set_overlay(format!("pending-{index}.xs"), "draft")
			.unwrap();
	}
	for _ in 0..100 {
		assert_eq!(workspace.read("main.xs").unwrap(), main);
	}
	assert_eq!(workspace.sources().len(), 401);
}
