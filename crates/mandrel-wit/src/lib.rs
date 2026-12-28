//! WIT world loading, description, and validation for Mandrel.
//!
//! An Mandrel program is checked against, and compiled for, a single WIT world. This crate owns the
//! representation of that world:
//!
//! - [`WitSource`], one WIT file;
//! - [`WitPackage`], all files of one WIT package;
//! - [`WitPackages`], the root package plus its dependency packages, which is what
//!   [`mandrel-artifact`](https://docs.rs/mandrel-artifact) stores so a runtime can reconstruct the
//!   world without depending on the compiler;
//! - [`World`], a resolved world together with its source packages;
//! - [`ResolvedWorld`], a resolved world without sources, including one inferred from a component
//!   binary, with structural comparison ([`ResolvedWorld::differences`]) for validation.
//!
//! Type mapping between Mandrel types and WIT types belongs here as the semantics and code
//! generation slices land.

mod component_interface;
mod metadata;

pub use metadata::{WIT_METADATA_SECTION, WIT_METADATA_VERSION};

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::{
	fs,
	io::{self, Read as _},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use wasmparser::{BinaryReaderError, ComponentExternalKind, Parser, Payload};
use wit_parser::decoding::{decode, DecodedWasm};
use wit_parser::{
	Enum, Flags, Function, FunctionKind, Handle, Interface, InterfaceId, Record, Resolve, Result_,
	SourceMap, Tuple, Type, TypeDefKind, TypeId, TypeOwner, UnresolvedPackageGroup, Variant,
	World as ParsedWorld, WorldId, WorldItem, WorldKey,
};

/// One WIT source file: a logical name and its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitSource {
	name: String,
	contents: String,
}

impl WitSource {
	/// Creates a WIT source from a logical name and its text.
	pub fn new(name: impl Into<String>, contents: impl Into<String>) -> Self {
		Self {
			name: name.into(),
			contents: contents.into(),
		}
	}

	/// Returns the logical name of the source, used in diagnostics.
	pub fn name(&self) -> &str {
		&self.name
	}

	/// Returns the text of the source.
	pub fn contents(&self) -> &str {
		&self.contents
	}
}

/// All source files of one WIT package.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitPackage {
	sources: Vec<WitSource>,
}

impl WitPackage {
	/// Creates a package from its source files.
	pub fn new(sources: impl IntoIterator<Item = WitSource>) -> Self {
		Self {
			sources: sources.into_iter().collect(),
		}
	}

	/// Creates a package consisting of one source file.
	pub fn single(source: WitSource) -> Self {
		Self {
			sources: vec![source],
		}
	}

	/// Returns the source files of the package.
	pub fn sources(&self) -> &[WitSource] {
		&self.sources
	}

	/// Returns whether the package has no source files.
	pub fn is_empty(&self) -> bool {
		self.sources.is_empty()
	}

	/// Consumes the package, returning its source files.
	pub fn into_sources(self) -> Vec<WitSource> {
		self.sources
	}
}

/// A root WIT package and the dependency packages it may refer to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitPackages {
	root: WitPackage,
	dependencies: Vec<WitPackage>,
}

impl WitPackages {
	/// Creates a package set from a root package and its dependencies.
	pub fn new(root: WitPackage, dependencies: impl IntoIterator<Item = WitPackage>) -> Self {
		Self {
			root,
			dependencies: dependencies.into_iter().collect(),
		}
	}

	/// Creates a package set with a one-file root package and no dependencies.
	pub fn single(source: WitSource) -> Self {
		Self::new(WitPackage::single(source), [])
	}

	/// Returns the root package.
	pub fn root(&self) -> &WitPackage {
		&self.root
	}

	/// Returns the dependency packages.
	pub fn dependencies(&self) -> &[WitPackage] {
		&self.dependencies
	}

	/// Consumes the package set, returning its root package and dependencies.
	pub fn into_parts(self) -> (WitPackage, Vec<WitPackage>) {
		(self.root, self.dependencies)
	}
}

/// The broad kind of a top-level import or export in a WIT world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldItemKind {
	/// A freestanding function.
	Function,
	/// An interface, imported or exported as a unit.
	Interface,
	/// A type exported from the world.
	Type,
	/// Any other or unrecognised item kind.
	Other,
}

/// A resolved WIT world.
///
/// This is the semantic content of a world without its source files or package paths. Two
/// resolved worlds can come from different resolves (for example, the artifact's declared world
/// and the world inferred from a compiled component) and still describe the same interface.
#[derive(Clone, Debug)]
pub struct ResolvedWorld {
	resolve: Resolve,
	id: WorldId,
}

