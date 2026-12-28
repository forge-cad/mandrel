//! Integration tests for the embeddable runtime host.

use std::process::Command;

use mandrel_artifact::Artifact;
use mandrel_runtime::{wasmtime, wasmtime::Config, Runtime, RuntimeError, WorldValidation};
use mandrel_wit::{ResolvedWorld, World, WIT_METADATA_VERSION};

const ADDER_WIT: &str = r#"
package test:adder;

world adder {
    export add: func(a: s32, b: s32) -> s32;
}
"#;

const ADDER_WAT: &str = r#"
(component
  (core module $m
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))
  (core instance $i (instantiate $m))
  (func (export "add") (param "a" s32) (param "b" s32) (result s32)
    (canon lift (core func $i "add"))))
"#;

const HOST_WIT: &str = r#"
package test:host;

world host {
    import double: func(x: s32) -> s32;
    export compute: func(x: s32) -> s32;
}
"#;

const HOST_WAT: &str = r#"
(component
  (import "double" (func $double (param "x" s32) (result s32)))
  (core module $m
    (import "" "double" (func $double_fn (param i32) (result i32)))
    (func (export "compute") (param i32) (result i32)
      local.get 0
      call $double_fn))
  (core func $double_lowered (canon lower (func $double)))
  (core instance $i (instantiate $m
    (with "" (instance
      (export "double" (func $double_lowered))))))
  (func (export "compute") (param "x" s32) (result s32)
    (canon lift (core func $i "compute"))))
"#;

fn artifact(wit: &str, wat: &str) -> Artifact {
	let world = World::from_source("world.wit", wit).unwrap();
	let binary = wat::parse_str(wat).unwrap();
	let component = world.packages().embed_in_component(&binary).unwrap();
	Artifact::from_world(component, &world)
}

fn artifact_without_metadata(wit: &str, wat: &str) -> Artifact {
	let world = World::from_source("world.wit", wit).unwrap();
	Artifact::from_world(wat.as_bytes().to_vec(), &world)
}

#[test]
fn infers_and_compiles_a_reexported_resource_interface() {
	let artifact = artifact(
		r#"
package example:host;
interface api { resource item; }
world app { import api; export api; }
"#,
		r#"
(component
  (type $api (instance (export "item" (type (sub resource)))))
  (import "example:host/api" (instance $host (type $api)))
  (export "example:host/api" (instance $host)))
"#,
	);
	let runtime = Runtime::new().unwrap();
	assert_eq!(
		runtime.compile(&artifact).unwrap().validation(),
		WorldValidation::Verified
	);
	let declared = artifact.world().unwrap();
	let inferred = ResolvedWorld::from_component(artifact.component()).unwrap();
	assert!(declared.resolved().is_equivalent(&inferred));
}

#[test]
fn strict_compile_preserves_distinct_resource_declarations() {
	let wit = r#"
package example:host@1.2.3;
interface api { resource first; resource second; resource third; }
world app { export api; }
"#;
	let wat = r#"
(component
  (type $first (resource (rep i32)))
  (type $second (resource (rep i32)))
  (type $third (resource (rep i32)))
  (instance $api
    (export "first" (type $first))
    (export "second" (type $first))
    (export "third" (type $third)))
  (export "example:host/api@1" (version-suffix ".2.3") (instance $api)))
"#;
	let runtime = Runtime::new().unwrap();
	let merged = artifact(wit, wat);
	let result = runtime.compile(&merged);
	assert!(
		matches!(result, Err(RuntimeError::ComponentInterface { message })
		if message.contains("first") && message.contains("second"))
	);
	assert!(runtime.compile_unverified(&merged).is_ok());

	let separate = wat.replace(
		r#"(export "second" (type $first))"#,
		r#"(export "second" (type $second))"#,
	);
	let aliased = wit.replace("resource second;", "type second = first;");
	for valid in [artifact(wit, &separate), artifact(&aliased, wat)] {
		assert_eq!(
			runtime.compile(&valid).unwrap().validation(),
			WorldValidation::Verified
		);
	}
}

#[test]
fn strict_compile_requires_resource_aliases_to_share_identity() {
	let fixtures = [
		(
			"world type imports",
			r#"
package example:host;
world app { resource first; type second = first; }
"#,
			r#"
(component
  (import "first" (type $first (sub resource)))
  (import "second" (type (sub resource))))
"#,
		),
		(
			"members of one interface",
			r#"
package example:host;
interface api { resource first; type second = first; }
world app { import api; }
"#,
			r#"
(component
  (import "example:host/api" (instance
    (export "first" (type $first (sub resource)))
    (export "second" (type (sub resource))))))
"#,
		),
		(
			"resources shared through use",
			r#"
package example:host;
interface base { resource first; }
interface dependent { use base.{first as second}; }
world app { import base; import dependent; }
"#,
			r#"
(component
  (import "example:host/base" (instance $base
    (export "first" (type (sub resource)))))
  (alias export $base "first" (type $first))
  (import "example:host/dependent" (instance
    (export "second" (type (sub resource))))))
"#,
		),
	];
	let runtime = Runtime::new().unwrap();
	for (label, wit, wat) in fixtures {
		let split = artifact(wit, wat);
		let expected = wat.replace(
			r#""second" (type (sub resource))"#,
			r#""second" (type (eq $first))"#,
		);
		let verified = runtime
			.compile(&artifact(wit, &expected))
			.unwrap_or_else(|error| panic!("{label}: {error}"));
		assert_eq!(verified.validation(), WorldValidation::Verified);
		let result = runtime.compile(&split).map(|program| program.validation());
		assert!(
			matches!(&result, Err(RuntimeError::ComponentInterface { message })
			if message.contains("first") && message.contains("second") && message.contains("alias")),
			"{label}: {result:?}"
		);
		assert_eq!(
			runtime.compile_unverified(&split).unwrap().validation(),
			WorldValidation::TopLevelOnly
		);
	}
}

