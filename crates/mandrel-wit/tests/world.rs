//! Integration tests for WIT world loading and comparison.

use std::fs;

use wasm_encoder::Encode;

use mandrel_wit::{
	ResolvedWorld, WitPackage, WitPackages, WitSource, World, WorldError, WIT_METADATA_SECTION,
};

const ADDER: &str = r#"
package test:adder;

world adder {
    export add: func(a: s32, b: s32) -> s32;
}
"#;

const DEP: &str = r#"
package test:dep@0.1.0;

interface host {
    ping: func(x: u32) -> u32;
}
"#;

const USES_DEP: &str = r#"
package test:app;

world app {
    import test:dep/host@0.1.0;
    export run: func();
}
"#;

#[test]
fn parses_a_single_world_and_keeps_its_source() {
	let world = World::from_source("world.wit", ADDER).unwrap();
	assert_eq!(world.name(), "adder");
	assert_eq!(world.parsed().exports.len(), 1);
	assert!(world.parsed().imports.is_empty());
	assert_eq!(world.packages().root().sources().len(), 1);
	assert!(world.packages().dependencies().is_empty());
	assert_eq!(world.packages().root().sources()[0].name(), "world.wit");
	assert_eq!(world.packages().root().sources()[0].contents(), ADDER);
	assert_eq!(
		world
			.resolve()
			.name_world_key(world.parsed().exports.keys().next().unwrap()),
		"add"
	);
}

#[test]
fn reconstructs_a_world_from_stored_packages() {
	let world = World::from_source("world.wit", ADDER).unwrap();
	let stored: WitPackages = world.to_packages();
	let again = World::from_packages(stored).unwrap();
	assert_eq!(again.name(), "adder");
}

#[test]
fn reads_a_world_file_from_disk() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("world.wit");
	fs::write(&path, ADDER).unwrap();

	let world = World::from_file(&path).unwrap();
	assert_eq!(world.name(), "adder");
	assert!(world.packages().root().sources()[0]
		.name()
		.ends_with("world.wit"));
}

#[test]
fn resolves_a_world_that_imports_an_interface_from_a_dependency_package() {
	let packages = WitPackages::new(
		WitPackage::single(WitSource::new("world.wit", USES_DEP)),
		[WitPackage::single(WitSource::new("dep.wit", DEP))],
	);
	let world = World::from_packages(packages.clone()).unwrap();
	assert_eq!(world.name(), "app");
	assert_eq!(world.parsed().imports.len(), 1);
	assert_eq!(world.parsed().exports.len(), 1);

	let again = World::from_packages(packages).unwrap();
	assert!(world.resolved().differences(again.resolved()).is_empty());
}

#[test]
fn resolves_a_root_package_split_across_multiple_files() {
	let world_wit = r#"
package test:split;

world app {
    import local;
    export run: func();
}
"#;
	let local_wit = r#"
interface local {
    ping: func() -> u32;
}
"#;
	let packages = WitPackages::new(
		WitPackage::new([
			WitSource::new("world.wit", world_wit),
			WitSource::new("local.wit", local_wit),
		]),
		[],
	);
	let world = World::from_packages(packages).unwrap();
	assert_eq!(world.name(), "app");
}

#[test]
fn loads_a_package_directory_with_dependencies() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let deps = root.join("deps");
	fs::create_dir_all(root.join("deps")).unwrap();
	fs::create_dir_all(&deps).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(deps.join("dep.wit"), DEP).unwrap();

	let world = World::from_dir(&root).unwrap();
	assert_eq!(world.name(), "app");
	assert_eq!(world.packages().root().sources().len(), 1);
	assert_eq!(world.packages().dependencies().len(), 1);
	assert_eq!(
		world.packages().dependencies()[0].sources()[0].name(),
		"dep.wit"
	);
}

#[test]
fn rejects_invalid_wit_missing_worlds_and_empty_packages() {
	let error = World::from_source("world.wit", "wat is not wit").unwrap_err();
	assert!(matches!(error, WorldError::Resolve { .. }));

	let error = World::from_source("world.wit", "package test:empty;").unwrap_err();
	assert!(matches!(error, WorldError::SelectWorld { .. }));

	let error = World::from_packages(WitPackages::new(WitPackage::default(), [])).unwrap_err();
	assert!(matches!(error, WorldError::EmptyPackage));

	let missing_dep = World::from_source("world.wit", USES_DEP).unwrap_err();
	assert!(matches!(missing_dep, WorldError::Resolve { .. }));
}

#[test]
fn reports_unreadable_files() {
	let error = World::from_file("/definitely/not/a/world.wit").unwrap_err();
	assert!(matches!(error, WorldError::Io { .. }));
}

