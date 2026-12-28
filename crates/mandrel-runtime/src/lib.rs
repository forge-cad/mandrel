//! Embeddable wasmtime host for compiled Mandrel programs.
//!
//! This crate is the library an application embeds to run Mandrel: a CAD document, a game, or the
//! thin `mandrel-runtime` process binary all use the same API.
//!
//! - [`Runtime`] owns a configured wasmtime [`Engine`] (with the component model enabled) and
//!   compiles and validates an [`Artifact`] into a [`CompiledProgram`].
//! - [`CompiledProgram`] instantiates the component against an embedder-built
//!   [`wasmtime::component::Linker`] and an embedder-owned host state value.
//! - [`Session`] is the live store and instance: it calls exports with typed Rust values or
//!   dynamic [`wasmtime::component::Val`]s, and exposes the host state. Keeping a session
//!   alive is what preserves state across calls (a REPL, for example).
//!
//! # Store configuration
//!
//! Engine settings live on the wasmtime [`Config`]; store settings (initial fuel, epoch deadline,
//! memory limiter) live on the [`Store`] and must be in place before the guest runs its start
//! function. Use [`CompiledProgram::instantiate_in`] or [`Runtime::instantiate_in`] to hand over a
//! caller-built store. [`CompiledProgram::instantiate`] is the fresh default-store shortcut.
//!
//! # World validation
//!
//! [`Runtime::compile`] requires the component to carry embedded Mandrel WIT metadata (the
//! `mandrel-wit` custom section, produced by `WitPackages::embed_in_component`). It resolves that
//! metadata and compares it structurally with the world declared in the artifact, checks exact
//! top-level names, kinds, `implements` targets, interface members, and external IDs, and then
//! type-checks the component's signatures against the declared world. Any mismatch is rejected
//! before instantiation.
//! [`Runtime::compile_unverified`] is the explicit opt-out for components without embedded
//! metadata: it checks only top-level import/export names and kinds and marks the program
//! [`WorldValidation::TopLevelOnly`].
//!
//! The crate re-exports the pinned [`wasmtime`] version so embedders build linkers and host
//! functions against the same engine the runtime was compiled with. Process policy (argv, stdio,
//! WASI defaults, exit codes) is not part of this library; the `mandrel-runtime` binary is a thin
//! consumer of it.
//!
//! ```
//! use mandrel_runtime::{Artifact, Runtime};
//!
//! # fn demo(artifact: &Artifact) -> Result<(), mandrel_runtime::RuntimeError> {
//! let runtime = Runtime::new()?;
//! let linker = runtime.linker::<()>();
//! let mut session = runtime.instantiate(artifact, &linker, ())?;
//! let (sum,): (i32,) = session.call_typed("add", (2, 3))?;
//! assert_eq!(sum, 5);
//! # Ok(())
//! # }
//! ```

pub use wasmtime;

pub use mandrel_artifact::{Artifact, ArtifactError};
pub use mandrel_wit::{
	ResolvedWorld, WitPackage, WitPackages, WitSource, World, WorldError, WorldItemKind,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use thiserror::Error;
use wasm_encoder::{ComponentExternName as EncoderExternName, ComponentSectionId, Encode};
use wasmparser::{
	BinaryReader, ComponentExternName, ComponentExternalKind, ComponentTypeRef, FromReader, Parser,
	Payload,
};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{
	Component, ComponentNamedList, Instance, Lift, Linker, Lower, TypedFunc, Val,
};
use wasmtime::{Config, Engine, Store};
use wit_parser::{Resolve, World as ParsedWorld, WorldItem, WorldKey};

mod resource_binding;

/// How strongly a compiled program's WIT world was checked against its component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldValidation {
	/// The component's actual interface conformed to the artifact's declared world.
	Verified,
	/// Only top-level import/export names and kinds were checked, by explicit request through
	/// [`Runtime::compile_unverified`].
	TopLevelOnly,
}

/// A configured wasmtime engine that compiles and instantiates Mandrel artifacts.
#[derive(Clone)]
pub struct Runtime {
	engine: Engine,
}

impl Runtime {
	/// Creates a runtime with wasmtime's default configuration plus the component model and
	/// support for binding annotations and canonical names.
	pub fn new() -> Result<Self, RuntimeError> {
		let mut config = Config::new();
		config
			.wasm_component_model_implements(true)
			.wasm_component_model_canonical_names(true);
		Self::with_config(config)
	}