impl ResolvedWorld {
	/// Infers the WIT world of a WebAssembly component from its component type.
	///
	/// The input must be a binary WebAssembly component. A WIT package encoded as wasm is rejected
	/// with [`WorldError::NotAComponent`].
	/// Two imports or two exports with the same normalized name cannot be represented in WIT.
	pub fn from_component(component: &[u8]) -> Result<Self, WorldError> {
		if !is_component_binary(component)? {
			return Err(WorldError::NotAComponent);
		}
		let inference_input = component_interface::scope_package_docs(component)?;
		let decoded = match decode(&inference_input) {
			Ok(DecodedWasm::WitPackage(..)) => return Err(WorldError::NotAComponent),
			Ok(DecodedWasm::Component(resolve, id)) => Ok(Self { resolve, id }),
			Err(error) => Err(error),
		};
		check_component_interface(component)?;
		let decoded =
			match decoded {
				Ok(world) => world,
				Err(error) => component_interface::recover_resource_reexports(&inference_input)?
					.ok_or_else(|| WorldError::Component {
						message: format!("{error:#}"),
					})?,
			};
		component_interface::check_repeated_interfaces(component, &decoded)?;
		Ok(decoded)
	}

	/// Returns the resolved package and world arena.
	pub fn resolve(&self) -> &Resolve {
		&self.resolve
	}

	/// Returns the id of the selected world in [`ResolvedWorld::resolve`].
	pub fn id(&self) -> WorldId {
		self.id
	}

	/// Returns the selected world as described by `wit-parser`.
	pub fn parsed(&self) -> &ParsedWorld {
		&self.resolve.worlds[self.id]
	}

	/// Returns the WIT name of the selected world.
	///
	/// For a world inferred from a component this is a synthetic name, not a name from a WIT
	/// package, so comparisons ignore it.
	pub fn name(&self) -> &str {
		&self.parsed().name
	}

	/// Returns the names and kinds of the world's top-level imports.
	pub fn import_kinds(&self) -> Vec<(String, WorldItemKind)> {
		self.item_kinds(&self.parsed().imports)
	}

	/// Returns the names and kinds of the world's top-level exports.
	pub fn export_kinds(&self) -> Vec<(String, WorldItemKind)> {
		self.item_kinds(&self.parsed().exports)
	}

	fn item_kinds(
		&self,
		items: &indexmap::IndexMap<WorldKey, WorldItem>,
	) -> Vec<(String, WorldItemKind)> {
		items
			.iter()
			.map(|(key, item)| (self.resolve.name_world_key(key), world_item_kind(item)))
			.collect()
	}

	/// Compares this world with `other` by interface shape.
	///
	/// Imports and exports are matched by name and kind; functions are compared by kind, parameter
	/// names and types, and result type; interfaces are compared by their types and functions.
	/// Type definitions are compared structurally, so the comparison does not depend on arena ids,
	/// package paths, docs, spans, stability annotations, or the synthetic world and package names
	/// of a component-inferred world.
	///
	/// External IDs are semantic host-binding names and are compared wherever WIT permits them.
	///
	/// Returns one human-readable description per difference; an empty list means the worlds are
	/// equivalent.
	pub fn differences(&self, other: &ResolvedWorld) -> Vec<String> {
		let mut state = CompareState {
			a: world_identities(&self.resolve, self.id),
			b: world_identities(&other.resolve, other.id),
			..CompareState::default()
		};
		compare_world(&self.resolve, &other.resolve, self.id, other.id, &mut state);
		state.differences
	}

	/// Returns whether `other` describes the same world interface as this one.
	pub fn is_equivalent(&self, other: &ResolvedWorld) -> bool {
		self.differences(other).is_empty()
	}
}

/// A resolved WIT world together with the packages it was parsed from.
#[derive(Clone, Debug)]
pub struct World {
	resolved: ResolvedWorld,
	packages: WitPackages,
}

impl World {
	/// Parses a single in-memory WIT source as the root package and selects its only world.
	pub fn from_source(
		name: impl Into<String>,
		contents: impl Into<String>,
	) -> Result<Self, WorldError> {
		Self::from_packages(WitPackages::single(WitSource::new(name, contents)))
	}

	/// Reads a single WIT file from disk as the root package and selects its only world.
	pub fn from_file(path: impl AsRef<Path>) -> Result<Self, WorldError> {
		let source = read_wit_file(path.as_ref())?;
		Self::from_packages(WitPackages::single(source))
	}

