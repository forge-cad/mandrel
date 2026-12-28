mod instance_indices;

use std::{
	borrow::Cow,
	collections::{HashMap, HashSet},
};

use indexmap::IndexMap;
use wasm_encoder::{Component, ComponentExportSection, ComponentImportSection, RawSection};
use wasmparser::{
	component_types::{ComponentAnyTypeId, ComponentEntityType, ResourceId},
	types::Types,
	BinaryReaderError, ComponentExternName, ComponentExternalKind, Parser, Payload, Validator,
	WasmFeatures,
};
use wit_parser::{
	decoding::{decode, DecodedWasm},
	PackageMetadata, Resolve, Type, TypeDefKind, TypeId, WorldItem, WorldKey,
};

use self::instance_indices::InstanceIndices;

use crate::{unalias, ResolvedWorld, WorldError, WorldItemKind};

pub(super) fn scope_package_docs(bytes: &[u8]) -> Result<Cow<'_, [u8]>, WorldError> {
	let mut scoped = Cow::Borrowed(bytes);
	let mut depth = 0;
	for payload in Parser::new(0).parse_all(bytes) {
		match payload.map_err(interface_error)? {
			Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
			Payload::End(_) if depth > 0 => depth -= 1,
			Payload::CustomSection(section)
				if depth > 0 && section.name() == PackageMetadata::SECTION_NAME =>
			{
				// The decoder recognizes this name at any depth. Mask it only in the inference
				// copy, keeping section lengths and all original interface bytes intact.
				let name_start = section.data_offset() as usize - section.name().len();
				scoped.to_mut()[name_start] = b'_';
			}
			_ => {}
		}
	}
	Ok(scoped)
}

pub(super) fn recover_resource_reexports(
	bytes: &[u8],
) -> Result<Option<ResolvedWorld>, WorldError> {
	let mut imports = HashMap::<_, Vec<_>>::new();
	let mut exports = IndexMap::new();
	for payload in outer_payloads(bytes) {
		match payload? {
			Payload::ComponentImportSection(section) => {
				for import in section {
					let import = import.map_err(interface_error)?;
					if import.ty.kind() == ComponentExternalKind::Instance
						&& let Some(interface) = interface_name(import.name)
					{
						imports.entry(interface).or_default().push(import.name.name);
					}
				}
			}
			Payload::ComponentExportSection(section) => {
				for export in section {
					let export = export.map_err(interface_error)?;
					exports.insert(export.name.full_name(), export);
				}
			}
			_ => {}
		}
	}
	let repeated = exports.iter().filter_map(|(name, export)| {
		if export.kind != ComponentExternalKind::Instance {
			return None;
		}
		let interface = interface_name(export.name)?;
		Some((name, imports.get(&interface)?, export.name.name))
	});
	if repeated.clone().next().is_none() {
		return Ok(None);
	}
	let types = Validator::new_with_features(WasmFeatures::all())
		.validate_all(bytes)
		.map_err(interface_error)?;
	let omitted: HashSet<_> = repeated
		.filter(|&(_, imports, export)| {
			has_resource_aliases(
				&types,
				types.component_item_for_export(export).map(|item| item.ty),
			) || imports.iter().any(|import| {
				has_resource_aliases(
					&types,
					types.component_item_for_import(import).map(|item| item.ty),
				)
			})
		})
		.map(|(name, ..)| name.as_ref())
		.collect();
	if omitted.is_empty() {
		return Ok(None);
	}

	// The decoder may see both resource names created with the same underlying type ID
	// in the export. Let the import establish the WIT definition, then restore the export.
	let (component, docs) = InstanceIndices::project(bytes, &omitted)?;
	let Ok(DecodedWasm::Component(mut resolve, id)) = decode(&component) else {
		return Ok(None);
	};
	let mut restored = std::mem::take(&mut resolve.worlds[id].exports);
	let interfaces: HashMap<_, _> = resolve.worlds[id]
		.imports
		.values()
		.filter_map(|item| {
			let WorldItem::Interface { id, .. } = item else {
				return None;
			};
			resolve.id_of(*id).map(|name| (name, item))
		})
		.collect();
	for (name, export) in &exports {
		if !omitted.contains(name.as_ref()) {
			continue;
		}
		let Some(WorldItem::Interface { id, .. }) =
			interface_name(export.name).and_then(|interface| interfaces.get(interface.as_ref()).copied())
		else {
			return Err(inference_error(format!("missing inferred import `{name}`")));
		};
		let key = if export.name.implements.is_some() {
			WorldKey::Name(name.to_string())
		} else {
			WorldKey::Interface(*id)
		};
		restored.insert(
			key,
			WorldItem::Interface {
				id: *id,
				stability: Default::default(),
				docs: Default::default(),
				span: Default::default(),
				external_id: export.name.external_id.map(str::to_owned),
			},
		);
	}
	restored.sort_by_cached_key(|key, _| {
		exports
			.get_index_of(resolve.name_world_key(key).as_str())
			.unwrap_or(usize::MAX)
	});
	resolve.worlds[id].exports = restored;
	if let Some(docs) = docs {
		let package = resolve.worlds[id]
			.package
			.expect("an inferred world belongs to a package");
		docs.inject(&mut resolve, package).map_err(|error| {
			inference_error(format!(
				"failed to restore package documentation: {error:#}"
			))
		})?;
	}
	Ok(Some(ResolvedWorld { resolve, id }))
}

