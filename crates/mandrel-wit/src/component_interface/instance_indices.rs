use std::{collections::HashSet, convert::Infallible};

use wasm_encoder::{
	reencode::{Reencode, ReencodeComponent},
	Component, ComponentAliasSection, ComponentExportSection, ComponentInstanceSection, RawSection,
};
use wasmparser::{ComponentAlias, ComponentExternalKind, Payload};
use wit_parser::PackageMetadata;

use super::{inference_error, interface_error, outer_payloads};
use crate::WorldError;

#[derive(Default)]
pub(super) struct InstanceIndices {
	projected: Vec<u32>,
	next: u32,
}

impl InstanceIndices {
	fn push(&mut self) {
		self.projected.push(self.next);
		self.next += 1;
	}
}

impl Reencode for InstanceIndices {
	type Error = Infallible;
}

impl ReencodeComponent for InstanceIndices {
	fn component_instance_index(&mut self, index: u32) -> u32 {
		self.projected[index as usize]
	}
}

impl InstanceIndices {
	pub(super) fn project(
		bytes: &[u8],
		omitted: &HashSet<&str>,
	) -> Result<(Vec<u8>, Option<PackageMetadata>), WorldError> {
		let mut component = Component::new();
		let mut indices = InstanceIndices::default();
		let mut docs = None;
		let encode_error =
			|error| inference_error(format!("failed to project component bindings: {error}"));
		for payload in outer_payloads(bytes) {
			let payload = payload?;
			match payload {
				Payload::ComponentImportSection(ref section) => {
					for import in section.clone() {
						if import.map_err(interface_error)?.ty.kind() == ComponentExternalKind::Instance {
							indices.push();
						}
					}
				}
				Payload::ComponentInstanceSection(section) => {
					let mut instances = ComponentInstanceSection::new();
					for instance in section {
						indices
							.parse_component_instance(&mut instances, instance.map_err(interface_error)?)
							.map_err(encode_error)?;
						indices.push();
					}
					component.section(&instances);
					continue;
				}
				Payload::ComponentAliasSection(section) => {
					let mut aliases = ComponentAliasSection::new();
					for alias in section {
						let alias = alias.map_err(interface_error)?;
						let adds_instance = matches!(
							alias,
							ComponentAlias::InstanceExport {
								kind: ComponentExternalKind::Instance,
								..
							}
						);
						aliases.alias(indices.component_alias(alias).map_err(encode_error)?);
						if adds_instance {
							indices.push();
						}
					}
					component.section(&aliases);
					continue;
				}
				Payload::ComponentExportSection(section) => {
					let mut exports = ComponentExportSection::new();
					for export in section {
						let export = export.map_err(interface_error)?;
						if omitted.contains(export.name.full_name().as_ref()) {
							// An instance export can itself be referenced by later sections.
							let source = indices.component_instance_index(export.index);
							indices.projected.push(source);
							continue;
						}
						let adds_instance = export.kind == ComponentExternalKind::Instance;
						indices
							.parse_component_export(&mut exports, export)
							.map_err(encode_error)?;
						if adds_instance {
							indices.push();
						}
					}
					if !exports.is_empty() {
						component.section(&exports);
					}
					continue;
				}
				Payload::CustomSection(section) if section.name() == PackageMetadata::SECTION_NAME => {
					if docs.is_some() {
						return Err(inference_error(format!(
							"multiple {:?} sections",
							section.name()
						)));
					}
					docs = Some(PackageMetadata::decode(section.data()).map_err(|error| {
						inference_error(format!("failed to decode package documentation: {error:#}"))
					})?);
					continue;
				}
				_ => {}
			}
			if let Some((id, range)) = payload.as_section() {
				component.section(&RawSection {
					id,
					data: &bytes[range.start as usize..range.end as usize],
				});
			}
		}
		Ok((component.finish(), docs))
	}
}