	/// Reads a WIT package directory and its `deps/` packages from disk.
	///
	/// The root package is every top-level `*.wit` file in `path`. Each entry in `path/deps` is a
	/// dependency package: a directory of `*.wit` files or a single `*.wit` file. Dependency
	/// directories are collected recursively, including their own `deps/` directories, with visited
	/// canonical paths preventing symlink cycles. Source aliases are deduplicated within each
	/// package, and standalone aliases to directory package sources are skipped. Other files in
	/// `deps/` (including binary-encoded WIT packages) are ignored.
	/// A present `deps` entry must resolve to a readable directory.
	pub fn from_dir(path: impl AsRef<Path>) -> Result<Self, WorldError> {
		let root = path.as_ref();
		let mut visited_dirs = HashSet::from([canonical_wit_path(root)?]);
		let mut directory_sources = HashSet::new();
		let root_package = read_package_dir(root, &mut directory_sources)?;
		let mut entries = Vec::new();
		collect_deps_dir(
			&root.join("deps"),
			&mut visited_dirs,
			&mut directory_sources,
			&mut entries,
		)?;
		// Keep package order while letting directory packages claim their sources first.
		let mut dependencies = Vec::new();
		let mut standalone_sources = HashSet::new();
		for entry in entries {
			match entry {
				DependencyEntry::Package(package) => dependencies.push(package),
				DependencyEntry::File { path, canonical } => {
					if !directory_sources.contains(&canonical) && standalone_sources.insert(canonical) {
						dependencies.push(WitPackage::single(read_wit_file(&path)?));
					}
				}
			}
		}
		Self::from_packages(WitPackages::new(root_package, dependencies))
	}

	/// Parses a root package and its dependency packages and selects the root package's only world.
	///
	/// Dependencies are resolved by `wit-parser`, which topologically orders them before resolving
	/// the root package. A root package with no world, or with more than one world, is rejected.
	pub fn from_packages(packages: WitPackages) -> Result<Self, WorldError> {
		let root = parse_package(packages.root())?;
		let mut dependencies = Vec::with_capacity(packages.dependencies().len());
		for dependency in packages.dependencies() {
			dependencies.push(parse_package(dependency)?);
		}

		let mut resolve = Resolve::new();
		let root_id = resolve
			.push_groups(root, dependencies)
			.map_err(|error| WorldError::Resolve {
				name: "WIT package graph".to_owned(),
				message: format!("{error:#}"),
			})?;
		let id = resolve
			.select_world(&[root_id], None)
			.map_err(|error| WorldError::SelectWorld {
				message: format!("{error:#}"),
			})?;

		Ok(Self {
			resolved: ResolvedWorld { resolve, id },
			packages,
		})
	}

	/// Returns the resolved world, without its source packages.
	pub fn resolved(&self) -> &ResolvedWorld {
		&self.resolved
	}

	/// Returns the resolved package and world arena.
	pub fn resolve(&self) -> &Resolve {
		self.resolved.resolve()
	}

	/// Returns the id of the selected world in [`World::resolve`].
	pub fn id(&self) -> WorldId {
		self.resolved.id()
	}

	/// Returns the selected world as described by `wit-parser`.
	pub fn parsed(&self) -> &ParsedWorld {
		self.resolved.parsed()
	}

	/// Returns the WIT name of the selected world.
	pub fn name(&self) -> &str {
		self.resolved.name()
	}

	/// Returns the root package and dependencies this world was parsed from.
	pub fn packages(&self) -> &WitPackages {
		&self.packages
	}

	/// Returns the packages as an owned value, suitable for storing in an artifact.
	pub fn to_packages(&self) -> WitPackages {
		self.packages.clone()
	}
}

fn parse_package(package: &WitPackage) -> Result<UnresolvedPackageGroup, WorldError> {
	if package.is_empty() {
		return Err(WorldError::EmptyPackage);
	}
	let mut map = SourceMap::default();
	for source in package.sources() {
		map.push_str(source.name(), source.contents());
	}
	let label = package
		.sources()
		.first()
		.map(|source| source.name().to_owned())
		.unwrap_or_else(|| "WIT package".to_owned());
	map.parse().map_err(|(map, error)| WorldError::Resolve {
		name: label,
		message: error.render(&map),
	})
}

fn read_wit_file(path: &Path) -> Result<WitSource, WorldError> {
	let contents = read_regular_text(path).map_err(|source| WorldError::Io {
		path: path.to_path_buf(),
		source,
	})?;
	Ok(WitSource::new(source_name(path), contents))
}

fn read_regular_text(path: &Path) -> io::Result<String> {
	let not_regular = || io::Error::new(io::ErrorKind::InvalidInput, "expected a regular WIT file");
	if !fs::metadata(path)?.is_file() {
		return Err(not_regular());
	}
	#[cfg(unix)]
	let mut file = {
		use rustix::fs::{open, Mode, OFlags};
		// If the entry changes after the metadata check, opening a special file must not block.
		let descriptor = open(
			path,
			OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
			Mode::empty(),
		)?;
		fs::File::from(descriptor)
	};
	#[cfg(not(unix))]
	let mut file = fs::File::open(path)?;
	if !file.metadata()?.is_file() {
		return Err(not_regular());
	}
	let mut contents = String::new();
	file.read_to_string(&mut contents)?;
	Ok(contents)
}