fn interface_name<'a>(name: ComponentExternName<'a>) -> Option<Cow<'a, str>> {
	name
		.full_implements()
		.or_else(|| name.name.contains('/').then(|| name.full_name()))
}

fn has_resource_aliases(types: &Types, ty: Option<ComponentEntityType>) -> bool {
	let Some(ComponentEntityType::Instance(instance)) = ty else {
		return false;
	};
	let mut seen = HashSet::new();
	types[instance]
		.exports
		.values()
		.filter_map(|item| resource_id(item.ty))
		.any(|id| !seen.insert(id))
}

pub(super) fn check_repeated_interfaces(
	bytes: &[u8],
	inferred: &ResolvedWorld,
) -> Result<(), WorldError> {
	let world = inferred.parsed();
	let resolve = inferred.resolve();
	let mut seen = HashSet::new();
	let mut repeated = HashSet::new();
	for item in world.imports.values().chain(world.exports.values()) {
		if let WorldItem::Interface { id, .. } = item
			&& !seen.insert(*id)
		{
			repeated.insert(*id);
		}
	}
	if repeated.is_empty() {
		return Ok(());
	}

	// The decoder can retain the first definition of a member shared by several bindings.
	// Check each original occurrence against that single WIT definition.
	let normalized = expand_binding_names(bytes)?;
	let types = Validator::new_with_features(WasmFeatures::all())
		.validate_all(&normalized)
		.map_err(interface_error)?;
	for (import, items) in [(true, &world.imports), (false, &world.exports)] {
		let direction = if import { "import" } else { "export" };
		for (key, item) in items {
			let WorldItem::Interface { id, .. } = item else {
				continue;
			};
			if !repeated.contains(id) {
				continue;
			}
			let name = resolve.name_world_key(key);
			let binding = if import {
				types.component_item_for_import(&name)
			} else {
				types.component_item_for_export(&name)
			};
			let Some(binding) = binding else {
				return Err(inference_error(format!("missing {direction} `{name}`")));
			};
			let ComponentEntityType::Instance(instance) = binding.ty else {
				return Err(inference_error(format!(
					"{direction} `{name}` is not an interface"
				)));
			};
			let implements = resolve
				.implements_interface(key, item)
				.and_then(|id| resolve.id_of(id));
			if binding.implements != implements {
				return Err(inference_error(format!(
					"{direction} `{name}` has a different implements target"
				)));
			}
			if binding.external_id != resolve.external_id_value(key, item) {
				return Err(inference_error(format!(
					"{direction} `{name}` has a different external id"
				)));
			}
			let interface = &resolve.interfaces[*id];
			let members = &types[instance].exports;
			// Structural subtyping alone can permit distinct resources to share one identity.
			let mut actual_by_declared = HashMap::new();
			let mut declared_by_actual = HashMap::new();
			for (member, id) in &interface.types {
				let Some(declaration) = resource_declaration(resolve, *id) else {
					continue;
				};
				let Some(actual) = members.get(member) else {
					continue; // The member check below reports the missing name.
				};
				let Some(resource) = resource_id(actual.ty) else {
					return Err(inference_error(format!(
						"{direction} `{name}` member `{member}` must bind a resource"
					)));
				};
				if actual_by_declared
					.insert(declaration, resource)
					.is_some_and(|prior| prior != resource)
					|| declared_by_actual
						.insert(resource, declaration)
						.is_some_and(|prior| prior != declaration)
				{
					return Err(inference_error(format!(
						"{direction} `{name}` member `{member}` has a different resource identity"
					)));
				}
			}
			let declared_types = interface.types.iter().map(|(name, id)| {
				(
					name,
					WorldItemKind::Type,
					resolve.types[*id].external_id.as_deref(),
				)
			});
			let declared_functions = interface.functions.iter().map(|(name, function)| {
				(
					name,
					WorldItemKind::Function,
					function.external_id.as_deref(),
				)
			});
			for (member, expected_kind, external_id) in declared_types.chain(declared_functions) {
				let Some(actual) = members.get(member) else {
					return Err(inference_error(format!(
						"{direction} `{name}` is missing member `{member}`"
					)));
				};
				let actual_kind = match actual.ty {
					ComponentEntityType::Type { .. } => WorldItemKind::Type,
					ComponentEntityType::Func(_) => WorldItemKind::Function,
					_ => WorldItemKind::Other,
				};
				if actual_kind != expected_kind {
					return Err(inference_error(format!(
						"{direction} `{name}` member `{member}` has a different kind"
					)));
				}
				if actual.external_id.as_deref() != external_id {
					return Err(inference_error(format!(
						"{direction} `{name}` member `{member}` has a different external id"
					)));
				}
			}
			for member in members.keys() {
				if !interface.types.contains_key(member) && !interface.functions.contains_key(member) {
					return Err(inference_error(format!(
						"{direction} `{name}` has unexpected member `{member}`"
					)));
				}
			}
		}
	}

	wit_component::targets(resolve, inferred.id(), &normalized, false).map_err(|error| {
		inference_error(format!(
			"the component does not match the inferred WIT signatures: {error:#}"
		))
	})
}