#[test]
fn typed_calls_preserve_state_and_accept_rust_values() {
	let runtime = Runtime::new().unwrap();
	let artifact = artifact(ADDER_WIT, ADDER_WAT);
	let linker = runtime.linker::<()>();
	let mut session = runtime.instantiate(&artifact, &linker, ()).unwrap();

	let (sum,): (i32,) = session.call_typed("add", (2, 3)).unwrap();
	assert_eq!(sum, 5);
	let (sum,): (i32,) = session.call_typed("add", (10, 20)).unwrap();
	assert_eq!(sum, 30);
}

#[test]
fn dynamic_calls_use_component_values() {
	use wasmtime::component::Val;

	let runtime = Runtime::new().unwrap();
	let artifact = artifact(ADDER_WIT, ADDER_WAT);
	let mut session = runtime
		.instantiate(&artifact, &runtime.linker::<()>(), ())
		.unwrap();

	let mut results = [Val::S32(0)];
	session
		.call_dynamic("add", &[Val::S32(4), Val::S32(6)], &mut results)
		.unwrap();
	assert!(matches!(results[0], Val::S32(10)));
}

#[test]
fn host_imports_use_embedder_state_and_linker() {
	struct HostState {
		factor: i32,
	}

	let runtime = Runtime::new().unwrap();
	let artifact = artifact(HOST_WIT, HOST_WAT);
	let mut linker: wasmtime::component::Linker<HostState> = runtime.linker();
	linker
		.root()
		.func_wrap("double", |store, (x,): (i32,)| {
			Ok::<_, wasmtime::Error>((x * store.data().factor,))
		})
		.unwrap();

	let mut session = runtime
		.instantiate(&artifact, &linker, HostState { factor: 3 })
		.unwrap();
	let (result,): (i32,) = session.call_typed("compute", (7,)).unwrap();
	assert_eq!(result, 21);
	assert_eq!(session.state().factor, 3);
	session.state_mut().factor = 4;

	let (result,): (i32,) = session.call_typed("compute", (7,)).unwrap();
	assert_eq!(result, 28);
}

#[test]
fn errors_identify_the_failing_stage() {
	let runtime = Runtime::new().unwrap();
	let good = artifact(ADDER_WIT, ADDER_WAT);
	let mut session = runtime
		.instantiate(&good, &runtime.linker::<()>(), ())
		.unwrap();

	let error = session.call_typed::<(), ()>("missing", ()).unwrap_err();
	assert!(matches!(error, RuntimeError::Export { name, .. } if name == "missing"));

	let error = session.call_dynamic("missing", &[], &mut []).unwrap_err();
	assert!(matches!(error, RuntimeError::MissingExport { name } if name == "missing"));

	let (_,): (i32,) = session.call_typed("add", (1, 2)).unwrap();
	let error = session
		.call_typed::<(i32, i32), (i32, i32)>("add", (1, 2))
		.unwrap_err();
	assert!(matches!(error, RuntimeError::Export { name, .. } if name == "add"));

	let bad = Artifact::from_world(
		b"not wasm".to_vec(),
		&World::from_source("world.wit", ADDER_WIT).unwrap(),
	);
	let error = match runtime.compile(&bad) {
		Ok(_) => panic!("expected a compile error"),
		Err(error) => error,
	};
	assert!(matches!(error, RuntimeError::Compile(_)));

	let linkless: wasmtime::component::Linker<()> = runtime.linker();
	let error = match runtime.instantiate(&artifact(HOST_WIT, HOST_WAT), &linkless, ()) {
		Ok(_) => panic!("expected an instantiation error"),
		Err(error) => error,
	};
	assert!(matches!(error, RuntimeError::Instantiate(_)));
}

const MAIN_WIT: &str = r#"
package test:main;

world main {
    export run: func();
}
"#;

const MAIN_WAT: &str = r#"
(component
  (core module $m
    (func (export "run")))
  (core instance $i (instantiate $m))
  (func (export "run") (canon lift (core func $i "run"))))
"#;