enum DependencyEntry {
	Package(WitPackage),
	File { path: PathBuf, canonical: PathBuf },
}

fn collect_deps_dir(
	deps_dir: &Path,
	visited_dirs: &mut HashSet<PathBuf>,
	directory_sources: &mut HashSet<PathBuf>,
	dependencies: &mut Vec<DependencyEntry>,
) -> Result<(), WorldError> {
	match fs::symlink_metadata(deps_dir) {
		Ok(_) => {}
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
		Err(source) => {
			return Err(WorldError::Io {
				path: deps_dir.to_path_buf(),
				source,
			});
		}
	}
	for entry in read_dir_sorted(deps_dir)? {
		let entry_path = entry.path();
		let has_wit_extension = entry_path
			.extension()
			.and_then(|extension| extension.to_str())
			== Some("wit");
		let io_error = |source| WorldError::Io {
			path: entry_path.clone(),
			source,
		};
		let metadata = fs::symlink_metadata(&entry_path).map_err(io_error)?;
		let metadata = if metadata.is_symlink() {
			match fs::metadata(&entry_path) {
				Ok(metadata) => metadata,
				Err(error)
					if !has_wit_extension
						&& matches!(
							error.kind(),
							io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
						) =>
				{
					continue
				}
				Err(source) => return Err(io_error(source)),
			}
		} else {
			metadata
		};
		if !metadata.is_dir() && !has_wit_extension {
			continue;
		}
		let canonical = canonical_wit_path(&entry_path)?;
		if metadata.is_dir() {
			if !visited_dirs.insert(canonical) {
				continue;
			}
			let package = read_package_dir(&entry_path, directory_sources)?;
			collect_deps_dir(
				&entry_path.join("deps"),
				visited_dirs,
				directory_sources,
				dependencies,
			)?;
			dependencies.push(DependencyEntry::Package(package));
		} else {
			dependencies.push(DependencyEntry::File {
				path: entry_path,
				canonical,
			});
		}
	}
	Ok(())
}

fn read_package_dir(
	dir: &Path,
	directory_sources: &mut HashSet<PathBuf>,
) -> Result<WitPackage, WorldError> {
	let mut sources = Vec::new();
	let mut package_sources = HashSet::new();
	for entry in read_dir_sorted(dir)? {
		let path = entry.path();
		if path.extension().and_then(|extension| extension.to_str()) != Some("wit") {
			continue;
		}
		let metadata = fs::metadata(&path).map_err(|source| WorldError::Io {
			path: path.clone(),
			source,
		})?;
		if metadata.is_dir() {
			continue;
		}
		if package_sources.insert(canonical_wit_path(&path)?) {
			sources.push(read_wit_file(&path)?);
		}
	}
	if sources.is_empty() {
		return Err(WorldError::EmptyPackage);
	}
	directory_sources.extend(package_sources);
	Ok(WitPackage::new(sources))
}

