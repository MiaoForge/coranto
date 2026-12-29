use std::io;

use coranto_mcp::{run_stdio_http_bridge, MAX_STDIO_LINE_BYTES};
use tracing_subscriber::EnvFilter;

fn init_stderr_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // Strictly write logs to stderr — stdout carries the MCP JSON-RPC stream.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(false)
        .try_init();
}

fn main() {
    init_stderr_tracing();

    let mcp_url = match std::env::var("CORANTO_MCP_URL") {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            tracing::error!(
                component = "coranto-mcp-stdio",
                "CORANTO_MCP_URL is required"
            );
            std::process::exit(2);
        }
    };
    let bearer_token = match std::env::var("CORANTO_MCP_TOKEN") {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            tracing::error!(
                component = "coranto-mcp-stdio",
                "CORANTO_MCP_TOKEN is required"
            );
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
        tracing::error!(component = "coranto-mcp-stdio", error = %err, "mcp stdio bridge failed");
        std::process::exit(1);
    }
}