	/// Creates a runtime from a caller-supplied wasmtime configuration.
	///
	/// The component model is always enabled; every other engine setting (fuel consumption, epoch
	/// interruption, compilation strategy) is the caller's choice. Settings that live on the store
	/// (initial fuel, epoch deadline, memory limiter) are applied to a caller-built store and passed
	/// to [`CompiledProgram::instantiate_in`] or [`Runtime::instantiate_in`].
	pub fn with_config(mut config: Config) -> Result<Self, RuntimeError> {
		config.wasm_component_model(true);
		let engine = Engine::new(&config).map_err(RuntimeError::Engine)?;
		Ok(Self { engine })
	}

	/// Returns the underlying wasmtime engine.
	pub fn engine(&self) -> &Engine {
		&self.engine
	}

	/// Creates an empty component linker bound to this runtime's engine.
	///
	/// Register the host's WIT imports on it before instantiating a [`CompiledProgram`].
	pub fn linker<T: 'static>(&self) -> Linker<T> {
		Linker::new(&self.engine)
	}

	/// Compiles an artifact's component and verifies it against the artifact's declared world,
	/// without instantiating it.
	///
	/// The component must carry embedded Mandrel WIT metadata (`mandrel-wit` custom section). The
	/// embedded world and external IDs are compared with the declared world, the component's exact
	/// top-level interface and member inventory is checked, and its signatures and resource
	/// identities are checked against the declared world.
	///
	/// Returns [`RuntimeError::MissingWorldMetadata`] if the metadata section is absent,
	/// [`RuntimeError::InvalidWorldMetadata`] if it cannot be decoded or resolved,
	/// [`RuntimeError::ComponentInterface`] if signatures or resource identities disagree with the
	/// declared world, and [`RuntimeError::WorldMismatch`] if the embedded metadata, names, kinds,
	/// interface members, `implements` targets, or external IDs disagree with the declared world.
	pub fn compile(&self, artifact: &Artifact) -> Result<CompiledProgram, RuntimeError> {
		let declared = artifact.world()?;
		let component =
			Component::new(&self.engine, artifact.component()).map_err(RuntimeError::Compile)?;
		let binary = component_binary(artifact.component())?;

		let embedded = WitPackages::embedded_in_component(binary.as_ref())
			.map_err(RuntimeError::InvalidWorldMetadata)?
			.ok_or(RuntimeError::MissingWorldMetadata)?;
		let embedded_world =
			World::from_packages(embedded).map_err(RuntimeError::InvalidWorldMetadata)?;
		let differences = declared.resolved().differences(embedded_world.resolved());
		if !differences.is_empty() {
			return Err(RuntimeError::WorldMismatch { differences });
		}

		let index = DeclaredWorldIndex::new(declared.resolved());
		let inventory = top_level_inventory(binary.as_ref())?;
		let mut differences = top_level_differences(&inventory, declared.resolved());
		differences.extend(component_contract_differences(
			&self.engine,
			&component,
			&inventory,
			&index,
		));
		if !differences.is_empty() {
			return Err(RuntimeError::WorldMismatch { differences });
		}

		let normalized = normalize_component_names(binary.as_ref(), &index)?;
		wit_component::targets(declared.resolve(), declared.id(), &normalized, false).map_err(
			|error| RuntimeError::ComponentInterface {
				message: format!("{error:#}"),
			},
		)?;
		resource_binding::check_resource_identities(&normalized, declared.resolved())?;

		Ok(CompiledProgram {
			engine: self.engine.clone(),
			component,
			world: declared,
			inventory,
			validation: WorldValidation::Verified,
		})
	}

	/// Compiles an artifact with only a top-level import/export name-and-kind check.
	///
	/// This is the explicit opt-out from deep world validation. The returned program reports
	/// [`WorldValidation::TopLevelOnly`]; mismatches in top-level names or kinds are still rejected.
	pub fn compile_unverified(&self, artifact: &Artifact) -> Result<CompiledProgram, RuntimeError> {
		let declared = artifact.world()?;
		let component =
			Component::new(&self.engine, artifact.component()).map_err(RuntimeError::Compile)?;
		let binary = component_binary(artifact.component())?;
		let inventory = top_level_inventory(binary.as_ref())?;
		let differences = top_level_differences(&inventory, declared.resolved());
		if !differences.is_empty() {
			return Err(RuntimeError::WorldMismatch { differences });
		}
		Ok(CompiledProgram {
			engine: self.engine.clone(),
			component,
			world: declared,
			inventory,
			validation: WorldValidation::TopLevelOnly,
		})
	}

	/// Compiles, validates, and instantiates an artifact in one step with a fresh store.
	pub fn instantiate<T: 'static>(
		&self,
		artifact: &Artifact,
		linker: &Linker<T>,
		state: T,
	) -> Result<Session<T>, RuntimeError> {
		self.compile(artifact)?.instantiate(linker, state)
	}

	/// Compiles, validates, and instantiates an artifact in one step with a caller-built store.
	///
	/// The store must have been created from this runtime's engine (for example with
	/// `Store::new(runtime.engine(), state)`). Configure fuel, epoch deadlines, and limiters on it
	/// before calling this method.
	pub fn instantiate_in<T: 'static>(
		&self,
		artifact: &Artifact,
		store: Store<T>,
		linker: &Linker<T>,
	) -> Result<Session<T>, RuntimeError> {
		self.compile(artifact)?.instantiate_in(store, linker)
	}

	/// Compiles with top-level-only validation and instantiates in one step with a fresh store.
	pub fn instantiate_unverified<T: 'static>(
		&self,
		artifact: &Artifact,
		linker: &Linker<T>,
		state: T,
	) -> Result<Session<T>, RuntimeError> {
		self
			.compile_unverified(artifact)?
			.instantiate(linker, state)
	}
}