#[test]
fn process_binary_inspects_and_runs_a_self_contained_artifact() {
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("main.mandrel-artifact");
	artifact(MAIN_WIT, MAIN_WAT).write(&path).unwrap();
	let binary = env!("CARGO_BIN_EXE_mandrel-runtime");

	let inspect = Command::new(binary)
		.args(["inspect"])
		.arg(&path)
		.output()
		.unwrap();
	assert!(
		inspect.status.success(),
		"inspect failed: {}",
		String::from_utf8_lossy(&inspect.stderr)
	);
	let stdout = String::from_utf8_lossy(&inspect.stdout);
	assert!(
		stdout.lines().any(|line| line == "format version: 1"),
		"{stdout}"
	);
	assert!(stdout.contains("declared world: main"), "{stdout}");
	assert!(stdout.contains("component exports:"), "{stdout}");
	assert!(stdout.contains("  run (function)"), "{stdout}");

	let run = Command::new(binary)
		.args(["run"])
		.arg(&path)
		.output()
		.unwrap();
	assert!(
		run.status.success(),
		"run failed: {}",
		String::from_utf8_lossy(&run.stderr)
	);
	assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[cfg(unix)]
#[test]
fn process_binary_rejects_artifact_fifos_without_waiting_for_a_writer() {
	use std::{
		os::unix::fs::symlink,
		process::Stdio,
		thread,
		time::{Duration, Instant},
	};

	let temp = tempfile::tempdir().unwrap();
	let fifo = temp.path().join("artifact.fifo");
	let alias = temp.path().join("alias.artifact");
	assert!(Command::new("mkfifo")
		.arg(&fifo)
		.status()
		.unwrap()
		.success());
	symlink(&fifo, &alias).unwrap();

	for command in ["inspect", "run"] {
		for path in [&fifo, &alias] {
			let mut child = Command::new(env!("CARGO_BIN_EXE_mandrel-runtime"))
				.arg(command)
				.arg(path)
				.stderr(Stdio::piped())
				.spawn()
				.unwrap();
			let deadline = Instant::now() + Duration::from_secs(5);
			while child.try_wait().unwrap().is_none() {
				if Instant::now() >= deadline {
					let _ = child.kill();
					child.wait().unwrap();
					panic!("{command} blocked opening {}", path.display());
				}
				thread::sleep(Duration::from_millis(10));
			}
			let output = child.wait_with_output().unwrap();
			let stderr = String::from_utf8_lossy(&output.stderr);
			assert!(!output.status.success());
			assert!(
				stderr.contains("expected a regular artifact file"),
				"{stderr}"
			);
			assert!(stderr.contains(&*path.to_string_lossy()), "{stderr}");
		}
	}
}

#[test]
fn default_runtime_and_process_binary_check_annotated_exports() {
	let wit = r#"
package test:main;
world main {
    @external-id("expected")
    export run: func();
}
"#;
	let wat = r#"
(component
  (core module $m (func (export "run")))
  (core instance $i (instantiate $m))
  (func $run (canon lift (core func $i "run")))
  (export "run" (external-id "expected") (func $run)))
"#;
	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("annotated.mandrel-artifact");
	let annotated = artifact(wit, wat);
	let runtime = Runtime::new().unwrap();
	assert_eq!(
		runtime.compile(&annotated).unwrap().validation(),
		WorldValidation::Verified
	);
	let mut config = Config::new();
	config
		.wasm_component_model_implements(false)
		.wasm_component_model_canonical_names(false);
	let custom = Runtime::with_config(config).unwrap();
	assert!(matches!(
		custom.compile(&annotated),
		Err(RuntimeError::Compile(_))
	));
	annotated.write(&path).unwrap();
	let binary = env!("CARGO_BIN_EXE_mandrel-runtime");
	for (command, expected) in [("inspect", "  run (function)"), ("run", "ok")] {
		let output = Command::new(binary)
			.arg(command)
			.arg(&path)
			.output()
			.unwrap();
		assert!(
			output.status.success(),
			"{command}: {}",
			String::from_utf8_lossy(&output.stderr)
		);
		assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
	}

	let mismatched = artifact(wit, &wat.replace("expected", "alternate"));
	assert!(
		matches!(runtime.compile(&mismatched), Err(RuntimeError::WorldMismatch { differences })
		if differences.iter().any(|difference| difference.contains("different external id")))
	);
	mismatched.write(&path).unwrap();
	for command in ["inspect", "run"] {
		let output = Command::new(binary)
			.arg(command)
			.arg(&path)
			.output()
			.unwrap();
		assert!(
			!output.status.success(),
			"{command} accepted a mismatched annotation"
		);
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			stderr.contains("different external id"),
			"{command}: {stderr}"
		);
	}
}

#[test]
fn compiled_program_can_be_instantiated_more_than_once() {
	let runtime = Runtime::new().unwrap();
	let program = runtime.compile(&artifact(ADDER_WIT, ADDER_WAT)).unwrap();
	assert_eq!(program.world().name(), "adder");

	let mut first = program.instantiate_without_imports(()).unwrap();
	let mut second = program.instantiate_without_imports(()).unwrap();
	let (a,): (i32,) = first.call_typed("add", (1, 1)).unwrap();
	let (b,): (i32,) = second.call_typed("add", (2, 2)).unwrap();
	assert_eq!((a, b), (2, 4));
}

const START_WIT: &str = r#"
package test:start;

world start {
    export run: func();
}
"#;

const START_WAT: &str = r#"
(component
  (core module $m
    (func $start
      (local i32)
      (loop $loop
        (local.get 0)
        (i32.const 1)
        (i32.add)
        (local.set 0)
        (local.get 0)
        (i32.const 1000)
        (i32.lt_u)
        (br_if $loop)))
    (start $start)
    (func (export "run")))
  (core instance $i (instantiate $m))
  (func (export "run") (canon lift (core func $i "run"))))
"#;

const ONE_ARG_WIT: &str = r#"
package test:adder;

world adder {
    export add: func(a: s32) -> s32;
}
"#;

#[test]
fn caller_built_store_limits_apply_before_start_functions() {
	let mut config = Config::new();
	config.consume_fuel(true);
	let runtime = Runtime::with_config(config).unwrap();
	let program = runtime.compile(&artifact(START_WIT, START_WAT)).unwrap();
	let linker = runtime.linker::<()>();

	let mut store = mandrel_runtime::wasmtime::Store::new(runtime.engine(), ());
	store.set_fuel(1_000_000).unwrap();
	let mut session = program.instantiate_in(store, &linker).unwrap();
	session.call_typed::<(), ()>("run", ()).unwrap();
	// The start function consumed fuel from the store we supplied.
	assert!(session.store().get_fuel().unwrap() < 1_000_000);

	let mut empty = mandrel_runtime::wasmtime::Store::new(runtime.engine(), ());
	empty.set_fuel(0).unwrap();
	let error = match program.instantiate_in(empty, &linker) {
		Ok(_) => panic!("a zero-fuel store should trap in the start function"),
		Err(error) => error,
	};
	assert!(matches!(error, RuntimeError::Instantiate(_)), "{error:?}");
}

