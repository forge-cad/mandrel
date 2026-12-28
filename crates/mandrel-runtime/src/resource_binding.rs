use std::collections::{hash_map::Entry, HashMap, HashSet};

use wasmparser::{
	component_types::{
		ComponentAnyTypeId, ComponentEntityType, ComponentItem, ComponentTypeId, ResourceId,
	},
	types::Types,
	Validator, WasmFeatures,
};
use wit_parser::{Resolve, Type, TypeDefKind, TypeId, WorldItem};

use crate::{ResolvedWorld, RuntimeError};

struct ResourceBinding<'a> {
	import: bool,
	name: String,
	member: Option<&'a str>,
	declaration: TypeId,
}

impl ResourceBinding<'_> {
	fn label(&self) -> String {
		let direction = if self.import { "import" } else { "export" };
		match self.member {
			Some(member) => format!("{direction} `{}` member `{member}`", self.name),
			None => format!("{direction} `{}`", self.name),
		}
	}

	fn resource(&self, types: &Types, item: Option<&ComponentItem>) -> Option<ResourceId> {
		let item = match self.member {
			Some(member) => match item?.ty {
				ComponentEntityType::Instance(instance) => types[instance].exports.get(member)?,
				_ => return None,
			},
			None => item?,
		};
		match item.ty {
			ComponentEntityType::Type {
				created: ComponentAnyTypeId::Resource(resource),
				..
			} => Some(resource.resource()),
			_ => None,
		}
	}
}

pub(super) fn check_resource_identities(
	component: &[u8],
	declared: &ResolvedWorld,
) -> Result<(), RuntimeError> {
	let resolve = declared.resolve();
	let world = declared.parsed();
	let mut bindings = Vec::new();
	for (import, items) in [(true, &world.imports), (false, &world.exports)] {
		for (key, item) in items {
			let name = resolve.name_world_key(key);
			let mut record = |member, id| {
				if let Some(declaration) = resource_declaration(resolve, id) {
					bindings.push(ResourceBinding {
						import,
						name: name.clone(),
						member,
						declaration,
					});
				}
			};
			match item {
				WorldItem::Type { id, .. } => record(None, *id),
				WorldItem::Interface { id, .. } => {
					for (member, id) in &resolve.interfaces[*id].types {
						record(Some(member.as_str()), *id);
					}
				}
				WorldItem::Function(_) => {}
			}
		}
	}
	if bindings.len() < 2 {
		return Ok(());
	}

	let mut declarations = HashSet::new();
	let expected = bindings
		.iter()
		.any(|binding| !declarations.insert(binding.declaration))
		.then(|| encoded_world_types(declared))
		.transpose()?;
	let types = Validator::new_with_features(WasmFeatures::all())
		.validate_all(component)
		.map_err(|error| RuntimeError::ComponentInterface {
			message: error.to_string(),
		})?;
	let mut declarations_by_resource: HashMap<_, &ResourceBinding<'_>> = HashMap::new();
	let mut aliases: HashMap<_, (_, &ResourceBinding<'_>)> = HashMap::new();
	for binding in &bindings {
		let item = if binding.import {
			types.component_item_for_import(&binding.name)
		} else {
			types.component_item_for_export(&binding.name)
		};
		let Some(resource) = binding.resource(&types, item) else {
			return Err(RuntimeError::ComponentInterface {
				message: format!("{} must bind a resource type", binding.label()),
			});
		};
		match declarations_by_resource.entry(resource) {
			Entry::Vacant(entry) => {
				entry.insert(binding);
			}
			Entry::Occupied(entry) if entry.get().declaration != binding.declaration => {
				return Err(RuntimeError::ComponentInterface {
					message: format!(
						"{} and {} declare distinct resources but bind the same component resource",
						entry.get().label(),
						binding.label(),
					),
				});
			}
			Entry::Occupied(_) => {}
		}
		if let Some((expected_types, world)) = &expected {
			let world = &expected_types[*world];
			let item = if binding.import {
				world.imports.get(&binding.name)
			} else {
				world.exports.get(&binding.name)
			};
			let expected_resource =
				binding
					.resource(expected_types, item)
					.ok_or_else(|| RuntimeError::ComponentInterface {
						message: format!(
							"the encoded WIT world has no resource for {}",
							binding.label()
						),
					})?;
			match aliases.entry(expected_resource) {
				Entry::Vacant(entry) => {
					entry.insert((resource, binding));
				}
				Entry::Occupied(entry) if entry.get().0 != resource => {
					return Err(RuntimeError::ComponentInterface {
						message: format!(
							"{} and {} declare resource aliases but bind different component resources",
							entry.get().1.label(),
							binding.label(),
						),
					});
				}
				Entry::Occupied(_) => {}
			}
		}
	}
	Ok(())
}

fn encoded_world_types(declared: &ResolvedWorld) -> Result<(Types, ComponentTypeId), RuntimeError> {
	// The encoded world preserves resource equality within and across bindings, including `use`.
	// Separate bindings of the same interface can introduce independent resources from one WIT ID.
	let encoded = wit_component::metadata::encode(
		declared.resolve(),
		declared.id(),
		wit_component::StringEncoding::UTF8,
		None,
		false,
	)
	.map_err(|error| RuntimeError::ComponentInterface {
		message: format!("failed to encode the declared WIT world: {error:#}"),
	})?;
	let types = Validator::new_with_features(WasmFeatures::all())
		.validate_all(&encoded)
		.map_err(|error| RuntimeError::ComponentInterface {
			message: format!("failed to validate the encoded WIT world: {error}"),
		})?;
	let missing_world = || RuntimeError::ComponentInterface {
		message: format!(
			"missing component type for encoded WIT world `{}`",
			declared.name()
		),
	};
	// The metadata encoder exports a component type that wraps the world as its sole export.
	let Some(ComponentEntityType::Type {
		created: ComponentAnyTypeId::Component(wrapper),
		..
	}) = types
		.component_item_for_export(declared.name())
		.map(|item| item.ty)
	else {
		return Err(missing_world());
	};
	let Some(ComponentEntityType::Component(world)) =
		types[wrapper].exports.values().next().map(|item| item.ty)
	else {
		return Err(missing_world());
	};
	Ok((types, world))
}

fn resource_declaration(resolve: &Resolve, mut id: TypeId) -> Option<TypeId> {
	loop {
		match resolve.types[id].kind {
			TypeDefKind::Type(Type::Id(target)) => id = target,
			TypeDefKind::Resource => return Some(id),
			_ => return None,
		}
	}
}
