mod cli;

use std::env;
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_usage(prog: &str) {
    eprintln!("hupaludb {} — HupaluDB property graph database CLI", VERSION);
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  {} <command> [OPTIONS] [ARGS]", prog);
    eprintln!();
    eprintln!("Commands:");
    eprintln!("  import    Bulk import a Quad Model (.qm) file into a graph folder");
    eprintln!("  query     Execute an MQL query or launch the interactive REPL (local or --url)");
    eprintln!("  inspect   Inspect graph statistics, dictionaries, and B+Tree contents");
    eprintln!("  serve     Launch the HupaluDB HTTP/JSON server (delegates to hupaludb-server)");
    eprintln!("  mcp       Run the stdio MCP server for AI agents (delegates to hupaludb-server)");
    eprintln!("  help      Show help for a command");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  -h, --help       Show this help message");
    eprintln!("  -V, --version    Show version information");
    eprintln!();
    eprintln!(
        "Run '{} <command> --help' for more information on a command.",
        prog
    );
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Error: {e}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let prog = args.first().map(String::as_str).unwrap_or("hupaludb");

    let Some(cmd) = args.get(1).map(String::as_str) else {
        print_usage(prog);
        process::exit(1);
    };

    let sub_args = &args[2..];

    match cmd {
        "import" => {
            cli::import::run(prog, sub_args);
            Ok(())
        }
        "query" => cli::query::run(prog, sub_args),
        "inspect" => cli::inspect::run(prog, sub_args),
        "serve" => run_serve(sub_args),
        "mcp" => run_mcp(sub_args),
        "help" => {
            match sub_args.first().map(String::as_str) {
                Some("import") => cli::import::print_usage(prog),
                Some("query") => cli::query::print_usage(prog),
                Some("inspect") => cli::inspect::print_usage(prog),
                Some("serve") => run_serve(&["--help".to_string()])?,
                Some("mcp") => run_mcp(&["--help".to_string()])?,
                None => print_usage(prog),
                Some(other) => {
                    eprintln!("Error: Unknown command '{}'.", other);
                    print_usage(prog);
                    process::exit(1);
                }
            }
            Ok(())
        }
        "-h" | "--help" => {
            print_usage(prog);
            Ok(())
        }
        "-V" | "--version" => {
            println!("hupaludb {}", VERSION);
            Ok(())
        }
        other => {
            eprintln!("Error: Unknown command '{}'.", other);
            eprintln!();
            print_usage(prog);
            process::exit(1);
        }
    }
}

fn run_serve(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let bin_name = if cfg!(windows) {
        "hupaludb-server.exe"
    } else {
        "hupaludb-server"
    };

    let candidate = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .filter(|p| p.is_file());

    let program = candidate
        .as_deref()
        .map(std::ffi::OsStr::new)
        .unwrap_or_else(|| std::ffi::OsStr::new(bin_name));

    let status = match process::Command::new(program).args(args).status() {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "Error: Could not find '{}' next to '{}' or on PATH.",
                bin_name,
                env::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "hupaludb".into())
            );
            eprintln!("Build it with: cargo build --release -p hupaludb-server");
            process::exit(1);
        }
        Err(e) => return Err(Box::new(e)),
    };

    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn run_mcp(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let bin_name = if cfg!(windows) {
        "hupaludb-server.exe"
    } else {
        "hupaludb-server"
    };
    let candidate = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .filter(|p| p.is_file());
    let program = candidate
        .as_deref()
        .map(std::ffi::OsStr::new)
        .unwrap_or_else(|| std::ffi::OsStr::new(bin_name));

    let mut full_args = vec!["mcp".to_string()];
    full_args.extend(args.iter().cloned());

    let status = match process::Command::new(program).args(&full_args).status() {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Error: Could not find '{bin_name}' next to the CLI or on PATH.");
            eprintln!("Build it with: cargo build -p hupaludb-server --features mcp --bin hupaludb-server");
            process::exit(1);
        }
        Err(e) => return Err(Box::new(e)),
    };
    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