#[test]
fn caller_built_store_must_come_from_the_programs_engine() {
	let runtime = Runtime::new().unwrap();
	let other = Runtime::new().unwrap();
	let program = runtime.compile(&artifact(ADDER_WIT, ADDER_WAT)).unwrap();
	let linker = runtime.linker::<()>();
	let foreign_store = mandrel_runtime::wasmtime::Store::new(other.engine(), ());

	let error = match program.instantiate_in(foreign_store, &linker) {
		Ok(_) => panic!("a store from another engine should be rejected"),
		Err(error) => error,
	};
	assert!(matches!(error, RuntimeError::EngineMismatch));
}

#[test]
fn deep_validation_rejects_mismatched_worlds_and_signatures() {
	let runtime = Runtime::new().unwrap();

	let verified = runtime.compile(&artifact(ADDER_WIT, ADDER_WAT)).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);

	// Different export names: deep and top-level validation both reject it.
	let wrong_world = artifact(ADDER_WIT, MAIN_WAT);
	let error = match runtime.compile(&wrong_world) {
		Ok(_) => panic!("a mismatched world should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("missing export `add`"))
				&& differences.iter().any(|difference| difference.contains("unexpected export `run`"))),
		"{error:?}"
	);
	let error = match runtime.compile_unverified(&wrong_world) {
		Ok(_) => panic!("a mismatched top-level interface should be rejected"),
		Err(error) => error,
	};
	assert!(matches!(error, RuntimeError::WorldMismatch { .. }));

	// Same top-level names and kinds, different function signature: deep validation rejects it,
	// the explicit top-level-only opt-out accepts it.
	let wrong_signature = artifact(ONE_ARG_WIT, ADDER_WAT);
	let error = match runtime.compile(&wrong_signature) {
		Ok(_) => panic!("a signature mismatch should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(error, RuntimeError::ComponentInterface { .. }),
		"{error:?}"
	);

	let unverified = runtime.compile_unverified(&wrong_signature).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);
}

const CORE_IMPORT_WIT: &str = r#"
package test:core-import;

world app {
    export run: func();
}
"#;

const CORE_IMPORT_WAT: &str = r#"
(component
  (core type $empty (module))
  (import "helper" (core module $helper (type $empty)))
  (core module $m
    (func (export "run")))
  (core instance $i (instantiate $m))
  (func (export "run") (canon lift (core func $i "run"))))
"#;

const FLAGS_WIT: &str = r#"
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
"#;

const FLAGS_WAT: &str = r#"
(component
  (import "api" (instance
    (type $t (flags "read" "write"))
    (export "mode" (type $mode (eq $t)))
    (export "select" (func (param "x" $mode))))))
"#;

#[test]
fn strict_compile_requires_embedded_metadata() {
	let runtime = Runtime::new().unwrap();
	let raw = artifact_without_metadata(ADDER_WIT, ADDER_WAT);

	let error = match runtime.compile(&raw) {
		Ok(_) => panic!("a component without embedded metadata should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(error, RuntimeError::MissingWorldMetadata),
		"{error:?}"
	);

	let unverified = runtime.compile_unverified(&raw).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);
	let mut session = runtime
		.instantiate_unverified(&raw, &runtime.linker::<()>(), ())
		.unwrap();
	let (sum,): (i32,) = session.call_typed("add", (1, 2)).unwrap();
	assert_eq!(sum, 3);
}

#[test]
fn strict_compile_accepts_transparent_aliases_in_embedded_signatures() {
	let source = r#"
package test:aliases;
world app {
    import host: interface {
        type status = u32;
        check: func(x: status) -> status;
    }
}
"#;
	let alias = World::from_source("alias.wit", source).unwrap();
	let primitive = World::from_source(
		"primitive.wit",
		source.replace("x: status) -> status", "x: u32) -> u32"),
	)
	.unwrap();
	let binary = wat::parse_str(
		r#"
(component
  (import "host" (instance
    (type $num u32)
    (export "status" (type $status (eq $num)))
    (export "check" (func (param "x" $status) (result $status))))))
"#,
	)
	.unwrap();
	let runtime = Runtime::new().unwrap();
	for (declared, embedded) in [(&alias, &primitive), (&primitive, &alias)] {
		let component = embedded.packages().embed_in_component(&binary).unwrap();
		let artifact = Artifact::from_world(component, declared);
		assert_eq!(
			runtime.compile(&artifact).unwrap().validation(),
			WorldValidation::Verified
		);
	}
}

#[test]
fn strict_compile_accepts_compound_aliases_in_embedded_types_and_signatures() {
	let source = r#"
package test:aliases;
world app {
    import host: interface {
        type values = list<u32>;
        type other = list<u32>;
        check: func(x: other) -> other;
    }
}
"#;
	let direct = World::from_source("direct.wit", source).unwrap();
	let indirect = World::from_source(
		"indirect.wit",
		source.replace("type other = list<u32>;", "type other = values;"),
	)
	.unwrap();
	let binary = wat::parse_str(
		r#"
(component
  (import "host" (instance
    (type $list (list u32))
    (export "values" (type $values (eq $list)))
    (export "other" (type $other (eq $values)))
    (export "check" (func (param "x" $other) (result $other))))))
"#,
	)
	.unwrap();
	let runtime = Runtime::new().unwrap();
	for (declared, embedded) in [(&direct, &indirect), (&indirect, &direct)] {
		let component = embedded.packages().embed_in_component(&binary).unwrap();
		let artifact = Artifact::from_world(component, declared);
		assert_eq!(
			runtime.compile(&artifact).unwrap().validation(),
			WorldValidation::Verified
		);
	}
}

