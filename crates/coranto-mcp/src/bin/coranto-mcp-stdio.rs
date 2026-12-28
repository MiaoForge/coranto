use std::io;

use coranto_mcp::{run_stdio_http_bridge, MAX_STDIO_LINE_BYTES};

fn main() {
    let mcp_url = match std::env::var("CORANTO_MCP_URL") {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            eprintln!("coranto-mcp-stdio: CORANTO_MCP_URL is required");
            std::process::exit(2);
        }
    };
    let bearer_token = match std::env::var("CORANTO_MCP_TOKEN") {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            eprintln!("coranto-mcp-stdio: CORANTO_MCP_TOKEN is required");
            std::process::exit(2);
        }
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(err) = run_stdio_http_bridge(
        stdin.lock(),
        stdout.lock(),
        &mcp_url,
        &bearer_token,
        MAX_STDIO_LINE_BYTES,
    ) {
        eprintln!("coranto-mcp-stdio: {err}");
        std::process::exit(1);
    }
}