fn resource_declaration(resolve: &Resolve, id: TypeId) -> Option<TypeId> {
	let Type::Id(declaration) = unalias(resolve, Type::Id(id)) else {
		return None;
	};
	matches!(resolve.types[declaration].kind, TypeDefKind::Resource).then_some(declaration)
}

fn resource_id(ty: ComponentEntityType) -> Option<ResourceId> {
	match ty {
		ComponentEntityType::Type {
			created: ComponentAnyTypeId::Resource(resource),
			..
		} => Some(resource.resource()),
		_ => None,
	}
}

fn outer_payloads(bytes: &[u8]) -> impl Iterator<Item = Result<Payload<'_>, WorldError>> {
	let mut depth = 0;
	Parser::new(0).parse_all(bytes).filter_map(move |payload| {
		let payload = match payload {
			Ok(payload) => payload,
			Err(error) => return Some(Err(interface_error(error))),
		};
		let outer = depth == 0;
		match payload {
			Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => depth += 1,
			Payload::End(_) if depth > 0 => depth -= 1,
			_ => {}
		}
		outer.then_some(Ok(payload))
	})
}

fn expand_binding_names(bytes: &[u8]) -> Result<Vec<u8>, WorldError> {
	let mut component = Component::new();
	for payload in outer_payloads(bytes) {
		match payload? {
			Payload::ComponentImportSection(imports) => {
				let mut section = ComponentImportSection::new();
				for import in imports {
					let import = import.map_err(interface_error)?;
					section.import(expand_name(import.name), import.ty.into());
				}
				component.section(&section);
			}
			Payload::ComponentExportSection(exports) => {
				let mut section = ComponentExportSection::new();
				for export in exports {
					let export = export.map_err(interface_error)?;
					section.export(
						expand_name(export.name),
						export.kind.into(),
						export.index,
						export.ty.map(Into::into),
					);
				}
				component.section(&section);
			}
			payload => {
				if let Some((id, range)) = payload.as_section() {
					component.section(&RawSection {
						id,
						data: &bytes[range.start as usize..range.end as usize],
					});
				}
			}
		}
	}
	Ok(component.finish())
}

fn expand_name(name: ComponentExternName<'_>) -> wasm_encoder::ComponentExternName<'_> {
	wasm_encoder::ComponentExternName {
		name: name.full_name(),
		implements: name.full_implements(),
		version_suffix: None,
		external_id: name.external_id.map(Into::into),
	}
}

fn interface_error(error: BinaryReaderError) -> WorldError {
	inference_error(format!("failed to validate component bindings: {error}"))
}

fn inference_error(message: String) -> WorldError {
	WorldError::Component { message }
}