/// A compiled component, its declared WIT world, and the validation level it was compiled with.
pub struct CompiledProgram {
	engine: Engine,
	component: Component,
	world: World,
	inventory: ComponentInventory,
	validation: WorldValidation,
}

impl CompiledProgram {
	/// Returns the WIT world declared by the artifact.
	pub fn world(&self) -> &World {
		&self.world
	}

	/// Returns the compiled wasmtime component.
	pub fn component(&self) -> &Component {
		&self.component
	}

	/// Returns the names Wasmtime uses to link the top-level imports, in binary order.
	pub fn imports(&self) -> impl ExactSizeIterator<Item = (&str, WorldItemKind)> {
		self
			.inventory
			.imports
			.iter()
			.map(|item| (item.binding_name.as_str(), item.kind))
	}

	/// Returns the names Wasmtime uses to look up the top-level exports, in binary order.
	pub fn exports(&self) -> impl ExactSizeIterator<Item = (&str, WorldItemKind)> {
		self
			.inventory
			.exports
			.iter()
			.map(|item| (item.binding_name.as_str(), item.kind))
	}

	/// Returns how the component's world was checked against the declared world.
	pub fn validation(&self) -> WorldValidation {
		self.validation
	}

	/// Instantiates the program with `linker`, a fresh store holding `state`, and fresh defaults.
	///
	/// For fuel, epoch deadlines, or store limiters, build the store yourself and call
	/// [`CompiledProgram::instantiate_in`].
	pub fn instantiate<T: 'static>(
		&self,
		linker: &Linker<T>,
		state: T,
	) -> Result<Session<T>, RuntimeError> {
		self.instantiate_in(Store::new(&self.engine, state), linker)
	}

	/// Instantiates the program in a caller-built store.
	///
	/// The store must have been created from this program's runtime engine; otherwise
	/// [`RuntimeError::EngineMismatch`] is returned. The store may carry initial fuel, an epoch
	/// deadline, and a limiter that are in effect while the guest's start function runs.
	pub fn instantiate_in<T: 'static>(
		&self,
		mut store: Store<T>,
		linker: &Linker<T>,
	) -> Result<Session<T>, RuntimeError> {
		if !Engine::same(store.engine(), &self.engine) {
			return Err(RuntimeError::EngineMismatch);
		}
		let instance = linker
			.instantiate(&mut store, &self.component)
			.map_err(RuntimeError::Instantiate)?;
		Ok(Session { store, instance })
	}

	/// Instantiates the program with an empty linker and `state`.
	///
	/// This succeeds only for programs whose component has no imports.
	pub fn instantiate_without_imports<T: 'static>(
		&self,
		state: T,
	) -> Result<Session<T>, RuntimeError> {
		let linker = Linker::new(&self.engine);
		self.instantiate(&linker, state)
	}
}

/// A live component instance and its host state.
///
/// A session preserves the guest's memory, globals and host state between calls; dropping it
/// tears the instance down. Calling exports requires `&mut self`, so a session is the unit of
/// mutable execution state (a REPL or a running script).
pub struct Session<T: 'static> {
	store: Store<T>,
	instance: Instance,
}