fn canonical_wit_path(path: &Path) -> Result<PathBuf, WorldError> {
	fs::canonicalize(path).map_err(|source| WorldError::Io {
		path: path.to_path_buf(),
		source,
	})
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<std::fs::DirEntry>, WorldError> {
	let mut entries = std::fs::read_dir(dir)
		.map_err(|source| WorldError::Io {
			path: dir.to_path_buf(),
			source,
		})?
		.collect::<io::Result<Vec<_>>>()
		.map_err(|source| WorldError::Io {
			path: dir.to_path_buf(),
			source,
		})?;
	entries.sort_by_key(|entry| entry.file_name());
	Ok(entries)
}

fn source_name(path: &Path) -> String {
	path
		.file_name()
		.and_then(|name| name.to_str())
		.map(ToOwned::to_owned)
		.unwrap_or_else(|| path.display().to_string())
}

// ---------------------------------------------------------------------------
// Structural comparison
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CompareState {
	type_shapes: HashMap<(TypeId, TypeId), bool>,
	differences: Vec<String>,
	a: WorldIdentities,
	b: WorldIdentities,
}

type WorldBindings = BTreeSet<(&'static str, String)>;

#[derive(Default)]
struct WorldIdentities {
	interfaces: HashMap<InterfaceId, WorldBindings>,
	types: HashMap<TypeId, WorldBindings>,
}

#[derive(Debug, PartialEq, Eq)]
struct ResourceIdentity<'a> {
	owner: ResourceOwner<'a>,
	name: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
enum ResourceOwner<'a> {
	Bound(&'a WorldBindings),
	Fallback(String),
}

impl CompareState {
	fn differ(&mut self, message: String) {
		self.differences.push(message);
	}
}

fn world_identities(resolve: &Resolve, world: WorldId) -> WorldIdentities {
	let mut identities = WorldIdentities::default();
	let parsed = &resolve.worlds[world];
	for (direction, items) in [("import", &parsed.imports), ("export", &parsed.exports)] {
		for (key, item) in items {
			let name = resolve.name_world_key(key);
			match item {
				WorldItem::Interface { id, .. } => {
					identities
						.interfaces
						.entry(*id)
						.or_default()
						.insert((direction, name));
				}
				WorldItem::Type { id, .. } => {
					identities
						.types
						.entry(*id)
						.or_default()
						.insert((direction, name));
				}
				WorldItem::Function(_) => {}
			}
		}
	}
	identities
}

/// Identifies a resource by its owner's world bindings and its declared name.
fn resource_identity<'a>(
	resolve: &'a Resolve,
	type_id: TypeId,
	identities: &'a WorldIdentities,
) -> Option<ResourceIdentity<'a>> {
	let definition = &resolve.types[type_id];
	if !matches!(definition.kind, TypeDefKind::Resource) {
		return None;
	}
	let name = definition.name.as_deref()?;
	let owner = match &definition.owner {
		TypeOwner::Interface(id) => identities
			.interfaces
			.get(id)
			.map(ResourceOwner::Bound)
			.unwrap_or_else(|| {
				ResourceOwner::Fallback(resolve.id_of(*id).unwrap_or_else(|| {
					format!(
						"anonymous-interface:{}",
						resolve.interfaces[*id].name.as_deref().unwrap_or("?")
					)
				}))
			}),
		TypeOwner::World(_) => identities
			.types
			.get(&type_id)
			.map(ResourceOwner::Bound)
			.unwrap_or_else(|| ResourceOwner::Fallback(format!("world:{name}"))),
		TypeOwner::None => ResourceOwner::Fallback(format!("unowned:{name}")),
	};
	Some(ResourceIdentity { owner, name })
}

fn resource_types_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: TypeId,
	right: TypeId,
	state: &mut CompareState,
) -> bool {
	let left_identity = resource_identity(a, left, &state.a);
	let right_identity = resource_identity(b, right, &state.b);
	match (left_identity, right_identity) {
		(Some(left), Some(right)) => left == right,
		(None, None) => true,
		_ => false,
	}
}

fn is_component_binary(bytes: &[u8]) -> Result<bool, WorldError> {
	match Parser::new(0).parse_all(bytes).next() {
		Some(Ok(Payload::Version { encoding, .. })) => Ok(encoding == wasmparser::Encoding::Component),
		Some(Err(error)) => Err(WorldError::Component {
			message: format!("failed to parse WebAssembly header: {error}"),
		}),
		_ => Ok(false),
	}
}

fn check_component_interface(bytes: &[u8]) -> Result<(), WorldError> {
	use wasmparser::ComponentExternalKind::{Func, Instance, Type};

	let parse_error = |error: BinaryReaderError| WorldError::Component {
		message: format!("failed to read component interface: {error}"),
	};
	let unsupported = |direction, name, kind: ComponentExternalKind| WorldError::Component {
		message: format!(
			"{direction} `{name}` has kind {} which WIT cannot represent",
			kind.desc()
		),
	};
	let duplicate = |direction, name| WorldError::Component {
		message: format!("duplicate {direction} `{name}`"),
	};
	let mut seen_imports = HashSet::new();
	let mut seen_exports = HashSet::new();
	let mut depth = 1;
	for payload in Parser::new(0).parse_all(bytes) {
		match payload.map_err(parse_error)? {
			Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => depth += 1,
			Payload::End(_) => depth -= 1,
			Payload::ComponentImportSection(imports) if depth == 1 => {
				for import in imports {
					let import = import.map_err(parse_error)?;
					let kind = import.ty.kind();
					if !matches!(kind, Func | Instance | Type) {
						return Err(unsupported("import", import.name.name, kind));
					}
					if !seen_imports.insert(import.name.full_name()) {
						return Err(duplicate("import", import.name.full_name()));
					}
				}
			}
			Payload::ComponentExportSection(exports) if depth == 1 => {
				for export in exports {
					let export = export.map_err(parse_error)?;
					if !matches!(export.kind, Func | Instance) {
						return Err(unsupported("export", export.name.name, export.kind));
					}
					if !seen_exports.insert(export.name.full_name()) {
						return Err(duplicate("export", export.name.full_name()));
					}
				}
			}
			_ => {}
		}
	}
	Ok(())
}

fn world_item_kind(item: &WorldItem) -> WorldItemKind {
	match item {
		WorldItem::Function(_) => WorldItemKind::Function,
		WorldItem::Interface { .. } => WorldItemKind::Interface,
		WorldItem::Type { .. } => WorldItemKind::Type,
	}
}