#[test]
fn compares_worlds_structurally() {
	let first = World::from_source("world.wit", ADDER).unwrap();
	let second = World::from_source("other.wit", ADDER).unwrap();
	assert!(first.resolved().differences(second.resolved()).is_empty());

	let fewer_params = World::from_source(
		"world.wit",
		"package test:adder; world adder { export add: func(a: s32) -> s32; }",
	)
	.unwrap();
	let differences = first.resolved().differences(fewer_params.resolved());
	assert_eq!(differences.len(), 1, "{differences:?}");
	assert!(differences[0].contains("export `add`"), "{differences:?}");

	let extra_export = World::from_source(
    "world.wit",
    "package test:adder; world adder { export add: func(a: s32, b: s32) -> s32; export stop: func(); }",
  )
  .unwrap();
	let differences = first.resolved().differences(extra_export.resolved());
	assert_eq!(differences.len(), 1, "{differences:?}");
	assert!(
		differences[0].contains("unexpected export `stop`"),
		"{differences:?}"
	);
}

#[test]
fn compares_interface_types_and_functions_structurally() {
	let first = World::from_packages(WitPackages::new(
		WitPackage::single(WitSource::new("world.wit", USES_DEP)),
		[WitPackage::single(WitSource::new("dep.wit", DEP))],
	))
	.unwrap();
	let changed = DEP.replace(
		"ping: func(x: u32) -> u32;",
		"ping: func(x: u32) -> string;",
	);
	let second = World::from_packages(WitPackages::new(
		WitPackage::single(WitSource::new("world.wit", USES_DEP)),
		[WitPackage::single(WitSource::new("dep.wit", changed))],
	))
	.unwrap();
	let differences = first.resolved().differences(second.resolved());
	assert_eq!(differences.len(), 1, "{differences:?}");
	assert!(
		differences[0].contains("import `test:dep/host@0.1.0`")
			&& differences[0].contains("function `ping`"),
		"{differences:?}"
	);
}

#[test]
fn collects_nested_dependency_directories() {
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
	assert_eq!(world.name(), "app");
	assert_eq!(world.packages().dependencies().len(), 2);

	// The flattened package list is sufficient to reconstruct the same world.
	let again = World::from_packages(world.to_packages()).unwrap();
	assert!(world.resolved().differences(again.resolved()).is_empty());
}

#[test]
fn flag_docs_and_spans_do_not_affect_world_equivalence() {
	let documented = World::from_source(
		"world.wit",
		r#"
package acme:tool;
world app {
    import api: interface {
        flags mode {
            /// read access
            read,
            write
        }
        select: func(x: mode);
    }
}
"#,
	)
	.unwrap();
	let plain = World::from_source(
		"world.wit",
		r#"
package acme:tool;
world app {
    import api: interface {
        flags mode { read, write }
        select: func(x: mode);
    }
}
"#,
	)
	.unwrap();
	assert!(documented
		.resolved()
		.differences(plain.resolved())
		.is_empty());
}

#[test]
fn embeds_and_reads_wit_metadata_in_a_component() {
	let world = World::from_source("world.wit", ADDER).unwrap();
	let binary = wat::parse_str(
		"(component (core module $m (func (export \"run\"))) (core instance $i (instantiate $m)) (func (export \"run\") (canon lift (core func $i \"run\"))))",
	)
	.unwrap();
	let packages = world.to_packages();

	assert!(WitPackages::embedded_in_component(&binary)
		.unwrap()
		.is_none());
	let embedded = packages.embed_in_component(&binary).unwrap();
	assert_eq!(
		WitPackages::embedded_in_component(&embedded).unwrap(),
		Some(packages.clone())
	);

	// Metadata survives sections appended after it and is not duplicated.
	let mut with_extra = embedded.clone();
	with_extra.push(0);
	wasm_encoder::CustomSection {
		name: std::borrow::Cow::Borrowed("unrelated"),
		data: std::borrow::Cow::Borrowed(b"data"),
	}
	.encode(&mut with_extra);
	assert!(WitPackages::embedded_in_component(&with_extra)
		.unwrap()
		.is_some());
	assert!(matches!(
		packages.embed_in_component(&embedded),
		Err(WorldError::Metadata { .. })
	));

	// A core module is not a component.
	let core = wat::parse_str("(module)").unwrap();
	assert!(matches!(
		WitPackages::embedded_in_component(&core),
		Err(WorldError::NotAComponent)
	));
	assert!(matches!(
		packages.embed_in_component(&core),
		Err(WorldError::NotAComponent)
	));
	assert_eq!(WIT_METADATA_SECTION, "mandrel-wit");
}

