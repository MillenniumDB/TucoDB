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
    eprintln!("  query     Execute an MQL query or launch the interactive REPL");
    eprintln!("  inspect   Inspect graph statistics, dictionaries, and B+Tree contents");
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
        "help" => {
            match sub_args.first().map(String::as_str) {
                Some("import") => cli::import::print_usage(prog),
                Some("query") => cli::query::print_usage(prog),
                Some("inspect") => cli::inspect::print_usage(prog),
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