fn compare_world(
	a: &Resolve,
	b: &Resolve,
	world_a: WorldId,
	world_b: WorldId,
	state: &mut CompareState,
) {
	let left = &a.worlds[world_a];
	let right = &b.worlds[world_b];
	compare_world_items(a, b, "import", &left.imports, &right.imports, state);
	compare_world_items(a, b, "export", &left.exports, &right.exports, state);
}

fn compare_world_items(
	a: &Resolve,
	b: &Resolve,
	direction: &str,
	left: &indexmap::IndexMap<WorldKey, WorldItem>,
	right: &indexmap::IndexMap<WorldKey, WorldItem>,
	state: &mut CompareState,
) {
	let left_named = left
		.iter()
		.map(|(key, item)| (a.name_world_key(key), key, item))
		.collect::<Vec<_>>();
	let right_named = right
		.iter()
		.map(|(key, item)| (b.name_world_key(key), key, item))
		.collect::<Vec<_>>();
	let right_by_name = right_named
		.iter()
		.map(|(name, key, item)| (name.as_str(), (*key, *item)))
		.collect::<HashMap<_, _>>();
	let left_names = left_named
		.iter()
		.map(|(name, _, _)| name.as_str())
		.collect::<HashSet<_>>();

	for (name, key, item_a) in &left_named {
		let Some((key_b, item_b)) = right_by_name.get(name.as_str()).copied() else {
			state.differ(format!("missing {direction} `{name}`"));
			continue;
		};
		let label = format!("{direction} `{name}`");
		if world_item_implements_id(a, key, item_a) != world_item_implements_id(b, key_b, item_b) {
			state.differ(format!("{label} has a different implements interface"));
			continue;
		}
		compare_world_item(a, b, item_a, item_b, &label, state);
	}
	for (name, _, _) in &right_named {
		if !left_names.contains(name.as_str()) {
			state.differ(format!("unexpected {direction} `{name}`"));
		}
	}
}

fn world_item_implements_id(resolve: &Resolve, key: &WorldKey, item: &WorldItem) -> Option<String> {
	resolve
		.implements_interface(key, item)
		.and_then(|id| resolve.id_of(id))
}

fn compare_world_item(
	a: &Resolve,
	b: &Resolve,
	item_a: &WorldItem,
	item_b: &WorldItem,
	label: &str,
	state: &mut CompareState,
) {
	if world_item_external_id(a, item_a) != world_item_external_id(b, item_b) {
		state.differ(format!("{label} has a different external id"));
		return;
	}
	match (item_a, item_b) {
		(
			WorldItem::Interface {
				id: interface_a, ..
			},
			WorldItem::Interface {
				id: interface_b, ..
			},
		) => compare_interface(a, b, *interface_a, *interface_b, label, state),
		(WorldItem::Function(function_a), WorldItem::Function(function_b)) => {
			if !function_equivalent(a, b, function_a, function_b, state) {
				state.differ(format!("{label} has a different signature"));
			}
		}
		(WorldItem::Type { id: type_a, .. }, WorldItem::Type { id: type_b, .. }) => {
			if !type_declaration_equivalent(a, b, *type_a, *type_b, state) {
				state.differ(format!("{label} has a different type"));
			}
		}
		_ => state.differ(format!("{label} has a different kind")),
	}
}

fn compare_interface(
	a: &Resolve,
	b: &Resolve,
	interface_a: InterfaceId,
	interface_b: InterfaceId,
	label: &str,
	state: &mut CompareState,
) {
	let left: &Interface = &a.interfaces[interface_a];
	let right: &Interface = &b.interfaces[interface_b];

	for (name, type_a) in &left.types {
		match right.types.get(name) {
			Some(type_b) => {
				if !type_declaration_equivalent(a, b, *type_a, *type_b, state) {
					state.differ(format!("{label} type `{name}` differs"));
				}
			}
			None => state.differ(format!("{label} is missing type `{name}`")),
		}
	}
	for name in right.types.keys() {
		if !left.types.contains_key(name) {
			state.differ(format!("{label} has unexpected type `{name}`"));
		}
	}

	for (name, function_a) in &left.functions {
		match right.functions.get(name) {
			Some(function_b) => {
				if !function_equivalent(a, b, function_a, function_b, state) {
					state.differ(format!(
						"{label} function `{name}` has a different signature"
					));
				}
			}
			None => state.differ(format!("{label} is missing function `{name}`")),
		}
	}
	for name in right.functions.keys() {
		if !left.functions.contains_key(name) {
			state.differ(format!("{label} has unexpected function `{name}`"));
		}
	}
}