impl<T: 'static> Session<T> {
	/// Calls a function export with statically typed values.
	///
	/// `Params` and `Results` are wasmtime's component value tuples; a single result is returned as
	/// a one-element tuple. The associated `Lift`/`Lower` implementations check the component
	/// signature against the Rust types.
	pub fn call_typed<Params, Results>(
		&mut self,
		function: &str,
		params: Params,
	) -> Result<Results, RuntimeError>
	where
		Params: ComponentNamedList + Lower,
		Results: ComponentNamedList + Lift,
	{
		let typed: TypedFunc<Params, Results> = self
			.instance
			.get_typed_func(&mut self.store, function)
			.map_err(|source| RuntimeError::Export {
				name: function.to_owned(),
				source,
			})?;
		typed
			.call(&mut self.store, params)
			.map_err(|source| RuntimeError::Call {
				name: function.to_owned(),
				source,
			})
	}

	/// Calls a function export with dynamically typed component values.
	///
	/// `results` must have one slot for each result of the export. This is the entry point for
	/// hosts and REPLs that carry values as data rather than generated Rust types.
	pub fn call_dynamic(
		&mut self,
		function: &str,
		params: &[Val],
		results: &mut [Val],
	) -> Result<(), RuntimeError> {
		let func = self
			.instance
			.get_func(&mut self.store, function)
			.ok_or_else(|| RuntimeError::MissingExport {
				name: function.to_owned(),
			})?;
		func
			.call(&mut self.store, params, results)
			.map_err(|source| RuntimeError::Call {
				name: function.to_owned(),
				source,
			})
	}

	/// Returns the component instance.
	pub fn instance(&self) -> &Instance {
		&self.instance
	}

	/// Returns the wasmtime store, for APIs that need direct access to it.
	pub fn store(&self) -> &Store<T> {
		&self.store
	}

	/// Returns the wasmtime store mutably, for APIs that need direct access to it (for example to
	/// add fuel between calls).
	pub fn store_mut(&mut self) -> &mut Store<T> {
		&mut self.store
	}

	/// Returns the embedder-owned host state.
	pub fn state(&self) -> &T {
		self.store.data()
	}

	/// Returns the embedder-owned host state mutably.
	pub fn state_mut(&mut self) -> &mut T {
		self.store.data_mut()
	}
}