#[test]
fn signatures_compare_transparent_alias_chains_by_underlying_type() {
	let source = r#"
package example:host;
world app {
    import host: interface {
        type status = u32;
        type code = status;
        report: func(values: list<code>) -> status;
    }
}
"#;
	let aliased = World::from_source("aliased.wit", source).unwrap();
	let primitive = World::from_source(
		"primitive.wit",
		source.replace("list<code>) -> status", "list<u32>) -> u32"),
	)
	.unwrap();
	let signed = World::from_source(
		"signed.wit",
		source.replace("list<code>) -> status", "list<s32>) -> s32"),
	)
	.unwrap();

	assert!(aliased.resolved().is_equivalent(primitive.resolved()));
	assert!(primitive.resolved().is_equivalent(aliased.resolved()));
	let differences = aliased.resolved().differences(signed.resolved());
	assert!(
		differences
			.iter()
			.any(|message| message.contains("report") && message.contains("signature")),
		"{differences:?}"
	);
}

#[test]
fn compound_aliases_compare_by_shape_at_declarations_and_use_sites() {
	let source = r#"
package example:host;
world app {
    import host: interface {
        type values = list<u32>;
        type other = list<u32>;
        report: func(input: other) -> other;
    }
}
"#;
	let direct = World::from_source("direct.wit", source).unwrap();
	let alias = source.replace("type other = list<u32>;", "type other = values;");
	let indirect = World::from_source("indirect.wit", &alias).unwrap();
	assert!(direct.resolved().is_equivalent(indirect.resolved()));
	assert!(indirect.resolved().is_equivalent(direct.resolved()));

	let different = World::from_source(
		"different.wit",
		source.replace("type other = list<u32>;", "type other = list<u64>;"),
	)
	.unwrap();
	let differences = indirect.resolved().differences(different.resolved());
	assert!(
		differences
			.iter()
			.any(|message| message.contains("type `other`")),
		"{differences:?}"
	);
	assert!(
		differences
			.iter()
			.any(|message| message.contains("report") && message.contains("signature")),
		"{differences:?}"
	);

	let annotated = World::from_source(
		"annotated.wit",
		alias.replace("type other", "@external-id(\"other-id\") type other"),
	)
	.unwrap();
	let differences = direct.resolved().differences(annotated.resolved());
	assert!(
		differences
			.iter()
			.any(|message| message.contains("type `other`")),
		"{differences:?}"
	);
}

#[test]
fn resource_identity_survives_reordered_interface_aliases() {
	let source = r#"
package example:host;
interface api { resource item; }
world app {
    import foo: api;
    import bar: api;
}
"#;
	let declared = World::from_source("declared.wit", source).unwrap();
	let reordered = World::from_source(
		"reordered.wit",
		source.replace(
			"import foo: api;\n    import bar: api;",
			"import bar: api;\n    import foo: api;",
		),
	)
	.unwrap();
	let differences = declared.resolved().differences(reordered.resolved());
	assert!(differences.is_empty(), "{differences:?}");
}

#[test]
fn resource_identity_is_nominal_across_interfaces() {
	let uses_first = r#"
package example:host;
interface first { resource item; }
interface second { resource item; }
interface app {
    use first.{item};
    take: func(x: borrow<item>);
}
world w {
    import first;
    import second;
    import app;
}
"#;
	let uses_second = uses_first.replace("use first.{item}", "use second.{item}");
	let first = World::from_source("first.wit", uses_first).unwrap();
	let second = World::from_source("second.wit", uses_second).unwrap();
	let again = World::from_source("again.wit", uses_first).unwrap();

	assert!(first.resolved().differences(again.resolved()).is_empty());
	let differences = first.resolved().differences(second.resolved());
	assert!(
		differences
			.iter()
			.any(|difference| difference.contains("app") && difference.contains("item")),
		"{differences:?}"
	);
}

#[test]
fn infers_only_components_and_rejects_core_modules() {
	let core = wat::parse_str("(module)").unwrap();
	assert!(matches!(
		ResolvedWorld::from_component(&core),
		Err(WorldError::NotAComponent)
	));
	assert!(matches!(
		ResolvedWorld::from_component(b"not wasm"),
		Err(WorldError::Component { .. })
	));
	let component = wat::parse_str("(component)").unwrap();
	assert!(ResolvedWorld::from_component(&component).is_ok());
}