#[test]
fn embedded_metadata_must_match_the_declared_world() {
	let runtime = Runtime::new().unwrap();
	let declared = World::from_source("world.wit", ADDER_WIT).unwrap();
	// The component implements the two-argument adder, but its embedded metadata describes the
	// one-argument world.
	let wrong_metadata = World::from_source("world.wit", ONE_ARG_WIT).unwrap();
	let binary = wat::parse_str(ADDER_WAT).unwrap();
	let component = wrong_metadata
		.packages()
		.embed_in_component(&binary)
		.unwrap();
	let artifact = Artifact::from_world(component, &declared);

	let error = match runtime.compile(&artifact) {
		Ok(_) => panic!("embedded metadata for another world should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("export `add`"))),
		"{error:?}"
	);
}

#[test]
fn strict_compile_rejects_undeclared_component_imports() {
	let runtime = Runtime::new().unwrap();
	let component = artifact(CORE_IMPORT_WIT, CORE_IMPORT_WAT);

	let error = match runtime.compile(&component) {
		Ok(_) => panic!("a component importing an undeclared core module should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("unexpected import `helper`"))),
		"{error:?}"
	);

	let error = match runtime.compile_unverified(&component) {
		Ok(_) => panic!("a component importing an undeclared core module should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(error, RuntimeError::WorldMismatch { .. }),
		"{error:?}"
	);
}

#[test]
fn documented_flags_match_a_component_without_flag_docs() {
	let runtime = Runtime::new().unwrap();
	let verified = runtime.compile(&artifact(FLAGS_WIT, FLAGS_WAT)).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);
}

const RESOURCE_WIT: &str = r#"
package example:host;

world app {
    resource item;
}
"#;

const RESOURCE_WAT: &str = r#"
(component
  (import "item" (type (sub resource))))
"#;

#[test]
fn world_level_resource_imports_match_component_resource_types() {
	let runtime = Runtime::new().unwrap();
	let fixture = artifact(RESOURCE_WIT, RESOURCE_WAT);

	let verified = runtime.compile(&fixture).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);

	let unverified = runtime.compile_unverified(&fixture).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);

	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("resource.mandrel-artifact");
	fixture.write(&path).unwrap();
	let inspect = Command::new(env!("CARGO_BIN_EXE_mandrel-runtime"))
		.args(["inspect"])
		.arg(&path)
		.output()
		.unwrap();
	assert!(
		inspect.status.success(),
		"inspect failed: {}",
		String::from_utf8_lossy(&inspect.stderr)
	);
	let stdout = String::from_utf8_lossy(&inspect.stdout);
	assert!(stdout.contains("  item (type)"), "{stdout}");
}

#[test]
fn process_binary_reports_metadata_error_causes() {
	let world = World::from_source("world.wit", ADDER_WIT).unwrap();
	let binary = wat::parse_str(ADDER_WAT).unwrap();
	let mut embedded = world.packages().embed_in_component(&binary).unwrap();
	let magic = embedded
		.windows(8)
		.position(|window| window == b"MNDRWIT\0")
		.expect("embedded metadata magic");
	embedded[magic + 8..magic + 10].copy_from_slice(&(WIT_METADATA_VERSION + 1).to_le_bytes());
	let artifact = Artifact::from_world(embedded, &world);

	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("unsupported.mandrel-artifact");
	artifact.write(&path).unwrap();
	let binary = env!("CARGO_BIN_EXE_mandrel-runtime");

	for command in ["inspect", "run"] {
		let output = Command::new(binary)
			.args([command])
			.arg(&path)
			.output()
			.unwrap();
		assert!(!output.status.success(), "{command} unexpectedly succeeded");
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			stderr.contains("unsupported WIT metadata version"),
			"{command} stderr did not preserve the cause: {stderr}"
		);
	}
}

const DUAL_INTERFACE_WIT: &str = r#"
package example:host;

interface api {
    read: func() -> u32;
}

world app {
    import api;
    export api;
}
"#;

const DUAL_INTERFACE_MATCH_WAT: &str = r#"
(component
  (type $incoming (instance (export "read" (func (result u32)))))
  (import "example:host/api" (instance $host (type $incoming)))
  (core module $m (func (export "read") (result i32) i32.const 0))
  (core instance $i (instantiate $m))
  (func $f (result u32) (canon lift (core func $i "read")))
  (instance $out (export "read" (func $f)))
  (export "example:host/api" (instance $out)))
"#;

const DUAL_INTERFACE_MISMATCH_WAT: &str = r#"
(component
  (type $incoming (instance (export "read" (func (result u32)))))
  (import "example:host/api" (instance $host (type $incoming)))
  (core module $m (func (export "read") (result i64) i64.const 0))
  (core instance $i (instantiate $m))
  (func $f (result u64) (canon lift (core func $i "read")))
  (instance $out (export "read" (func $f)))
  (export "example:host/api" (instance $out)))
"#;

#[test]
fn strict_compile_checks_imports_and_exports_independently() {
	let runtime = Runtime::new().unwrap();
	let matched = artifact(DUAL_INTERFACE_WIT, DUAL_INTERFACE_MATCH_WAT);
	let verified = runtime.compile(&matched).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);

	let mismatched = artifact(DUAL_INTERFACE_WIT, DUAL_INTERFACE_MISMATCH_WAT);
	let error = match runtime.compile(&mismatched) {
		Ok(_) => panic!("a mismatched exported interface should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(error, RuntimeError::ComponentInterface { .. }),
		"{error:?}"
	);

	let unverified = runtime.compile_unverified(&mismatched).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);
}

const TYPE_IMPORT_WIT: &str = r#"
package example:host;

world app {
    type status = u32;
    export read: func() -> status;
}
"#;

