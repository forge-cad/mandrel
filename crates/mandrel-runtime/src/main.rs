//! Thin process front end for the Mandrel runtime library.
//!
//! This binary deliberately holds no compiler and no cotter dependency. It decodes an artifact,
//! uses [`mandrel_runtime`] to host it, and leaves process policy (stdio, argv, WASI defaults) here
//! rather than in the library. Until the language slices define the process entry convention,
//! `run` instantiates a self-contained artifact and calls a no-argument, no-result export.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mandrel_artifact::{Artifact, FORMAT_VERSION};
use mandrel_runtime::{Runtime, WorldItemKind};

#[derive(Debug, Parser)]
#[command(name = "mandrel-runtime", about = "Host compiled Mandrel programs")]
struct Cli {
	#[command(subcommand)]
	command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
	/// Print an artifact's format version, world, imports, and exports.
	Inspect {
		/// The artifact file to inspect.
		artifact: PathBuf,
	},
	/// Instantiate a self-contained artifact and call a no-argument, no-result export.
	Run {
		/// The artifact file to run.
		artifact: PathBuf,
		/// The exported function to call.
		#[arg(long, default_value = "run")]
		export: String,
	},
}

fn main() -> ExitCode {
	let cli = Cli::parse();
	let result = match cli.command {
		Command::Inspect { artifact } => inspect(&artifact),
		Command::Run { artifact, export } => run(&artifact, &export),
	};
	match result {
		Ok(()) => ExitCode::SUCCESS,
		Err(message) => {
			eprintln!("error: {message}");
			ExitCode::FAILURE
		}
	}
}

fn format_error(error: &(dyn std::error::Error + 'static)) -> String {
	let mut message = error.to_string();
	let mut source = error.source();
	while let Some(cause) = source {
		message.push_str(": ");
		message.push_str(&cause.to_string());
		source = cause.source();
	}
	message
}

fn inspect(path: &PathBuf) -> Result<(), String> {
	let artifact = Artifact::read(path).map_err(|error| format_error(&error))?;
	let runtime = Runtime::new().map_err(|error| format_error(&error))?;
	let program = runtime
		.compile(&artifact)
		.map_err(|error| format_error(&error))?;

	println!("format version: {FORMAT_VERSION}");
	println!("component bytes: {}", artifact.component().len());
	println!("declared world: {}", program.world().name());
	println!("component imports:");
	for (name, kind) in program.imports() {
		println!("  {name} ({})", item_kind(kind));
	}
	println!("component exports:");
	for (name, kind) in program.exports() {
		println!("  {name} ({})", item_kind(kind));
	}
	Ok(())
}

fn item_kind(kind: WorldItemKind) -> &'static str {
	match kind {
		WorldItemKind::Function => "function",
		WorldItemKind::Interface => "interface",
		WorldItemKind::Type => "type",
		WorldItemKind::Other => "other",
	}
}

fn run(path: &PathBuf, export: &str) -> Result<(), String> {
	let artifact = Artifact::read(path).map_err(|error| format_error(&error))?;
	let runtime = Runtime::new().map_err(|error| format_error(&error))?;
	let linker = runtime.linker::<()>();
	let mut session = runtime
		.instantiate(&artifact, &linker, ())
		.map_err(|error| format_error(&error))?;
	session
		.call_typed::<(), ()>(export, ())
		.map_err(|error| format_error(&error))?;
	println!("ok");
	Ok(())
}