#[test]
fn inference_only_applies_outer_package_docs() {
	use std::borrow::Cow;

	use wasm_encoder::{Component, CustomSection, NestedComponentSection};
	use wit_parser::PackageMetadata;

	let docs_section = |docs| {
		let world = World::from_source(
			"docs.wit",
			format!("/// {docs}\npackage example:docs; world docs {{}}"),
		)
		.unwrap();
		let package = world.resolve().worlds[world.id()].package.unwrap();
		CustomSection {
			name: Cow::Borrowed(PackageMetadata::SECTION_NAME),
			data: Cow::Owned(
				PackageMetadata::extract(world.resolve(), package)
					.encode()
					.unwrap(),
			),
		}
	};
	let mut first = Component::new();
	first.section(&docs_section("first child"));
	let mut second = Component::new();
	second.section(&docs_section("second child"));
	let mut outer = Component::new();
	outer.section(&NestedComponentSection(&first));
	outer.section(&NestedComponentSection(&second));

	let world = ResolvedWorld::from_component(outer.as_slice()).unwrap();
	let package = world.parsed().package.unwrap();
	assert!(world.resolve().packages[package].docs.contents.is_none());
	assert!(world.import_kinds().is_empty());
	assert!(world.export_kinds().is_empty());

	outer.section(&docs_section("outer docs"));
	let world = ResolvedWorld::from_component(outer.as_slice()).unwrap();
	let package = world.parsed().package.unwrap();
	assert_eq!(
		world.resolve().packages[package].docs.contents.as_deref(),
		Some("outer docs")
	);

	outer.section(&docs_section("duplicate outer docs"));
	let error = ResolvedWorld::from_component(&outer.finish()).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
		if message.contains("multiple \"package-docs\" sections")),
		"{error:?}"
	);
}

#[test]
fn inference_rejects_unrepresentable_top_level_items() {
	let module_import =
		r#"(core type $m (module)) (import "required-module" (core module (type $m)))"#;
	let required = wat::parse_str(format!("(component {module_import})")).unwrap();
	let error = ResolvedWorld::from_component(&required).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
			if message.contains("import `required-module`") && message.contains("module")),
		"{error:?}"
	);

	let exported =
		wat::parse_str(r#"(component (core module $m) (export "module" (core module $m)))"#).unwrap();
	let error = ResolvedWorld::from_component(&exported).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
			if message.contains("export `module`") && message.contains("kind")),
		"{error:?}"
	);

	let nested = wat::parse_str(format!("(component (component {module_import}))")).unwrap();
	let world = ResolvedWorld::from_component(&nested).unwrap();
	assert!(world.import_kinds().is_empty());
	assert!(world.export_kinds().is_empty());
}

const REPEATED_INTERFACE_WAT: &str = r#"
(component
  (import "example:host/api" (instance (export "read" (func (result u32)))))
  (core module $m (func (export "read") (result i32) i32.const 0))
  (core instance $i (instantiate $m))
  (func $read (result u32) (canon lift (core func $i "read")))
  (instance $out (export "read" (func $read)))
  (export "example:host/api" (instance $out)))
"#;

#[test]
fn inference_rejects_duplicate_normalized_import_names() {
	let imports = r#"
  (import "example:host/api@1" (version-suffix ".2.3") (instance (export "read" (func))))
  (core module $unused)
  (import "example:host/api@1.2.3" (instance (export "read" (func))))
"#;
	let component = wat::parse_str(format!("(component {imports})")).unwrap();
	let error = ResolvedWorld::from_component(&component).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
			if message == "duplicate import `example:host/api@1.2.3`"),
		"{error:?}"
	);

	let nested = wat::parse_str(format!("(component (component {imports}))")).unwrap();
	assert!(ResolvedWorld::from_component(&nested)
		.unwrap()
		.import_kinds()
		.is_empty());
}

#[test]
fn inference_rejects_duplicate_normalized_export_names() {
	let component = wat::parse_str(
		r#"
(component
  (core module $m (func (export "read")))
  (core instance $i (instantiate $m))
  (func $f (canon lift (core func $i "read")))
  (instance $out1 (export "read" (func $f)))
  (export "example:host/api@1" (version-suffix ".2.3") (instance $out1))
  (instance $out2 (export "read" (func $f)))
  (export "example:host/api@1.2.3" (instance $out2)))
"#,
	)
	.unwrap();
	let error = ResolvedWorld::from_component(&component).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
			if message == "duplicate export `example:host/api@1.2.3`"),
		"{error:?}"
	);
}

