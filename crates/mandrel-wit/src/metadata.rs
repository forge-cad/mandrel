//! Embedded WIT metadata in compiled components.
//!
//! Concrete WebAssembly components carry their import/export types, from which `wit-parser` can
//! infer a world, but that type information is not the same as the WIT packages the compiler
//! resolved. Mandrel therefore embeds its [`WitPackages`] in a versioned top-level custom section
//! named [`WIT_METADATA_SECTION`]. Verified loading requires this section and checks it against
//! both the artifact's declared world and the component's inferred interface.

use std::borrow::Cow;

use wasm_encoder::{CustomSection, Encode};
use wasmparser::{Encoding, Parser, Payload};

use super::{WitPackages, WorldError};

/// The name of the top-level component custom section carrying Mandrel WIT metadata.
pub const WIT_METADATA_SECTION: &str = "mandrel-wit";

/// The format version of the embedded WIT metadata payload.
pub const WIT_METADATA_VERSION: u16 = 1;

const MAGIC: &[u8; 8] = b"MNDRWIT\0";
const HEADER_LEN: usize = MAGIC.len() + size_of::<u16>();

impl WitPackages {
	/// Embeds these WIT packages into a binary WebAssembly component.
	///
	/// The component must be a binary component without an existing [`WIT_METADATA_SECTION`]; one
	/// custom section is appended after the existing sections.
	pub fn embed_in_component(&self, component: &[u8]) -> Result<Vec<u8>, WorldError> {
		let (is_component, existing) = scan_component(component)?;
		if !is_component {
			return Err(WorldError::NotAComponent);
		}
		if existing.is_some() {
			return Err(WorldError::Metadata {
				message: format!("component already contains a `{WIT_METADATA_SECTION}` section"),
			});
		}

		let payload = encode_payload(self)?;
		let section = CustomSection {
			name: Cow::Borrowed(WIT_METADATA_SECTION),
			data: Cow::Borrowed(&payload),
		};
		let mut embedded = Vec::with_capacity(component.len() + payload.len() + 16);
		embedded.extend_from_slice(component);
		// Custom sections use id 0 for both modules and components; `CustomSection::encode` writes the
		// size, name, and data, so the id byte is emitted separately.
		embedded.push(0);
		section.encode(&mut embedded);
		Ok(embedded)
	}

	/// Reads the WIT packages embedded in a binary WebAssembly component.
	///
	/// Returns `None` when the component has no [`WIT_METADATA_SECTION`]. Returns an error when the
	/// input is not a component, has more than one metadata section, or carries a malformed or
	/// unsupported payload.
	pub fn embedded_in_component(component: &[u8]) -> Result<Option<Self>, WorldError> {
		let (is_component, payload) = scan_component(component)?;
		if !is_component {
			return Err(WorldError::NotAComponent);
		}
		let Some(payload) = payload else {
			return Ok(None);
		};
		decode_payload(payload).map(Some)
	}
}

fn encode_payload(packages: &WitPackages) -> Result<Vec<u8>, WorldError> {
	let body = postcard::to_allocvec(packages).map_err(|error| WorldError::Metadata {
		message: format!("failed to encode WIT metadata: {error}"),
	})?;
	let mut payload = Vec::with_capacity(HEADER_LEN + body.len());
	payload.extend_from_slice(MAGIC);
	payload.extend_from_slice(&WIT_METADATA_VERSION.to_le_bytes());
	payload.extend_from_slice(&body);
	Ok(payload)
}

fn decode_payload(payload: &[u8]) -> Result<WitPackages, WorldError> {
	if payload.len() < MAGIC.len() {
		return Err(WorldError::Metadata {
			message: "WIT metadata section is truncated".to_owned(),
		});
	}
	if &payload[..MAGIC.len()] != MAGIC {
		return Err(WorldError::Metadata {
			message: "WIT metadata section has bad magic".to_owned(),
		});
	}
	if payload.len() < HEADER_LEN {
		return Err(WorldError::Metadata {
			message: "WIT metadata section is truncated".to_owned(),
		});
	}
	let version = u16::from_le_bytes([payload[MAGIC.len()], payload[MAGIC.len() + 1]]);
	if version != WIT_METADATA_VERSION {
		return Err(WorldError::Metadata {
			message: format!(
				"unsupported WIT metadata version {version} (this build supports {WIT_METADATA_VERSION})"
			),
		});
	}
	let (packages, remainder): (WitPackages, &[u8]) =
		postcard::take_from_bytes(&payload[HEADER_LEN..]).map_err(|error| WorldError::Metadata {
			message: format!("invalid WIT metadata payload: {error}"),
		})?;
	if !remainder.is_empty() {
		return Err(WorldError::Metadata {
			message: format!(
				"{} trailing bytes after the WIT metadata payload",
				remainder.len()
			),
		});
	}
	Ok(packages)
}

/// Returns whether the binary is a component and the payload of its top-level metadata section.
fn scan_component(component: &[u8]) -> Result<(bool, Option<&[u8]>), WorldError> {
	let mut depth = 0usize;
	let mut is_component = false;
	let mut metadata: Option<&[u8]> = None;

	for payload in Parser::new(0).parse_all(component) {
		let payload = payload.map_err(|error| WorldError::Metadata {
			message: format!("failed to parse component: {error}"),
		})?;
		match payload {
			Payload::Version { encoding, .. } if depth == 0 => {
				depth = 1;
				is_component = encoding == Encoding::Component;
			}
			Payload::ModuleSection { .. } | Payload::ComponentSection { .. } if depth > 0 => {
				depth += 1;
			}
			Payload::End(_) => depth = depth.saturating_sub(1),
			Payload::CustomSection(section) if depth == 1 && section.name() == WIT_METADATA_SECTION => {
				if metadata.is_some() {
					return Err(WorldError::Metadata {
						message: format!("component has multiple `{WIT_METADATA_SECTION}` sections"),
					});
				}
				metadata = Some(section.data());
			}
			_ => {}
		}
	}

	Ok((is_component, metadata))
}