fn component_binary(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, RuntimeError> {
	// `wit-parser` and the metadata reader need the binary form, while wasmtime also accepts
	// text-format components.
	wat::parse_bytes(bytes).map_err(|error| RuntimeError::InvalidComponent {
		message: format!("{error:#}"),
	})
}

/// Returns the WIT kind corresponding to a Wasmtime component item.
///
/// Wasmtime reports a world-level resource import/export as [`ComponentItem::Resource`], while the
/// WIT model classifies it as a type item.
pub fn component_item_kind(item: &ComponentItem) -> WorldItemKind {
	match item {
		ComponentItem::ComponentFunc(_) => WorldItemKind::Function,
		ComponentItem::ComponentInstance(_) => WorldItemKind::Interface,
		ComponentItem::Type(_) | ComponentItem::Resource(_) => WorldItemKind::Type,
		_ => WorldItemKind::Other,
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TopLevelItem {
	binding_name: String,
	full_name: String,
	kind: WorldItemKind,
	implements: Option<String>,
	external_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ComponentInventory {
	imports: Vec<TopLevelItem>,
	exports: Vec<TopLevelItem>,
}

fn top_level_inventory(binary: &[u8]) -> Result<ComponentInventory, RuntimeError> {
	let mut inventory = ComponentInventory::default();
	let mut depth = 0usize;
	for payload in Parser::new(0).parse_all(binary) {
		let payload = payload.map_err(|error| RuntimeError::InvalidComponent {
			message: format!("failed to parse component sections: {error}"),
		})?;
		match payload {
			Payload::Version { .. } if depth == 0 => depth = 1,
			Payload::ModuleSection { .. } | Payload::ComponentSection { .. } if depth > 0 => {
				depth += 1;
			}
			Payload::End(_) => depth = depth.saturating_sub(1),
			Payload::ComponentImportSection(reader) if depth == 1 => {
				for import in reader {
					let import = import.map_err(|error| RuntimeError::InvalidComponent {
						message: format!("failed to parse component import: {error}"),
					})?;
					let kind = match import.ty {
						ComponentTypeRef::Instance(_) => WorldItemKind::Interface,
						ComponentTypeRef::Func(_) => WorldItemKind::Function,
						ComponentTypeRef::Type(_) => WorldItemKind::Type,
						ComponentTypeRef::Module(_)
						| ComponentTypeRef::Component(_)
						| ComponentTypeRef::Value(_) => WorldItemKind::Other,
					};
					inventory.imports.push(TopLevelItem {
						binding_name: import.name.name.to_owned(),
						full_name: import.name.full_name().into_owned(),
						kind,
						implements: import.name.full_implements().map(Cow::into_owned),
						external_id: import.name.external_id.map(str::to_owned),
					});
				}
			}
			Payload::ComponentExportSection(reader) if depth == 1 => {
				for export in reader {
					let export = export.map_err(|error| RuntimeError::InvalidComponent {
						message: format!("failed to parse component export: {error}"),
					})?;
					let kind = match export.kind {
						ComponentExternalKind::Instance => WorldItemKind::Interface,
						ComponentExternalKind::Func => WorldItemKind::Function,
						ComponentExternalKind::Type => WorldItemKind::Type,
						ComponentExternalKind::Module
						| ComponentExternalKind::Component
						| ComponentExternalKind::Value => WorldItemKind::Other,
					};
					inventory.exports.push(TopLevelItem {
						binding_name: export.name.name.to_owned(),
						full_name: export.name.full_name().into_owned(),
						kind,
						implements: export.name.full_implements().map(Cow::into_owned),
						external_id: export.name.external_id.map(str::to_owned),
					});
				}
			}
			_ => {}
		}
	}
	Ok(inventory)
}

struct DeclaredWorldIndex<'a> {
	resolve: &'a Resolve,
	world: &'a ParsedWorld,
	imports: HashMap<String, (&'a WorldKey, &'a WorldItem)>,
	exports: HashMap<String, (&'a WorldKey, &'a WorldItem)>,
}

impl<'a> DeclaredWorldIndex<'a> {
	fn new(declared: &'a ResolvedWorld) -> Self {
		let resolve = declared.resolve();
		let world = declared.parsed();
		let imports = world
			.imports
			.iter()
			.map(|(key, item)| (resolve.name_world_key(key), (key, item)))
			.collect::<HashMap<_, _>>();
		let exports = world
			.exports
			.iter()
			.map(|(key, item)| (resolve.name_world_key(key), (key, item)))
			.collect::<HashMap<_, _>>();
		Self {
			resolve,
			world,
			imports,
			exports,
		}
	}

	fn items(&self, import: bool) -> &HashMap<String, (&'a WorldKey, &'a WorldItem)> {
		if import {
			&self.imports
		} else {
			&self.exports
		}
	}

	fn item(&self, import: bool, name: &str) -> Option<(&'a WorldKey, &'a WorldItem)> {
		self.items(import).get(name).copied()
	}

	fn wire_name(
		&self,
		import: bool,
		actual: &ComponentExternName<'_>,
	) -> Option<(String, Option<String>)> {
		let actual_name = actual.full_name();
		let (key, item) = self.item(import, actual_name.as_ref())?;
		let expected_implements = world_item_implements_id(self.resolve, key, item);
		if actual.full_implements().as_deref() != expected_implements.as_deref() {
			return None;
		}
		Some((actual_name.into_owned(), expected_implements))
	}
}

fn world_item_external_id<'a>(resolve: &'a Resolve, item: &'a WorldItem) -> Option<&'a str> {
	match item {
		WorldItem::Interface { external_id, .. } => external_id.as_deref(),
		WorldItem::Function(function) => function.external_id.as_deref(),
		WorldItem::Type { id, .. } => resolve.types[*id].external_id.as_deref(),
	}
}

fn world_item_implements_id(resolve: &Resolve, key: &WorldKey, item: &WorldItem) -> Option<String> {
	resolve
		.implements_interface(key, item)
		.and_then(|id| resolve.id_of(id))
}

fn component_contract_differences(
	engine: &Engine,
	component: &Component,
	inventory: &ComponentInventory,
	index: &DeclaredWorldIndex<'_>,
) -> Vec<String> {
	let resolve = index.resolve;
	let world = index.world;
	let mut differences = Vec::new();
	let import_inventory = inventory
		.imports
		.iter()
		.map(|item| (item.full_name.as_str(), item))
		.collect::<HashMap<_, _>>();
	let export_inventory = inventory
		.exports
		.iter()
		.map(|item| (item.full_name.as_str(), item))
		.collect::<HashMap<_, _>>();

	for (import, actual_by_name) in [(true, &import_inventory), (false, &export_inventory)] {
		let direction = if import { "import" } else { "export" };
		let declared_items = if import {
			&world.imports
		} else {
			&world.exports
		};
		for (key, item) in declared_items {
			let name = resolve.name_world_key(key);
			let Some(actual) = actual_by_name.get(name.as_str()) else {
				continue;
			};
			if actual.external_id.as_deref() != world_item_external_id(resolve, item) {
				differences.push(format!("{direction} `{name}` has a different external id"));
			}
			if actual.implements != world_item_implements_id(resolve, key, item) {
				differences.push(format!(
					"{direction} `{name}` has a different implements interface"
				));
			}
		}
	}

	let component_type = component.component_type();
	for (import, actual_items) in [
		(true, component_type.imports(engine).collect::<Vec<_>>()),
		(false, component_type.exports(engine).collect::<Vec<_>>()),
	] {
		let direction = if import { "import" } else { "export" };
		let actual_instances = actual_items
			.into_iter()
			.filter_map(|(_, item)| match item.ty {
				ComponentItem::ComponentInstance(instance) => Some(instance),
				_ => None,
			});
		let declared_interfaces = if import {
			&inventory.imports[..]
		} else {
			&inventory.exports[..]
		}
		.iter()
		.filter(|item| item.kind == WorldItemKind::Interface);

		for (actual_item, instance) in declared_interfaces.zip(actual_instances) {
			let Some((_, WorldItem::Interface { id, .. })) = index.item(import, &actual_item.full_name)
			else {
				continue;
			};
			let interface = &resolve.interfaces[*id];
			let label = format!("{direction} `{}`", actual_item.full_name);

			let mut expected = Vec::with_capacity(interface.types.len() + interface.functions.len());
			expected.extend(
				interface
					.types
					.keys()
					.map(|name| (name.clone(), WorldItemKind::Type)),
			);
			expected.extend(
				interface
					.functions
					.keys()
					.map(|name| (name.clone(), WorldItemKind::Function)),
			);
			let actual_members = instance
				.exports(engine)
				.map(|(name, item)| (name.to_owned(), component_item_kind(&item.ty)))
				.collect::<Vec<_>>();
			compare_interface_members(&label, &expected, &actual_members, &mut differences);

			for (item_name, item) in instance.exports(engine) {
				let expected_external_id = if let Some(type_id) = interface.types.get(item_name) {
					Some(resolve.types[*type_id].external_id.as_deref())
				} else {
					interface
						.functions
						.get(item_name)
						.map(|function| function.external_id.as_deref())
				};
				if let Some(expected) = expected_external_id
					&& item.external_id != expected
				{
					differences.push(format!(
						"{label} item `{item_name}` has a different external id"
					));
				}
			}
		}
	}

	differences
}

fn compare_interface_members(
	label: &str,
	expected: &[(String, WorldItemKind)],
	actual: &[(String, WorldItemKind)],
	differences: &mut Vec<String>,
) {
	let actual_by_name = actual
		.iter()
		.map(|(name, kind)| (name.as_str(), *kind))
		.collect::<HashMap<_, _>>();
	let expected_names = expected
		.iter()
		.map(|(name, _)| name.as_str())
		.collect::<HashSet<_>>();
	for (name, expected_kind) in expected {
		match actual_by_name.get(name.as_str()) {
			None => differences.push(format!("{label} is missing member `{name}`")),
			Some(actual_kind) if actual_kind != expected_kind => {
				differences.push(format!("{label} member `{name}` has a different kind"));
			}
			Some(_) => {}
		}
	}
	for (name, _) in actual {
		if !expected_names.contains(name.as_str()) {
			differences.push(format!("{label} has unexpected member `{name}`"));
		}
	}
}

fn invalid_component_error(message: impl Into<String>) -> RuntimeError {
	RuntimeError::InvalidComponent {
		message: message.into(),
	}
}

fn rewrite_extern_name(
	original: &ComponentExternName<'_>,
	target_name: String,
	target_implements: Option<String>,
) -> (EncoderExternName<'static>, bool) {
	let differs = original.name != target_name
		|| original.implements != target_implements.as_deref()
		|| original.version_suffix.is_some();
	let name = EncoderExternName {
		name: Cow::Owned(target_name),
		implements: target_implements.map(Cow::Owned),
		version_suffix: None,
		external_id: original.external_id.map(|id| Cow::Owned(id.to_owned())),
	};
	(name, differs)
}

fn rewrite_import_section(
	payload: &[u8],
	index: &DeclaredWorldIndex<'_>,
) -> Result<Option<Vec<u8>>, RuntimeError> {
	let mut reader = BinaryReader::new(payload, 0);
	let count = reader
		.read_var_u32()
		.map_err(|error| invalid_component_error(format!("invalid import count: {error}")))?;
	let mut body = Vec::new();
	let mut changed = false;
	for _ in 0..count {
		let name = ComponentExternName::from_reader(&mut reader)
			.map_err(|error| invalid_component_error(format!("invalid import name: {error}")))?;
		let after_name = reader.original_position() as usize;
		let _ty = ComponentTypeRef::from_reader(&mut reader)
			.map_err(|error| invalid_component_error(format!("invalid import type: {error}")))?;
		let end = reader.original_position() as usize;
		let remainder = payload
			.get(after_name..end)
			.ok_or_else(|| invalid_component_error("component import exceeds its section"))?;
		let (target_name, target_implements) = index.wire_name(true, &name).ok_or_else(|| {
			invalid_component_error(format!(
				"component import `{}` does not match the declared world",
				name.full_name()
			))
		})?;
		let (new_name, differs) = rewrite_extern_name(&name, target_name, target_implements);
		changed |= differs;
		new_name.encode(&mut body);
		body.extend_from_slice(remainder);
	}
	if !changed {
		return Ok(None);
	}
	let mut rewritten = Vec::with_capacity(body.len() + 5);
	count.encode(&mut rewritten);
	rewritten.extend_from_slice(&body);
	Ok(Some(rewritten))
}

fn rewrite_export_section(
	payload: &[u8],
	index: &DeclaredWorldIndex<'_>,
) -> Result<Option<Vec<u8>>, RuntimeError> {
	let mut reader = BinaryReader::new(payload, 0);
	let count = reader
		.read_var_u32()
		.map_err(|error| invalid_component_error(format!("invalid export count: {error}")))?;
	let mut body = Vec::new();
	let mut changed = false;
	for _ in 0..count {
		let name = ComponentExternName::from_reader(&mut reader)
			.map_err(|error| invalid_component_error(format!("invalid export name: {error}")))?;
		let after_name = reader.original_position() as usize;
		let _kind = ComponentExternalKind::from_reader(&mut reader)
			.map_err(|error| invalid_component_error(format!("invalid export kind: {error}")))?;
		let _index = reader
			.read_var_u32()
			.map_err(|error| invalid_component_error(format!("invalid export index: {error}")))?;
		let has_type = reader
			.read_u8()
			.map_err(|error| invalid_component_error(format!("invalid export type marker: {error}")))?;
		match has_type {
			0 => {}
			1 => {
				let _ty = ComponentTypeRef::from_reader(&mut reader)
					.map_err(|error| invalid_component_error(format!("invalid export type: {error}")))?;
			}
			other => {
				return Err(invalid_component_error(format!(
					"invalid export type marker {other}"
				)));
			}
		}
		let end = reader.original_position() as usize;
		let remainder = payload
			.get(after_name..end)
			.ok_or_else(|| invalid_component_error("component export exceeds its section"))?;
		let (target_name, target_implements) = index.wire_name(false, &name).ok_or_else(|| {
			invalid_component_error(format!(
				"component export `{}` does not match the declared world",
				name.full_name()
			))
		})?;
		let (new_name, differs) = rewrite_extern_name(&name, target_name, target_implements);
		changed |= differs;
		new_name.encode(&mut body);
		body.extend_from_slice(remainder);
	}
	if !changed {
		return Ok(None);
	}
	let mut rewritten = Vec::with_capacity(body.len() + 5);
	count.encode(&mut rewritten);
	rewritten.extend_from_slice(&body);
	Ok(Some(rewritten))
}

fn normalize_component_names(
	binary: &[u8],
	index: &DeclaredWorldIndex<'_>,
) -> Result<Vec<u8>, RuntimeError> {
	if !binary.starts_with(&wasm_encoder::Component::HEADER) {
		return Err(invalid_component_error(
			"expected a binary WebAssembly component",
		));
	}
	let mut output = Vec::with_capacity(binary.len());
	output.extend_from_slice(&wasm_encoder::Component::HEADER);
	let mut position = wasm_encoder::Component::HEADER.len();
	while position < binary.len() {
		let section_start = position;
		let id = binary[position];
		position += 1;
		let mut reader = BinaryReader::new(&binary[position..], position as u64);
		let size = reader.read_var_u32().map_err(|error| {
			invalid_component_error(format!("invalid component section size: {error}"))
		})? as usize;
		let payload_start = reader.original_position() as usize;
		let payload_end = payload_start
			.checked_add(size)
			.ok_or_else(|| invalid_component_error("component section size overflow"))?;
		if payload_end > binary.len() {
			return Err(invalid_component_error(
				"component section exceeds the binary",
			));
		}
		let payload = &binary[payload_start..payload_end];
		let rewritten = if id == u8::from(ComponentSectionId::Import) {
			rewrite_import_section(payload, index)?
		} else if id == u8::from(ComponentSectionId::Export) {
			rewrite_export_section(payload, index)?
		} else {
			None
		};
		if let Some(rewritten) = rewritten {
			output.push(id);
			(rewritten.len() as u32).encode(&mut output);
			output.extend_from_slice(&rewritten);
		} else {
			output.extend_from_slice(&binary[section_start..payload_end]);
		}
		position = payload_end;
	}
	Ok(output)
}

fn top_level_differences(inventory: &ComponentInventory, declared: &ResolvedWorld) -> Vec<String> {
	let mut differences = Vec::new();
	let actual_imports = inventory
		.imports
		.iter()
		.map(|item| (item.full_name.clone(), item.kind))
		.collect::<Vec<_>>();
	compare_top_level(
		"import",
		&declared.import_kinds(),
		&actual_imports,
		&mut differences,
	);

	let actual_exports = inventory
		.exports
		.iter()
		.map(|item| (item.full_name.clone(), item.kind))
		.collect::<Vec<_>>();
	compare_top_level(
		"export",
		&declared.export_kinds(),
		&actual_exports,
		&mut differences,
	);
	differences
}

fn compare_top_level(
	direction: &str,
	expected: &[(String, WorldItemKind)],
	actual: &[(String, WorldItemKind)],
	differences: &mut Vec<String>,
) {
	let mut seen = HashSet::new();
	let mut actual_by_name = HashMap::with_capacity(actual.len());
	for (name, kind) in actual {
		if !seen.insert(name.as_str()) {
			differences.push(format!("duplicate {direction} `{name}`"));
		} else {
			actual_by_name.insert(name.as_str(), *kind);
		}
	}
	let expected_names = expected
		.iter()
		.map(|(name, _)| name.as_str())
		.collect::<HashSet<_>>();
	for (name, expected_kind) in expected {
		match actual_by_name.get(name.as_str()) {
			None => differences.push(format!("missing {direction} `{name}`")),
			Some(actual_kind) if actual_kind != expected_kind => {
				differences.push(format!("{direction} `{name}` has a different kind"));
			}
			Some(_) => {}
		}
	}
	for (name, _) in actual {
		if !expected_names.contains(name.as_str()) {
			differences.push(format!("unexpected {direction} `{name}`"));
		}
	}
}

/// Errors from compiling, validating, instantiating, or calling a compiled Mandrel program.
#[derive(Debug, Error)]
pub enum RuntimeError {
	/// The WIT world declared by the artifact could not be resolved.
	#[error(transparent)]
	World(#[from] WorldError),
	/// A strictly compiled component has no embedded Mandrel WIT metadata section.
	#[error(
		"component has no embedded `mandrel-wit` metadata; use the unverified entry points for components without it"
	)]
	MissingWorldMetadata,
	/// The component's embedded WIT metadata could not be read or resolved.
	#[error("invalid embedded WIT metadata")]
	InvalidWorldMetadata(#[source] WorldError),
	/// The component's actual interface does not conform to the declared world.
	#[error("component does not match the declared WIT world: {message}")]
	ComponentInterface {
		/// The formatted component-model validation error.
		message: String,
	},
	/// The component binary could not be inspected for validation.
	#[error("failed to inspect the component for validation: {message}")]
	InvalidComponent {
		/// The parser or normalization error.
		message: String,
	},
	/// The component's world does not match the world declared by the artifact.
	#[error("component world does not match the declared WIT world: {differences:?}")]
	WorldMismatch {
		/// One human-readable description per difference.
		differences: Vec<String>,
	},
	/// A caller-built store was created from a different wasmtime engine.
	#[error("the store was created from a different wasmtime engine than this program's runtime")]
	EngineMismatch,
	/// The wasmtime engine could not be configured.
	#[error("failed to configure the wasmtime engine")]
	Engine(#[source] wasmtime::Error),
	/// The component bytes could not be compiled.
	#[error("failed to compile the component")]
	Compile(#[source] wasmtime::Error),
	/// The component could not be instantiated against the linker.
	#[error("failed to instantiate the component")]
	Instantiate(#[source] wasmtime::Error),
	/// The named export is missing, is not a function, or does not have the requested type.
	#[error("export `{name}` is not a function with the requested type")]
	Export {
		/// The requested export name.
		name: String,
		/// The wasmtime lookup or type error.
		#[source]
		source: wasmtime::Error,
	},
	/// The component has no function export with the requested name.
	#[error("component has no function export `{name}`")]
	MissingExport {
		/// The requested export name.
		name: String,
	},
	/// Calling the export failed, including traps raised by the guest.
	#[error("calling export `{name}` failed")]
	Call {
		/// The called export name.
		name: String,
		/// The wasmtime error or trap.
		#[source]
		source: wasmtime::Error,
	},
}