#[test]
fn inference_validates_each_occurrence_of_a_qualified_interface() {
	let expected = World::from_source(
		"world.wit",
		r#"
package example:host@1.2.3;
interface api { read: func() -> u32; }
world w { import api; export api; }
"#,
	)
	.unwrap();
	let mixed_names = REPEATED_INTERFACE_WAT
		.replacen(
			r#""example:host/api""#,
			r#""example:host/api@1" (version-suffix ".2.3")"#,
			1,
		)
		.replace(r#""example:host/api""#, r#""example:host/api@1.2.3""#);
	let mixed = ResolvedWorld::from_component(&wat::parse_str(mixed_names).unwrap()).unwrap();
	assert!(expected.resolved().is_equivalent(&mixed));

	for name in [
		r#""example:host/api@1.2.3""#,
		r#""example:host/api@1" (version-suffix ".2.3")"#,
	] {
		let wat = REPEATED_INTERFACE_WAT.replace(r#""example:host/api""#, name);
		let identical = wat::parse_str(&wat).unwrap();
		let inferred = ResolvedWorld::from_component(&identical).unwrap();
		assert!(expected.resolved().is_equivalent(&inferred));

		let mismatched = wat::parse_str(
			wat
				.replace("(result i32) i32.const", "(result i64) i64.const")
				.replace("(func $read (result u32)", "(func $read (result u64)"),
		)
		.unwrap();
		let error = ResolvedWorld::from_component(&mismatched).unwrap_err();
		assert!(
			matches!(&error, WorldError::Component { message }
				if message.contains("export `example:host/api@1.2.3`") && message.contains("read")),
			"{error:?}"
		);
	}
}

#[test]
fn inference_rejects_different_members_and_external_ids_on_repeated_interfaces() {
	let missing = REPEATED_INTERFACE_WAT.replace(
		r#"(instance (export "read" (func (result u32))))"#,
		r#"(instance (export "read" (func (result u32))) (export "reset" (func)))"#,
	);
	let error = ResolvedWorld::from_component(&wat::parse_str(missing).unwrap()).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
		if message.contains("export `example:host/api` is missing member `reset`")),
		"{error:?}"
	);

	let annotated = REPEATED_INTERFACE_WAT.replacen(
		r#"(export "read" (func (result u32)))"#,
		r#"(export "read" (external-id "read-id") (func (result u32)))"#,
		1,
	);
	let error = ResolvedWorld::from_component(&wat::parse_str(annotated).unwrap()).unwrap_err();
	assert!(
		matches!(&error, WorldError::Component { message }
		if message.contains("export `example:host/api` member `read` has a different external id")),
		"{error:?}"
	);
}

#[test]
fn inference_accepts_resource_aliases_in_reexported_interfaces() {
	use std::borrow::Cow;

	use wasm_encoder::CustomSection;
	use wit_parser::{PackageMetadata, WorldItem};

	let expected = World::from_source(
		"world.wit",
		r#"
package example:host@1.2.3;
interface api { resource first; type second = first; read: func() -> u32; }
world root {
  @external-id("host-api") import api;
  /// Re-exported API.
  @external-id("guest-api") export api;
  export after: func() -> u32;
}
"#,
	)
	.unwrap();
	let mut component = wat::parse_str(ALIASED_RESOURCE_REEXPORT).unwrap();
	let inferred = ResolvedWorld::from_component(&component).unwrap();
	assert!(expected.resolved().is_equivalent(&inferred));
	assert_eq!(
		inferred
			.parsed()
			.exports
			.keys()
			.map(|key| inferred.resolve().name_world_key(key))
			.collect::<Vec<_>>(),
		["example:host/api@1.2.3", "after"]
	);

	let package = expected.resolved().parsed().package.unwrap();
	component.push(0);
	CustomSection {
		name: Cow::Borrowed(PackageMetadata::SECTION_NAME),
		data: Cow::Owned(
			PackageMetadata::extract(expected.resolve(), package)
				.encode()
				.unwrap(),
		),
	}
	.encode(&mut component);
	let documented = ResolvedWorld::from_component(&component).unwrap();
	let Some(WorldItem::Interface { docs, .. }) = documented.parsed().exports.values().next() else {
		panic!("expected the restored interface export");
	};
	assert_eq!(
		docs.contents.as_deref().map(str::trim),
		Some("Re-exported API.")
	);
}

const ALIASED_RESOURCE_REEXPORT: &str = r#"
(component
  (type $api (instance
    (export "first" (type $first (sub resource)))
    (export "second" (type (eq $first)))
    (export "read" (func (result u32)))))
  (import "example:host/api@1" (version-suffix ".2.3") (external-id "host-api")
    (instance $host (type $api)))
  (alias export $host "first" (type $first))
  (alias export $host "read" (func $read))
  (instance $guest
    (export "first" (type $first))
    (export "second" (type $first))
    (export "read" (func $read)))
  (export $api-export "example:host/api@1.2.3" (external-id "guest-api") (instance $guest))
  (alias export $api-export "read" (func $reexported-read))
  (instance $after (export "read" (func $reexported-read)))
  (alias export $after "read" (func $after-read))
  (export "after" (func $after-read)))
"#;