const TYPE_IMPORT_WAT: &str = r#"
(component
  (type $base u32)
  (import "status" (type $status (eq $base)))
  (core module $m
    (func (export "read") (result i32) i32.const 0))
  (core instance $i (instantiate $m))
  (func (export "read") (result $status)
    (canon lift (core func $i "read"))))
"#;

const EMPTY_WORLD_WIT: &str = r#"
package example:host;

world app {}
"#;

#[test]
fn world_level_type_imports_are_inventoried_and_validated() {
	let runtime = Runtime::new().unwrap();
	let fixture = artifact(TYPE_IMPORT_WIT, TYPE_IMPORT_WAT);
	let verified = runtime.compile(&fixture).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);
	let unverified = runtime.compile_unverified(&fixture).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);

	let temp = tempfile::tempdir().unwrap();
	let path = temp.path().join("type-import.mandrel-artifact");
	fixture.write(&path).unwrap();
	let inspect = Command::new(env!("CARGO_BIN_EXE_mandrel-runtime"))
		.args(["inspect"])
		.arg(&path)
		.output()
		.unwrap();
	assert!(
		inspect.status.success(),
		"inspect failed: {}",
		String::from_utf8_lossy(&inspect.stderr)
	);
	let stdout = String::from_utf8_lossy(&inspect.stdout);
	assert!(stdout.contains("  status (type)"), "{stdout}");

	let extra = artifact(EMPTY_WORLD_WIT, TYPE_IMPORT_WAT);
	let error = match runtime.compile(&extra) {
		Ok(_) => panic!("an undeclared type import should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("unexpected import `status`"))),
		"{error:?}"
	);
	let error = match runtime.compile_unverified(&extra) {
		Ok(_) => panic!("an undeclared type import should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("unexpected import `status`"))),
		"{error:?}"
	);
}

const EXTERNAL_ID_WIT: &str = r#"
package example:host;

world app {
    @external-id("expected")
    import read: func();
}
"#;

const EXTERNAL_ID_MATCH_WAT: &str =
	r#"(component (import "read" (external-id "expected") (func)))"#;

const EXTERNAL_ID_MISMATCH_WAT: &str =
	r#"(component (import "read" (external-id "alternate") (func)))"#;

fn annotations_runtime() -> Runtime {
	let mut config = Config::new();
	config
		.wasm_component_model_implements(true)
		.wasm_component_model_canonical_names(true);
	Runtime::with_config(config).unwrap()
}

#[test]
fn strict_compile_compares_world_item_external_ids() {
	let runtime = annotations_runtime();
	let matched = artifact(EXTERNAL_ID_WIT, EXTERNAL_ID_MATCH_WAT);
	let verified = runtime.compile(&matched).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);

	let mismatched = artifact(EXTERNAL_ID_WIT, EXTERNAL_ID_MISMATCH_WAT);
	let error = match runtime.compile(&mismatched) {
		Ok(_) => panic!("a different external id should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("external id"))),
		"{error:?}"
	);

	let declared = World::from_source("world.wit", EXTERNAL_ID_WIT).unwrap();
	let alternate = World::from_source(
		"world.wit",
		EXTERNAL_ID_WIT.replace("expected", "alternate"),
	)
	.unwrap();
	let binary = wat::parse_str(EXTERNAL_ID_MATCH_WAT).unwrap();
	let component = alternate.packages().embed_in_component(&binary).unwrap();
	let wrong_metadata = Artifact::from_world(component, &declared);
	let error = match runtime.compile(&wrong_metadata) {
		Ok(_) => panic!("different embedded annotations should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("external id"))),
		"{error:?}"
	);
}

const NESTED_EXTERNAL_ID_WIT: &str = r#"
package example:host;

interface api {
    @external-id("expected")
    read: func();
}

world app {
    import api;
}
"#;

const NESTED_EXTERNAL_ID_MATCH_WAT: &str = r#"
(component
  (import "example:host/api" (instance
    (type $f (func))
    (export "read" (external-id "expected") (func (type $f))))))
"#;

const NESTED_EXTERNAL_ID_MISMATCH_WAT: &str = r#"
(component
  (import "example:host/api" (instance
    (type $f (func))
    (export "read" (external-id "alternate") (func (type $f))))))
"#;

#[test]
fn strict_compile_compares_nested_interface_external_ids() {
	let runtime = annotations_runtime();
	let matched = artifact(NESTED_EXTERNAL_ID_WIT, NESTED_EXTERNAL_ID_MATCH_WAT);
	let verified = runtime.compile(&matched).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);

	let mismatched = artifact(NESTED_EXTERNAL_ID_WIT, NESTED_EXTERNAL_ID_MISMATCH_WAT);
	let error = match runtime.compile(&mismatched) {
		Ok(_) => panic!("a different nested external id should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("external id"))),
		"{error:?}"
	);
}

const DUAL_OCCURRENCE_WIT: &str = r#"
package example:host;

interface api {
    read: func();
    write: func();
}

world app {
    import api;
}
"#;

#[test]
fn strict_compile_requires_exact_interface_members() {
	let runtime = Runtime::new().unwrap();
	let fewer = r#"(component (import "example:host/api" (instance
		(type $f (func))
		(export "read" (func (type $f))))))"#;
	let missing = artifact(DUAL_OCCURRENCE_WIT, fewer);
	let error = match runtime.compile(&missing) {
		Ok(_) => panic!("an interface missing a member should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("missing member `write`"))),
		"{error:?}"
	);
	let unverified = runtime.compile_unverified(&missing).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);

	let narrower_wit = r#"