fn world_item_external_id<'a>(resolve: &'a Resolve, item: &'a WorldItem) -> Option<&'a str> {
	match item {
		WorldItem::Interface { external_id, .. } => external_id.as_deref(),
		WorldItem::Function(function) => function.external_id.as_deref(),
		WorldItem::Type { id, .. } => resolve.types[*id].external_id.as_deref(),
	}
}

fn function_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Function,
	right: &Function,
	state: &mut CompareState,
) -> bool {
	if left.name != right.name || left.external_id != right.external_id {
		return false;
	}
	if !function_kind_equivalent(a, b, &left.kind, &right.kind, state) {
		return false;
	}
	if left.params.len() != right.params.len() {
		return false;
	}
	for (param_a, param_b) in left.params.iter().zip(right.params.iter()) {
		if param_a.name != param_b.name || !type_equivalent(a, b, &param_a.ty, &param_b.ty, state) {
			return false;
		}
	}
	option_type_equivalent(a, b, left.result.as_ref(), right.result.as_ref(), state)
}

fn function_kind_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &FunctionKind,
	right: &FunctionKind,
	state: &mut CompareState,
) -> bool {
	use FunctionKind::{
		AsyncFreestanding, AsyncMethod, AsyncStatic, Constructor, Freestanding, Getter, Method,
		MethodGetter, MethodSetter, Setter, Static, StaticGetter, StaticSetter,
	};
	match (left, right) {
		(Freestanding, Freestanding)
		| (AsyncFreestanding, AsyncFreestanding)
		| (Getter, Getter)
		| (Setter, Setter) => true,
		(Method(x), Method(y))
		| (AsyncMethod(x), AsyncMethod(y))
		| (MethodGetter(x), MethodGetter(y))
		| (MethodSetter(x), MethodSetter(y))
		| (Static(x), Static(y))
		| (AsyncStatic(x), AsyncStatic(y))
		| (StaticGetter(x), StaticGetter(y))
		| (StaticSetter(x), StaticSetter(y))
		| (Constructor(x), Constructor(y)) => type_equivalent(a, b, &Type::Id(*x), &Type::Id(*y), state),
		_ => false,
	}
}

fn option_type_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: Option<&Type>,
	right: Option<&Type>,
	state: &mut CompareState,
) -> bool {
	match (left, right) {
		(None, None) => true,
		(Some(left), Some(right)) => type_equivalent(a, b, left, right, state),
		_ => false,
	}
}

fn type_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Type,
	right: &Type,
	state: &mut CompareState,
) -> bool {
	match (unalias(a, *left), unalias(b, *right)) {
		(Type::Id(left), Type::Id(right)) => type_shape_equivalent(a, b, left, right, state),
		(Type::Id(_), _) | (_, Type::Id(_)) => false,
		(left, right) => left == right,
	}
}

fn unalias(resolve: &Resolve, mut ty: Type) -> Type {
	while let Type::Id(id) = ty
		&& let TypeDefKind::Type(target) = resolve.types[id].kind
	{
		ty = target;
	}
	ty
}

fn type_declaration_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: TypeId,
	right: TypeId,
	state: &mut CompareState,
) -> bool {
	let left_def = &a.types[left];
	let right_def = &b.types[right];
	left_def.name == right_def.name
		&& left_def.external_id == right_def.external_id
		&& type_equivalent(a, b, &Type::Id(left), &Type::Id(right), state)
}

fn type_shape_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: TypeId,
	right: TypeId,
	state: &mut CompareState,
) -> bool {
	let pair = (left, right);
	if let Some(&equivalent) = state.type_shapes.get(&pair) {
		return equivalent;
	}
	state.type_shapes.insert(pair, true);
	let equivalent = match (&a.types[left].kind, &b.types[right].kind) {
		(TypeDefKind::Resource, TypeDefKind::Resource) => {
			resource_types_equivalent(a, b, left, right, state)
		}
		(left_kind, right_kind) => type_def_kind_equivalent(a, b, left_kind, right_kind, state),
	};
	state.type_shapes.insert(pair, equivalent);
	equivalent
}