#[test]
fn inference_recovers_resource_reexports_through_named_bindings() {
	let named_import = ALIASED_RESOURCE_REEXPORT.replace(
		r#"(import "example:host/api@1""#,
		r#"(import "host" (implements "example:host/api@1")"#,
	);
	for (wat, import, export) in [
		(
			named_resource_export(&named_import),
			"host: api",
			"guest: api",
		),
		(
			named_resource_export(ALIASED_RESOURCE_REEXPORT),
			"api",
			"guest: api",
		),
		(named_import, "host: api", "api"),
	] {
		let expected = World::from_source(
			"world.wit",
			format!(
				r#"
package example:host@1.2.3;
interface api {{ resource first; type second = first; read: func() -> u32; }}
world root {{
  @external-id("host-api") import {import};
  @external-id("guest-api") export {export};
  export after: func() -> u32;
}}
"#
			),
		)
		.unwrap();
		let component = wat::parse_str(&wat).unwrap();
		let inferred = ResolvedWorld::from_component(&component).unwrap();
		let differences = expected.resolved().differences(&inferred);
		assert!(differences.is_empty(), "{differences:?}");
	}
}

fn named_resource_export(wat: &str) -> String {
	wat.replace(
		r#"(export $api-export "example:host/api@1.2.3""#,
		r#"(export $api-export "guest" (implements "example:host/api@1.2.3")"#,
	)
}

#[test]
fn inference_checks_reexported_resource_identities_and_signatures() {
	let split = ALIASED_RESOURCE_REEXPORT
		.replacen(
			"(instance $guest",
			"(type $other (resource (rep i32))) (instance $guest",
			1,
		)
		.replace(
			r#"(export "second" (type $first))"#,
			r#"(export "second" (type $other))"#,
		);
	let collapsed = ALIASED_RESOURCE_REEXPORT.replace("(type (eq $first))", "(type (sub resource))");
	for invalid in [split, named_resource_export(&collapsed), collapsed] {
		let component = wat::parse_str(invalid).unwrap();
		let error = ResolvedWorld::from_component(&component).unwrap_err();
		assert!(
			matches!(&error, WorldError::Component { message }
				if message.contains("`second` has a different resource identity")),
			"{error:?}"
		);
	}

	let wrong_signature = ALIASED_RESOURCE_REEXPORT.replace(
		r#"(alias export $host "read" (func $read))"#,
		r#"
  (core module $m (func (export "read") (result i64) i64.const 0))
  (core instance $i (instantiate $m))
  (func $read (result u64) (canon lift (core func $i "read")))
"#,
	);
	for invalid in [named_resource_export(&wrong_signature), wrong_signature] {
		let component = wat::parse_str(invalid).unwrap();
		let error = ResolvedWorld::from_component(&component).unwrap_err();
		assert!(
			matches!(&error, WorldError::Component { message }
				if message.contains("inferred WIT signatures") && message.contains("read")),
			"{error:?}"
		);
	}
}

#[test]
fn inference_accepts_resource_bearing_implements_aliases() {
	let declared = World::from_source(
		"world.wit",
		r#"
package example:host@1.2.3;
interface api { resource item { get: func() -> u32; } }
world w { import foo: api; import bar: api; }
"#,
	)
	.unwrap();
	let component = wat::parse_str(
		r#"
(component
  (type $api (instance
    (export "item" (type $item (sub resource)))
    (type $borrowed (borrow $item))
    (export "[method]item.get" (func (param "self" $borrowed) (result u32)))))
  (import "foo" (implements "example:host/api@1") (version-suffix ".2.3") (instance (type $api)))
  (import "bar" (implements "example:host/api@1") (version-suffix ".2.3") (instance (type $api))))
"#,
	)
	.unwrap();
	let inferred = ResolvedWorld::from_component(&component).unwrap();
	assert!(declared.resolved().is_equivalent(&inferred));
}

#[cfg(unix)]
#[test]
fn directory_packages_claim_wit_sources_before_standalone_aliases() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	let deps = root.join("deps");
	let parts = deps.join("parts");
	let nested = parts.join("deps/extra");
	fs::create_dir_all(&nested).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(parts.join("api.wit"), DEP).unwrap();
	fs::write(
		parts.join("other.wit"),
		"package test:dep@0.1.0; interface other {}",
	)
	.unwrap();
	fs::write(
		nested.join("extra.wit"),
		"package test:extra; interface extra {}",
	)
	.unwrap();
	fs::write(
		deps.join("01-before.wit"),
		"package test:before; interface before {}",
	)
	.unwrap();
	fs::write(
		deps.join("zz-after.wit"),
		"package test:after; interface after {}",
	)
	.unwrap();
	let expected = World::from_dir(root).unwrap().to_packages();

	for (target, alias) in [
		("parts/api.wit", "00-parts.wit"),
		("parts/api.wit", "parts.wit"),
		("parts/deps/extra/extra.wit", "00-extra.wit"),
		("../world.wit", "00-root.wit"),
	] {
		symlink(target, deps.join(alias)).unwrap();
	}
	assert_eq!(World::from_dir(root).unwrap().to_packages(), expected);
}

