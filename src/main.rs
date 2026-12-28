mod cli;

use std::env;
use std::process;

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
    eprintln!("  compact   Defragment and regenerate a database file with optimal page layout");
    eprintln!("  query     Execute an MQL query or launch the interactive REPL (local or --url)");
    eprintln!("  inspect   Inspect database statistics, dictionaries, and B+Tree contents");
    eprintln!("  serve     Launch the TucoDB HTTP/JSON server");
    eprintln!("  ui        Open a database in the embedded browser Admin UI");
    eprintln!("  mcp       Run the stdio MCP server for AI agents");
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
        "compact" => cli::compact::run(prog, sub_args),
        "query" => cli::query::run(prog, sub_args),
        "inspect" => cli::inspect::run(prog, sub_args),
        "serve" => run_serve(prog, sub_args),
        "ui" => run_ui(prog, sub_args),
        "mcp" => run_mcp(sub_args),
        "help" => {
            match sub_args.first().map(String::as_str) {
                Some("import") => cli::import::print_usage(prog),
                Some("export") => cli::export::print_usage(prog),
                Some("compact") => cli::compact::print_usage(prog),
                Some("query") => cli::query::print_usage(prog),
                Some("inspect") => cli::inspect::print_usage(prog),
                Some("serve") => run_serve(prog, &["--help".to_string()])?,
                Some("ui") => run_ui(prog, &["--help".to_string()])?,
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

#[cfg(feature = "server")]
fn run_serve(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    tucodb::server::cli::run_serve(&format!("{prog} serve"), args);
    Ok(())
}

#[cfg(feature = "server")]
fn run_ui(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    tucodb::server::cli::run_ui(prog, args);
    Ok(())
}

#[cfg(feature = "server")]
fn run_mcp(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    tucodb::server::cli::run_mcp_stdio(args);
    Ok(())
}

#[cfg(not(feature = "server"))]
fn run_serve(_prog: &str, _args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("Error: this binary was built without the 'server' feature.");
    eprintln!("Rebuild with default features (or `--features server`): cargo install tucodb");
    process::exit(1);
}

#[cfg(not(feature = "server"))]
fn run_ui(_prog: &str, _args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("Error: this binary was built without the 'ui' feature.");
    eprintln!("Rebuild with default features (or `--features ui`): cargo install tucodb");
    process::exit(1);
}

#[cfg(not(feature = "server"))]
fn run_mcp(_args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("Error: this binary was built without the 'mcp' feature.");
    eprintln!("Rebuild with default features (or `--features mcp`): cargo install tucodb");
    process::exit(1);
}