package example:host;
interface api { read: func(); }
world app { import api; }
"#;
	let more = r#"(component (import "example:host/api" (instance
		(type $f (func))
		(export "read" (func (type $f)))
		(export "write" (func (type $f))))))"#;
	let extra = artifact(narrower_wit, more);
	let error = match runtime.compile(&extra) {
		Ok(_) => panic!("an interface with an extra member should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("unexpected member `write`"))),
		"{error:?}"
	);
}

#[test]
fn strict_compile_enforces_exact_top_level_presence() {
	let runtime = Runtime::new().unwrap();
	let extra_export = artifact(
		EMPTY_WORLD_WIT,
		r#"(component (core module $m (func (export "run")))
			(core instance $i (instantiate $m))
			(func (export "run") (canon lift (core func $i "run"))))"#,
	);
	let error = match runtime.compile(&extra_export) {
		Ok(_) => panic!("an extra export should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("unexpected export `run`"))),
		"{error:?}"
	);

	let missing_import_wit = r#"
package example:host;
world app { import log: func(); }
"#;
	let missing_import = artifact(missing_import_wit, "(component)");
	let error = match runtime.compile(&missing_import) {
		Ok(_) => panic!("a missing import should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("missing import `log`"))),
		"{error:?}"
	);
}

const VERSIONED_DUAL_WIT: &str = r#"
package example:host@1.2.3;

interface api {
    read: func() -> u32;
}

world app {
    import api;
    export api;
}
"#;

#[test]
fn strict_compile_accepts_canonical_version_suffix_spellings() {
	let runtime = annotations_runtime();
	let full = artifact(
		VERSIONED_DUAL_WIT,
		r#"(component
			(type $in (instance (export "read" (func (result u32)))))
			(import "example:host/api@1.2.3" (instance $host (type $in)))
			(core module $m (func (export "read") (result i32) i32.const 0))
			(core instance $i (instantiate $m))
			(func $f (result u32) (canon lift (core func $i "read")))
			(instance $out (export "read" (func $f)))
			(export "example:host/api@1.2.3" (instance $out)))"#,
	);
	assert_eq!(
		runtime.compile(&full).unwrap().validation(),
		WorldValidation::Verified
	);

	let canonical = artifact(
		VERSIONED_DUAL_WIT,
		r#"(component
			(type $in (instance (export "read" (func (result u32)))))
			(import "example:host/api@1" (version-suffix ".2.3") (instance $host (type $in)))
			(core module $m (func (export "read") (result i32) i32.const 0))
			(core instance $i (instantiate $m))
			(func $f (result u32) (canon lift (core func $i "read")))
			(instance $out (export "read" (func $f)))
			(export "example:host/api@1" (version-suffix ".2.3") (instance $out)))"#,
	);
	let verified = runtime.compile(&canonical).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);
	for program in [verified, runtime.compile_unverified(&canonical).unwrap()] {
		let (import, _) = program.imports().next().unwrap();
		let (export, _) = program.exports().next().unwrap();
		assert_eq!(import, "example:host/api@1");
		assert_eq!(export, "example:host/api@1");

		let mut linker = runtime.linker::<()>();
		linker
			.instance(import)
			.unwrap()
			.func_wrap("read", |_, ()| Ok((42_u32,)))
			.unwrap();
		let mut session = program.instantiate(&linker, ()).unwrap();
		let api = program.component().get_export_index(None, export).unwrap();
		let read = program
			.component()
			.get_export_index(Some(&api), "read")
			.unwrap();
		let instance = *session.instance();
		let func = instance
			.get_typed_func::<(), (u32,)>(session.store_mut(), &read)
			.unwrap();
		assert_eq!(func.call(session.store_mut(), ()).unwrap(), (0,));
	}

	let wrong = artifact(
		VERSIONED_DUAL_WIT,
		r#"(component (import "example:host/api@1" (version-suffix ".2.4")
			(instance (export "read" (func (result u32))))))"#,
	);
	assert!(matches!(
		runtime.compile(&wrong),
		Err(RuntimeError::WorldMismatch { .. })
	));
}

#[test]
fn strict_compile_checks_duplicate_interfaces_under_canonical_names() {
	let runtime = annotations_runtime();
	let mismatched = artifact(
		VERSIONED_DUAL_WIT,
		r#"(component
			(type $in (instance (export "read" (func (result u32)))))
			(import "example:host/api@1" (version-suffix ".2.3") (instance $host (type $in)))
			(core module $m (func (export "read") (result i64) i64.const 0))
			(core instance $i (instantiate $m))
			(func $f (result u64) (canon lift (core func $i "read")))
			(instance $out (export "read" (func $f)))
			(export "example:host/api@1" (version-suffix ".2.3") (instance $out)))"#,
	);
	assert!(matches!(
		runtime.compile(&mismatched),
		Err(RuntimeError::ComponentInterface { .. })
	));
}

const IMPLEMENTS_WIT: &str = r#"
package example:host@1.2.3;

interface api {
    read: func();
}

world app {
    import host: api;
}
"#;

#[test]
fn strict_compile_matches_implements_interface_exactly() {
	let runtime = annotations_runtime();
	let correct = artifact(
		IMPLEMENTS_WIT,
		r#"(component (import "host" (implements "example:host/api@1") (version-suffix ".2.3")
			(instance (type $f (func)) (export "read" (func (type $f))))))"#,
	);
	assert_eq!(
		runtime.compile(&correct).unwrap().validation(),
		WorldValidation::Verified
	);

	let wrong = artifact(
		IMPLEMENTS_WIT,
		r#"(component (import "host" (implements "example:other/api")
			(instance (type $f (func)) (export "read" (func (type $f))))))"#,
	);
	let error = match runtime.compile(&wrong) {
		Ok(_) => panic!("a different implements interface should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("implements"))),
		"{error:?}"
	);
}

const ALIAS_TARGET_WIT: &str = r#"
package example:host;