#[cfg(unix)]
#[test]
fn each_package_loads_its_own_shared_headerless_source() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	let deps = root.join("deps");
	let first = deps.join("first");
	let second = deps.join("second");
	fs::create_dir_all(&first).unwrap();
	fs::create_dir_all(&second).unwrap();
	fs::write(
		root.join("world.wit"),
		"package test:root; world w { import test:first/shared; import test:second/shared; }",
	)
	.unwrap();
	fs::write(first.join("package.wit"), "package test:first;").unwrap();
	fs::write(second.join("package.wit"), "package test:second;").unwrap();
	for package in [&first, &second] {
		fs::write(
			package.join("shared.wit"),
			"interface shared { read: func() -> u32; }",
		)
		.unwrap();
	}
	let expected = World::from_dir(root).unwrap().to_packages();

	fs::remove_file(second.join("shared.wit")).unwrap();
	symlink("../first/shared.wit", second.join("shared.wit")).unwrap();
	symlink("shared.wit", second.join("z-duplicate.wit")).unwrap();
	symlink("first/shared.wit", deps.join("00-standalone.wit")).unwrap();
	assert_eq!(World::from_dir(root).unwrap().to_packages(), expected);
}

#[cfg(unix)]
#[test]
fn reports_inaccessible_dependency_packages() {
	use std::{io::ErrorKind, os::unix::fs::PermissionsExt as _};

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	let deps = root.join("deps");
	let package = deps.join("dep");
	fs::create_dir_all(&package).unwrap();
	fs::write(root.join("world.wit"), ADDER).unwrap();
	fs::write(package.join("host.wit"), DEP).unwrap();

	let permissions = fs::metadata(&deps).unwrap().permissions();
	fs::set_permissions(&deps, fs::Permissions::from_mode(0o600)).unwrap();
	let entries =
		fs::read_dir(&deps).and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>());
	let lookup = fs::metadata(&package);
	let denied = World::from_dir(root);
	fs::set_permissions(&deps, permissions).unwrap();

	assert_eq!(entries.unwrap().len(), 1);
	if let Err(error) = lookup {
		assert_eq!(error.kind(), ErrorKind::PermissionDenied);
		assert!(
			matches!(&denied, Err(WorldError::Io { path, source })
			if path == &package && source.kind() == ErrorKind::PermissionDenied),
			"{denied:?}"
		);
	}
	assert_eq!(
		World::from_dir(root)
			.unwrap()
			.packages()
			.dependencies()
			.len(),
		1
	);
}

#[cfg(unix)]
#[test]
fn ignores_ignored_dangling_dependency_symlinks_but_reports_broken_wit_ones() {
	use std::os::unix::fs::symlink;

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let deps = root.join("deps");
	fs::create_dir_all(&deps).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(deps.join("dep.wit"), DEP).unwrap();
	// A dangling symlink that is not a WIT package entry is ignored.
	symlink(deps.join("missing.wasm"), deps.join("ignored.wasm")).unwrap();

	let world = World::from_dir(&root).unwrap();
	assert_eq!(world.name(), "app");
	assert_eq!(world.packages().dependencies().len(), 1);

	// A dangling symlink named like a WIT package entry is reported as an I/O error.
	symlink(deps.join("missing.wit"), deps.join("broken.wit")).unwrap();
	let error = World::from_dir(&root).unwrap_err();
	assert!(matches!(error, WorldError::Io { .. }), "{error:?}");
}

#[cfg(unix)]
#[test]
fn reports_broken_wit_entries_inside_package_directories() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	let dep = root.join("deps/dep");
	fs::create_dir_all(&dep).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(dep.join("host.wit"), DEP).unwrap();
	fs::create_dir(root.join("ignored.wit")).unwrap();
	symlink("missing.txt", dep.join("ignored.txt")).unwrap();
	assert!(World::from_dir(root).is_ok());

	for package in [root, dep.as_path()] {
		let broken = package.join("broken.wit");
		symlink("missing.wit", &broken).unwrap();
		let error = World::from_dir(root).unwrap_err();
		assert!(
			matches!(&error, WorldError::Io { path, source }
				if path == &broken && source.kind() == ErrorKind::NotFound),
			"{error:?}"
		);
		fs::remove_file(broken).unwrap();
	}
}

#[test]
fn reports_non_directory_dependency_entries() {
	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	fs::write(root.join("world.wit"), ADDER).unwrap();
	assert!(World::from_dir(root).is_ok());

	let deps = root.join("deps");
	fs::write(&deps, "not a directory").unwrap();
	let error = World::from_dir(root).unwrap_err();
	assert!(
		matches!(&error, WorldError::Io { path, .. } if path == &deps),
		"{error:?}"
	);
}

