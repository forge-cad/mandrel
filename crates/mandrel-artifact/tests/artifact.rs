//! Integration tests for the versioned artifact encoding.

use mandrel_artifact::{Artifact, ArtifactError, FORMAT_VERSION};
use std::fs;

use mandrel_wit::{WitPackage, WitPackages, World};

const ADDER: &str = r#"
package test:adder;

world adder {
    export add: func(a: s32, b: s32) -> s32;
}
"#;

fn sample() -> Artifact {
	let world = World::from_source("world.wit", ADDER).unwrap();
	Artifact::from_world(b"\0asm\x01\0\0\0".to_vec(), &world)
}

#[test]
fn round_trips_through_bytes() {
	let artifact = sample();
	let bytes = artifact.to_bytes().unwrap();
	assert!(bytes.starts_with(b"MNDRART\0"));
	assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 1);

	let decoded = Artifact::from_bytes(&bytes).unwrap();
	assert_eq!(decoded, artifact);
	assert_eq!(decoded.component(), artifact.component());
	assert_eq!(decoded.world().unwrap().name(), "adder");
}

#[test]
fn round_trips_through_a_file() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("program.mandrel-artifact");
	let artifact = sample();
	artifact.write(&path).unwrap();
	assert_eq!(Artifact::read(&path).unwrap(), artifact);
}

#[cfg(unix)]
#[test]
fn reads_an_artifact_through_a_symlink() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("program.mandrel-artifact");
	let alias = temp.path().join("alias.mandrel-artifact");
	let artifact = sample();
	artifact.write(&path).unwrap();
	std::os::unix::fs::symlink(&path, &alias).unwrap();
	assert_eq!(Artifact::read(&alias).unwrap(), artifact);
}

#[test]
fn replaces_an_existing_artifact() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("program.mandrel-artifact");
	let original = sample();
	original.write(&path).unwrap();
	let replacement = Artifact::new(
		b"updated component".to_vec(),
		original.world_packages().clone(),
	);
	replacement.write(&path).unwrap();
	assert_eq!(Artifact::read(&path).unwrap(), replacement);
	assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn replaces_the_destination_entry_and_preserves_regular_file_permissions() {
	use std::os::unix::fs::{symlink, PermissionsExt as _};

	let temp = tempfile::tempdir().unwrap();
	let original = sample();
	let target = temp.path().join("target.artifact");
	original.write(&target).unwrap();
	let path = temp.path().join("program.artifact");
	symlink(&target, &path).unwrap();
	let replacement = Artifact::new(
		b"updated component".to_vec(),
		original.world_packages().clone(),
	);
	replacement.write(&path).unwrap();
	assert!(fs::symlink_metadata(&path).unwrap().is_file());
	assert_eq!(Artifact::read(&path).unwrap(), replacement);
	assert_eq!(Artifact::read(&target).unwrap(), original);

	fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
	original.write(&path).unwrap();
	assert_eq!(
		fs::metadata(&path).unwrap().permissions().mode() & 0o777,
		0o640
	);
}

#[test]
fn rejects_bad_headers_and_payloads() {
	assert!(matches!(
		Artifact::from_bytes(b"").unwrap_err(),
		ArtifactError::Truncated
	));
	assert!(matches!(
		Artifact::from_bytes(b"MNDR").unwrap_err(),
		ArtifactError::Truncated
	));
	assert!(matches!(
		Artifact::from_bytes(b"not-an-artifact").unwrap_err(),
		ArtifactError::BadMagic
	));

	let mut bytes = sample().to_bytes().unwrap();
	let mut wrong_version = bytes[..10].to_vec();
	wrong_version[8..10].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
	assert!(matches!(
		Artifact::from_bytes(&wrong_version).unwrap_err(),
		ArtifactError::UnsupportedVersion { found, .. } if found == FORMAT_VERSION + 1
	));

	bytes.truncate(12);
	assert!(matches!(
		Artifact::from_bytes(&bytes).unwrap_err(),
		ArtifactError::InvalidPayload(_)
	));

	let mut with_trailing = sample().to_bytes().unwrap();
	with_trailing.push(0);
	assert!(matches!(
		Artifact::from_bytes(&with_trailing).unwrap_err(),
		ArtifactError::InvalidPayload(_)
	));
}

#[test]
fn rejects_empty_components() {
	let artifact = Artifact::new(Vec::new(), WitPackages::new(WitPackage::default(), []));
	let bytes = artifact.to_bytes().unwrap();
	assert!(matches!(
		Artifact::from_bytes(&bytes).unwrap_err(),
		ArtifactError::EmptyComponent
	));
}

#[test]
fn empty_component_does_not_replace_an_existing_artifact() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("program.mandrel-artifact");
	let artifact = sample();
	artifact.write(&path).unwrap();
	let original = fs::read(&path).unwrap();
	let empty = Artifact::new(Vec::new(), artifact.world_packages().clone());
	assert!(matches!(
		empty.write(&path),
		Err(ArtifactError::EmptyComponent)
	));
	assert_eq!(fs::read(&path).unwrap(), original);
	assert_eq!(Artifact::read(&path).unwrap(), artifact);
}

#[test]
fn reports_io_errors_with_the_path() {
	let temp = tempfile::tempdir().unwrap();
	let missing = temp.path().join("missing.bin");
	let error = Artifact::read(&missing).unwrap_err();
	assert!(matches!(error, ArtifactError::Read { path, .. } if path == missing));

	let artifact = sample();
	let directory = temp.path();
	let error = artifact.write(directory).unwrap_err();
	assert!(matches!(error, ArtifactError::Write { path, .. } if path == directory));
}

#[test]
fn round_trips_a_directory_world_with_nested_dependencies() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let a = root.join("deps").join("a");
	let b = a.join("deps").join("b");
	fs::create_dir_all(&b).unwrap();
	fs::write(
		root.join("world.wit"),
		r#"
package test:root;
world app {
    import test:a/api@0.1.0;
}
"#,
	)
	.unwrap();
	fs::write(
		a.join("api.wit"),
		r#"
package test:a@0.1.0;
interface api {
    use test:b/types@0.1.0.{item};
    get: func() -> item;
}
"#,
	)
	.unwrap();
	fs::write(
		b.join("types.wit"),
		r#"
package test:b@0.1.0;
interface types {
    type item = u32;
}
"#,
	)
	.unwrap();

	let world = World::from_dir(&root).unwrap();
	assert_eq!(world.packages().dependencies().len(), 2);
	let artifact = Artifact::from_world(b"\0asm".to_vec(), &world);
	let decoded = Artifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
	assert_eq!(decoded.world_packages(), world.packages());
	let restored = decoded.world().unwrap();
	assert!(world.resolved().differences(restored.resolved()).is_empty());
}