fn type_def_kind_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &TypeDefKind,
	right: &TypeDefKind,
	state: &mut CompareState,
) -> bool {
	match (left, right) {
		(TypeDefKind::Record(left), TypeDefKind::Record(right)) => {
			record_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Handle(left), TypeDefKind::Handle(right)) => {
			handle_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Flags(left), TypeDefKind::Flags(right)) => flags_equivalent(left, right),
		(TypeDefKind::Tuple(left), TypeDefKind::Tuple(right)) => {
			tuple_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Variant(left), TypeDefKind::Variant(right)) => {
			variant_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Enum(left), TypeDefKind::Enum(right)) => enum_equivalent(left, right),
		(TypeDefKind::Option(left), TypeDefKind::Option(right))
		| (TypeDefKind::List(left), TypeDefKind::List(right)) => {
			type_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Result(left), TypeDefKind::Result(right)) => {
			result_equivalent(a, b, left, right, state)
		}
		(TypeDefKind::Map(left_key, left_value), TypeDefKind::Map(right_key, right_value)) => {
			type_equivalent(a, b, left_key, right_key, state)
				&& type_equivalent(a, b, left_value, right_value, state)
		}
		(
			TypeDefKind::FixedLengthList(left, left_len),
			TypeDefKind::FixedLengthList(right, right_len),
		) => left_len == right_len && type_equivalent(a, b, left, right, state),
		(TypeDefKind::Future(left), TypeDefKind::Future(right))
		| (TypeDefKind::Stream(left), TypeDefKind::Stream(right)) => {
			option_type_equivalent(a, b, left.as_ref(), right.as_ref(), state)
		}
		_ => false,
	}
}

fn record_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Record,
	right: &Record,
	state: &mut CompareState,
) -> bool {
	left.fields.len() == right.fields.len()
		&& left
			.fields
			.iter()
			.zip(right.fields.iter())
			.all(|(field_a, field_b)| {
				field_a.name == field_b.name && type_equivalent(a, b, &field_a.ty, &field_b.ty, state)
			})
}

fn handle_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Handle,
	right: &Handle,
	state: &mut CompareState,
) -> bool {
	match (left, right) {
		(Handle::Own(left), Handle::Own(right)) | (Handle::Borrow(left), Handle::Borrow(right)) => {
			type_equivalent(a, b, &Type::Id(*left), &Type::Id(*right), state)
		}
		_ => false,
	}
}

fn flags_equivalent(left: &Flags, right: &Flags) -> bool {
	left.flags.len() == right.flags.len()
		&& left
			.flags
			.iter()
			.zip(right.flags.iter())
			.all(|(flag_a, flag_b)| flag_a.name == flag_b.name)
}

fn tuple_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Tuple,
	right: &Tuple,
	state: &mut CompareState,
) -> bool {
	left.types.len() == right.types.len()
		&& left
			.types
			.iter()
			.zip(right.types.iter())
			.all(|(type_a, type_b)| type_equivalent(a, b, type_a, type_b, state))
}

fn variant_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Variant,
	right: &Variant,
	state: &mut CompareState,
) -> bool {
	left.cases.len() == right.cases.len()
		&& left
			.cases
			.iter()
			.zip(right.cases.iter())
			.all(|(case_a, case_b)| {
				case_a.name == case_b.name
					&& option_type_equivalent(a, b, case_a.ty.as_ref(), case_b.ty.as_ref(), state)
			})
}

fn enum_equivalent(left: &Enum, right: &Enum) -> bool {
	left.cases.len() == right.cases.len()
		&& left
			.cases
			.iter()
			.zip(right.cases.iter())
			.all(|(case_a, case_b)| case_a.name == case_b.name)
}

fn result_equivalent(
	a: &Resolve,
	b: &Resolve,
	left: &Result_,
	right: &Result_,
	state: &mut CompareState,
) -> bool {
	option_type_equivalent(a, b, left.ok.as_ref(), right.ok.as_ref(), state)
		&& option_type_equivalent(a, b, left.err.as_ref(), right.err.as_ref(), state)
}

/// Errors from reading, resolving, decoding, or selecting a WIT world.
#[derive(Debug, Error)]
pub enum WorldError {
	/// A WIT package supplied to the resolver had no source files.
	#[error("a WIT package has no source files")]
	EmptyPackage,
	/// A WIT file or directory could not be read.
	#[error("failed to read WIT source {path}")]
	Io {
		/// The path that could not be read.
		path: PathBuf,
		/// The underlying I/O error.
		#[source]
		source: io::Error,
	},
	/// A WIT package failed to parse or resolve.
	#[error("failed to resolve WIT source {name}: {message}")]
	Resolve {
		/// The logical name of the package or failing source.
		name: String,
		/// The rendered resolver error.
		message: String,
	},
	/// The packages did not identify exactly one world in the root package.
	#[error("failed to select a single WIT world: {message}")]
	SelectWorld {
		/// The rendered selection error.
		message: String,
	},
	/// A component binary could not be decoded to infer its WIT world.
	#[error("failed to infer the WIT world from the component: {message}")]
	Component {
		/// The rendered decoder error.
		message: String,
	},
	/// The binary was not a WebAssembly component.
	#[error("the bytes are not a WebAssembly component")]
	NotAComponent,
	/// Embedded component WIT metadata was missing where required, duplicated, or malformed.
	#[error("invalid embedded WIT metadata: {message}")]
	Metadata {
		/// The rendered metadata error.
		message: String,
	},
}