#[cfg(unix)]
#[test]
fn reports_a_dangling_nested_dependency_directory() {
	use std::{io::ErrorKind, os::unix::fs::symlink};

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path();
	let package = root.join("deps/host");
	fs::create_dir_all(&package).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(package.join("host.wit"), DEP).unwrap();
	let deps = package.join("deps");
	symlink("nested", &deps).unwrap();
	let error = World::from_dir(root).unwrap_err();
	assert!(
		matches!(&error, WorldError::Io { path, source }
		if path == &deps && source.kind() == ErrorKind::NotFound),
		"{error:?}"
	);

	fs::create_dir(package.join("nested")).unwrap();
	assert!(World::from_dir(root).is_ok());
}

#[cfg(unix)]
#[test]
fn rejects_nonregular_wit_dependencies() {
	use std::{process::Command, sync::mpsc, thread, time::Duration};

	let temp = tempfile::tempdir().unwrap();
	let root = temp.path().join("project");
	let deps = root.join("deps");
	fs::create_dir_all(&deps).unwrap();
	fs::write(root.join("world.wit"), USES_DEP).unwrap();
	fs::write(deps.join("dep.wit"), DEP).unwrap();
	assert!(World::from_dir(&root).is_ok());

	let special = deps.join("special.wit");
	assert!(Command::new("mkfifo")
		.arg(&special)
		.status()
		.unwrap()
		.success());
	let (send, receive) = mpsc::channel();
	let worker = thread::spawn(move || send.send(World::from_dir(root).map(drop)).unwrap());
	let error = receive
		.recv_timeout(Duration::from_secs(5))
		.expect("WIT loading blocked")
		.unwrap_err();
	worker.join().unwrap();
	assert!(
		matches!(&error, WorldError::Io { path, source }
			if path == &special && source.kind() == std::io::ErrorKind::InvalidInput),
		"{error:?}"
	);
}

#[test]
fn external_ids_are_semantic_differences() {
	let annotated = r#"
package example:host;
interface api {
    @external-id("status-type")
    type status = u32;
    @external-id("read-fn")
    read: func() -> status;
}
world app {
    @external-id("api-import")
    import api;
}
"#;
	let plain = r#"
package example:host;
interface api {
    type status = u32;
    read: func() -> status;
}
world app {
    import api;
}
"#;
	let first = World::from_source("first.wit", annotated).unwrap();
	let same = World::from_source("same.wit", annotated).unwrap();
	let plain = World::from_source("plain.wit", plain).unwrap();
	let import_changed = World::from_source(
		"import.wit",
		annotated.replace("api-import", "other-import"),
	)
	.unwrap();
	let type_changed =
		World::from_source("type.wit", annotated.replace("status-type", "other-type")).unwrap();
	let function_changed =
		World::from_source("function.wit", annotated.replace("read-fn", "other-fn")).unwrap();

	assert!(first.resolved().differences(same.resolved()).is_empty());
	for other in [&plain, &import_changed, &type_changed, &function_changed] {
		assert!(
			!first.resolved().differences(other.resolved()).is_empty(),
			"an external id change should make the worlds differ"
		);
	}
	for other in [&plain, &import_changed] {
		let differences = first.resolved().differences(other.resolved());
		assert!(
			differences
				.iter()
				.any(|difference| difference.contains("external id")),
			"{differences:?}"
		);
	}
}

#[test]
fn implements_targets_are_semantic_differences() {
	let first = r#"
package example:host;
interface first { read: func(); }
interface second { read: func(); }
world app { import host: first; }
"#;
	let second = first.replace("import host: first;", "import host: second;");
	let first = World::from_source("first.wit", first).unwrap();
	let same =
		World::from_source("same.wit", first.packages().root().sources()[0].contents()).unwrap();
	let second = World::from_source("second.wit", second).unwrap();

	assert!(first.resolved().differences(same.resolved()).is_empty());
	let differences = first.resolved().differences(second.resolved());
	assert!(
		differences
			.iter()
			.any(|difference| difference.contains("implements interface")),
		"{differences:?}"
	);
}

#[test]
fn compares_large_worlds_with_indexed_names() {
	let mut source = String::from("package test:generated; world app {\n");
	for index in 0..2000 {
		source.push_str(&format!("export method{index}: func(x: s32) -> s32;\n"));
	}
	source.push('}');

	let first = World::from_source("first.wit", &source).unwrap();
	let second = World::from_source("second.wit", &source).unwrap();
	assert!(first.resolved().differences(second.resolved()).is_empty());

	let changed = source.replace(
		"export method0: func(x: s32) -> s32;",
		"export method0: func(x: s32) -> s64;",
	);
	let changed = World::from_source("changed.wit", changed).unwrap();
	let differences = first.resolved().differences(changed.resolved());
	assert!(
		differences
			.iter()
			.any(|difference| difference.contains("export `method0`")),
		"{differences:?}"
	);
}
