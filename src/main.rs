mod cli;

use std::env;
use std::io::{BufRead, BufReader};
use std::process;
use std::process::Stdio;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_usage(prog: &str) {
    eprintln!("tucodb {} — TucoDB property graph database CLI", VERSION);
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  {} <command> [OPTIONS] [ARGS]", prog);
    eprintln!();
    eprintln!("Commands:");
    eprintln!("  import    Bulk import a Quad Model (.qm) file into a database file");
    eprintln!("  export    Export a database file to Quad Model (.qm) text format");
    eprintln!("  query     Execute an MQL query or launch the interactive REPL (local or --url)");
    eprintln!("  inspect   Inspect database statistics, dictionaries, and B+Tree contents");
    eprintln!("  serve     Launch the TucoDB HTTP/JSON server (delegates to tucodb-server)");
    eprintln!(
        "  ui        Open a read-only database in the browser Admin UI (delegates to tucodb-server)"
    );
    eprintln!("  mcp       Run the stdio MCP server for AI agents (delegates to tucodb-server)");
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
    let prog = args.first().map(String::as_str).unwrap_or("tucodb");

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
        "export" => cli::export::run(prog, sub_args),
        "query" => cli::query::run(prog, sub_args),
        "inspect" => cli::inspect::run(prog, sub_args),
        "serve" => run_serve(sub_args),
        "ui" => run_ui(sub_args),
        "mcp" => run_mcp(sub_args),
        "help" => {
            match sub_args.first().map(String::as_str) {
                Some("import") => cli::import::print_usage(prog),
                Some("export") => cli::export::print_usage(prog),
                Some("query") => cli::query::print_usage(prog),
                Some("inspect") => cli::inspect::print_usage(prog),
                Some("serve") => run_serve(&["--help".to_string()])?,
                Some("ui") => run_ui(&["--help".to_string()])?,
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
            println!("tucodb {}", VERSION);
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
        "tucodb-server.exe"
    } else {
        "tucodb-server"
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
                    .unwrap_or_else(|_| "tucodb".into())
            );
            eprintln!("Build it with: cargo build --release -p tucodb-server");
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
        "tucodb-server.exe"
    } else {
        "tucodb-server"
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
            eprintln!(
                "Build it with: cargo build -p tucodb-server --features mcp --bin tucodb-server"
            );
            process::exit(1);
        }
        Err(e) => return Err(Box::new(e)),
    };
    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn print_ui_usage(prog: &str) {
    eprintln!("Usage: {prog} ui <db_file> [--port <port>]");
    eprintln!();
    eprintln!("Opens a database file read-only in the embedded browser Admin UI.");
    eprintln!("Binds to 127.0.0.1 (default port 0 = ephemeral), prints the URL, and opens /ui.");
    eprintln!("Requires tucodb-server built with the 'ui' feature:");
    eprintln!("  cargo build -p tucodb-server --features ui --bin tucodb-server");
}

fn open_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        process::Command::new("open").arg(url).status()
    } else if cfg!(target_os = "windows") {
        process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .status()
    } else {
        process::Command::new("xdg-open").arg(url).status()
    };
    if result.is_err() {
        eprintln!("Could not launch a browser automatically; open {url} manually.");
    }
}

fn run_ui(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_ui_usage("tucodb");
        return Ok(());
    }

    let mut db_dir: Option<String> = None;
    let mut port = String::from("0");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                port = args.get(i).cloned().ok_or("--port requires a value")?;
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown option '{other}'").into());
            }
            pos => {
                if db_dir.is_some() {
                    return Err(format!("Unexpected positional argument '{pos}'").into());
                }
                db_dir = Some(pos.to_string());
            }
        }
        i += 1;
    }
    let db_dir = db_dir.ok_or("Usage: tucodb ui <db_file> [--port <port>]")?;

    let bin_name = if cfg!(windows) {
        "tucodb-server.exe"
    } else {
        "tucodb-server"
    };
    let candidate = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .filter(|p| p.is_file());
    let program = candidate
        .as_deref()
        .map(std::ffi::OsStr::new)
        .unwrap_or_else(|| std::ffi::OsStr::new(bin_name));

    let mut child = match process::Command::new(program)
        .args(["--ui", "--read-only", "--port", &port, &db_dir])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Error: Could not find '{bin_name}' next to the CLI or on PATH.");
            eprintln!(
                "Build it with: cargo build -p tucodb-server --features ui --bin tucodb-server"
            );
            process::exit(1);
        }
        Err(e) => return Err(Box::new(e)),
    };

    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let url = line
        .split_whitespace()
        .find(|t| t.starts_with("http://"))
        .ok_or_else(|| format!("Could not parse server URL from banner: '{line}'"))?;
    let ui_url = format!("{url}/ui");
    println!("TucoDB UI listening on {ui_url} (read-only)");
    open_browser(&ui_url);

    let status = child.wait()?;
    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