interface first { read: func(); }
interface second { read: func(); }

world app {
    import host: first;
}
"#;

const ALIAS_TARGET_WAT: &str = r#"
(component
  (import "host" (implements "example:host/first") (instance
    (type $f (func))
    (export "read" (func (type $f))))))
"#;

#[test]
fn strict_compile_accepts_reordered_resource_interface_aliases_in_metadata() {
	let source = r#"
package example:host;
interface api { resource item; }
world app {
    import foo: api;
    import bar: api;
}
"#;
	let declared = World::from_source("declared.wit", source).unwrap();
	let embedded = World::from_source(
		"embedded.wit",
		source.replace(
			"import foo: api;\n    import bar: api;",
			"import bar: api;\n    import foo: api;",
		),
	)
	.unwrap();
	let binary = wat::parse_str(
		r#"
(component
  (import "foo" (implements "example:host/api")
    (instance (export "item" (type (sub resource)))))
  (import "bar" (implements "example:host/api")
    (instance (export "item" (type (sub resource))))))
"#,
	)
	.unwrap();
	let component = embedded.packages().embed_in_component(&binary).unwrap();
	let artifact = Artifact::from_world(component, &declared);
	assert_eq!(
		annotations_runtime()
			.compile(&artifact)
			.unwrap()
			.validation(),
		WorldValidation::Verified
	);
}

#[test]
fn strict_compile_compares_embedded_implements_targets() {
	let runtime = annotations_runtime();
	let declared = World::from_source("world.wit", ALIAS_TARGET_WIT).unwrap();
	let embedded = World::from_source(
		"embedded.wit",
		ALIAS_TARGET_WIT.replace("import host: first;", "import host: second;"),
	)
	.unwrap();
	let binary = wat::parse_str(ALIAS_TARGET_WAT).unwrap();
	let component = embedded.packages().embed_in_component(&binary).unwrap();
	let artifact = Artifact::from_world(component, &declared);

	let error = match runtime.compile(&artifact) {
		Ok(_) => panic!("different embedded implements metadata should be rejected"),
		Err(error) => error,
	};
	assert!(
		matches!(&error, RuntimeError::WorldMismatch { differences }
			if differences.iter().any(|difference| difference.contains("implements interface"))),
		"{error:?}"
	);
}

const VERSIONED_IMPORT_WIT: &str = r#"
package example:host@1.2.3;

interface api {
    read: func();
}

world app {
    import api;
}
"#;

const VERSIONED_EXPORT_WIT: &str = r#"
package example:host@1.2.3;

interface api {
    read: func();
}

world app {
    export api;
}
"#;

#[test]
fn strict_and_unverified_reject_duplicate_normalized_names() {
	let runtime = annotations_runtime();
	let duplicate_import = artifact(
		VERSIONED_IMPORT_WIT,
		r#"(component
			(import "example:host/api@1" (version-suffix ".2.3")
				(instance (export "read" (func))))
			(import "example:host/api@1.2.3"
				(instance (export "read" (func)))))"#,
	);
	for error in [
		match runtime.compile(&duplicate_import) {
			Ok(_) => panic!("duplicate imports should be rejected"),
			Err(error) => error,
		},
		match runtime.compile_unverified(&duplicate_import) {
			Ok(_) => panic!("duplicate imports should be rejected"),
			Err(error) => error,
		},
	] {
		assert!(
			matches!(&error, RuntimeError::WorldMismatch { differences }
				if differences.iter().any(|difference| difference.contains("duplicate import `example:host/api@1.2.3`"))),
			"{error:?}"
		);
	}

	let duplicate_export = artifact(
		VERSIONED_EXPORT_WIT,
		r#"(component
			(core module $m (func (export "read")))
			(core instance $i (instantiate $m))
			(func $f (canon lift (core func $i "read")))
			(instance $out1 (export "read" (func $f)))
			(instance $out2 (export "read" (func $f)))
			(export "example:host/api@1" (version-suffix ".2.3") (instance $out1))
			(export "example:host/api@1.2.3" (instance $out2)))"#,
	);
	for error in [
		match runtime.compile(&duplicate_export) {
			Ok(_) => panic!("duplicate exports should be rejected"),
			Err(error) => error,
		},
		match runtime.compile_unverified(&duplicate_export) {
			Ok(_) => panic!("duplicate exports should be rejected"),
			Err(error) => error,
		},
	] {
		assert!(
			matches!(&error, RuntimeError::WorldMismatch { differences }
				if differences.iter().any(|difference| difference.contains("duplicate export `example:host/api@1.2.3`"))),
			"{error:?}"
		);
	}
}

#[test]
fn strict_and_unverified_validate_worlds_with_many_matching_imports() {
	let mut wit = String::from("package test:large; world app {\n");
	let mut wat = String::from("(component\n");
	for index in 0..1000 {
		wit.push_str(&format!("import method{index}: func();\n"));
		wat.push_str(&format!("(import \"method{index}\" (func))\n"));
	}
	wit.push('}');
	wat.push(')');

	let world = World::from_source("world.wit", wit).unwrap();
	let binary = wat::parse_str(wat).unwrap();
	let component = world.packages().embed_in_component(&binary).unwrap();
	let fixture = Artifact::from_world(component, &world);
	let runtime = Runtime::new().unwrap();

	let verified = runtime.compile(&fixture).unwrap();
	assert_eq!(verified.validation(), WorldValidation::Verified);
	assert_eq!(verified.imports().len(), 1000);
	let unverified = runtime.compile_unverified(&fixture).unwrap();
	assert_eq!(unverified.validation(), WorldValidation::TopLevelOnly);
	assert_eq!(unverified.imports().len(), 1000);
}
