use std::process::ExitCode;

const USAGE: &str = "Usage: forseti-herdr [--help]\n\nWrite a workspace .mcp.json Forseti server entry from HERDR_PLUGIN_CONTEXT_JSON, FORSETI_DATABASE, FORSETI_RUN_ID, and optionally FORSETI_AGENT_ID.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("forseti-herdr: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    let path = forseti::plugin::write_herdr_mcp_config()?;
    println!("{}", path.display());
    Ok(())
}
