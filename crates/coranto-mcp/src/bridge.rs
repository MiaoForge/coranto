use std::io::{BufRead, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::error::McpError;
use crate::server::MAX_STDIO_LINE_BYTES;

const BRIDGE_IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Parsed loopback HTTP target for `coranto-mcp-stdio`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackMcpTarget {
    pub host_header: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Strictly parses and validates an `http://` loopback MCP RPC URL.
///
/// Rejects non-HTTP schemes, userinfo, query strings, fragments, and non-loopback
/// hostnames/IPs so bearer tokens can never be forwarded off-host.
pub fn parse_loopback_mcp_url(raw: &str) -> Result<LoopbackMcpTarget, McpError> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err(McpError::InvalidArgument {
            field: "CORANTO_MCP_URL",
            reason: "MCP bridge URL must use http:// loopback scheme".to_owned(),
        });
    };
    if rest.contains(['?', '#']) || rest.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(McpError::InvalidArgument {
            field: "CORANTO_MCP_URL",
            reason: "MCP bridge URL must not contain whitespace, control chars, query, or fragment"
                .to_owned(),
        });
    }

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/api/v1/mcp/rpc"),
    };
    if authority.contains('@') || authority.is_empty() {
        return Err(McpError::InvalidArgument {
            field: "CORANTO_MCP_URL",
            reason: "MCP bridge URL must not include userinfo or an empty host".to_owned(),
        });
    }

    let (host, port, host_header) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return Err(McpError::InvalidArgument {
                field: "CORANTO_MCP_URL",
                reason: "invalid IPv6 literal in MCP bridge URL".to_owned(),
            });
        };
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| McpError::InvalidArgument {
                    field: "CORANTO_MCP_URL",
                    reason: format!("invalid port `{port_str}`"),
                })?
        } else if tail.is_empty() {
            80
        } else {
            return Err(McpError::InvalidArgument {
                field: "CORANTO_MCP_URL",
                reason: "invalid authority suffix after IPv6 literal".to_owned(),
            });
        };
        (ipv6.to_owned(), port, format!("[{ipv6}]:{port}"))
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let port = port_str
            .parse::<u16>()
            .map_err(|_| McpError::InvalidArgument {
                field: "CORANTO_MCP_URL",
                reason: format!("invalid port `{port_str}`"),
            })?;
        (h.to_owned(), port, format!("{h}:{port}"))
    } else {
        (authority.to_owned(), 80, authority.to_owned())
    };

    let is_loopback_name = host.eq_ignore_ascii_case("localhost");
    let is_loopback_ip = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !is_loopback_name && !is_loopback_ip {
        return Err(McpError::InvalidArgument {
            field: "CORANTO_MCP_URL",
            reason: format!("refusing non-loopback MCP bridge host `{host}`"),
        });
    }

    Ok(LoopbackMcpTarget {
        host_header,
        host,
        port,
        path: path.to_owned(),
    })
}

fn resolve_loopback_addr(target: &LoopbackMcpTarget) -> Result<SocketAddr, McpError> {
    if let Ok(ip) = target.host.parse::<IpAddr>() {
        if !ip.is_loopback() {
            return Err(McpError::InvalidArgument {
                field: "CORANTO_MCP_URL",
                reason: "resolved MCP host is not loopback".to_owned(),
            });
        }
        return Ok(SocketAddr::new(ip, target.port));
    }
    let addrs = (target.host.as_str(), target.port)
        .to_socket_addrs()
        .map_err(McpError::Io)?;
    for addr in addrs {
        if addr.ip().is_loopback() {
            return Ok(addr);
        }
    }
    Err(McpError::InvalidArgument {
        field: "CORANTO_MCP_URL",
        reason: "localhost did not resolve to a loopback IP".to_owned(),
    })
}

/// Extracts whether a JSON-RPC payload contains an `id` member and returns its
/// exact JSON value. Notifications (objects without an `id` member) return
/// `(false, Null)` so HTTP errors do not emit bogus response frames on stdout.
fn extract_json_rpc_id(json_line: &str) -> (bool, serde_json::Value) {
    match serde_json::from_str::<serde_json::Value>(json_line) {
        Ok(serde_json::Value::Object(map)) => match map.get("id") {
            Some(id) => (true, id.clone()),
            None => (false, serde_json::Value::Null),
        },
        _ => (true, serde_json::Value::Null),
    }
}

/// Forwards a single JSON-RPC 2.0 request line over loopback HTTP POST with
/// `Authorization: Bearer <token>`. Returns `None` on HTTP `204 No Content`
/// or when a notification (no `id` member) receives a non-2xx HTTP status.
pub fn forward_json_rpc_http(
    target: &LoopbackMcpTarget,
    bearer_token: &str,
    json_line: &str,
) -> Result<Option<String>, McpError> {
    let addr = resolve_loopback_addr(target)?;
    let mut stream = TcpStream::connect_timeout(&addr, BRIDGE_IO_TIMEOUT)?;
    stream.set_read_timeout(Some(BRIDGE_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(BRIDGE_IO_TIMEOUT))?;

    let body = json_line.as_bytes();
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\r\n",
        path = target.path,
        host = target.host_header,
        token = bearer_token,
        len = body.len(),
    );
    stream.write_all(req.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;

    let mut raw = Vec::new();
    stream
        .take(MAX_HTTP_RESPONSE_BYTES as u64)
        .read_to_end(&mut raw)?;

    let response = String::from_utf8(raw).map_err(|err| {
        McpError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid UTF-8 HTTP response: {err}"),
        ))
    })?;
    let Some((head, resp_body)) = response.split_once("\r\n\r\n") else {
        return Err(McpError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "malformed HTTP response missing header separator",
        )));
    };
    let status_code: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(500);

    if status_code == 204 {
        return Ok(None);
    }
    let decoded_body = if head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    }) {
        decode_chunked_body(resp_body)?
    } else {
        resp_body.to_owned()
    };

    if !(200..300).contains(&status_code) {
        let (has_id, req_id) = extract_json_rpc_id(json_line);
        if !has_id {
            return Ok(None);
        }
        let err_frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32000,
                "message": format!("MCP RPC HTTP {status_code}: {}", decoded_body.trim()),
            }
        });
        return Ok(Some(err_frame.to_string()));
    }

    let trimmed = decoded_body.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

fn decode_chunked_body(raw: &str) -> Result<String, McpError> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some((size_line, after_size)) = rest.split_once("\r\n") {
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
            McpError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid chunk size in MCP HTTP response",
            ))
        })?;
        if size == 0 {
            break;
        }
        if after_size.len() < size {
            return Err(McpError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated chunked MCP HTTP response",
            )));
        }
        out.extend_from_slice(&after_size.as_bytes()[..size]);
        rest = after_size[size..]
            .strip_prefix("\r\n")
            .unwrap_or(&after_size[size..]);
    }
    String::from_utf8(out).map_err(|err| {
        McpError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid UTF-8 chunked response: {err}"),
        ))
    })
}

/// Runs the synchronous bounded line-framed stdio-to-HTTP MCP bridge loop.
pub fn run_stdio_http_bridge<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    mcp_url: &str,
    bearer_token: &str,
    max_line_bytes: usize,
) -> Result<(), McpError> {
    if bearer_token.trim().is_empty() || bearer_token.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(McpError::InvalidArgument {
            field: "CORANTO_MCP_TOKEN",
            reason: "CORANTO_MCP_TOKEN must be a non-empty token without whitespace/control chars"
                .to_owned(),
        });
    }
    let target = parse_loopback_mcp_url(mcp_url)?;
    let mut line_buf = Vec::new();
    let max_limit = if max_line_bytes == 0 {
        MAX_STDIO_LINE_BYTES
    } else {
        max_line_bytes
    };

    loop {
        line_buf.clear();
        let mut oversized = false;
        let mut saw_eof = false;
        loop {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                saw_eof = true;
                break;
            }
            if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
                let data = &available[..nl_pos];
                if !oversized {
                    if line_buf.len().saturating_add(data.len()) > max_limit {
                        line_buf.clear();
                        oversized = true;
                    } else {
                        line_buf.extend_from_slice(data);
                    }
                }
                reader.consume(nl_pos + 1);
                break;
            }
            let len = available.len();
            if !oversized {
                if line_buf.len().saturating_add(len) > max_limit {
                    line_buf.clear();
                    oversized = true;
                } else {
                    line_buf.extend_from_slice(available);
                }
            }
            reader.consume(len);
        }

        if saw_eof && line_buf.is_empty() && !oversized {
            break;
        }
        if oversized {
            let err_frame = serde_json::json!({
                "jsonrpc": "2.0",
                "id": serde_json::Value::Null,
                "error": {
                    "code": -32600,
                    "message": format!("MCP stdio line exceeded limit of {max_limit} bytes"),
                }
            });
            writeln!(writer, "{err_frame}")?;
            writer.flush()?;
            if saw_eof {
                break;
            }
            continue;
        }

        let line = std::str::from_utf8(&line_buf).map_err(|err| {
            McpError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid UTF-8 on MCP stdio: {err}"),
            ))
        })?;
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            if let Some(resp_line) = forward_json_rpc_http(&target, bearer_token, trimmed)? {
                writeln!(writer, "{resp_line}")?;
                writer.flush()?;
            }
        }
        if saw_eof {
            break;
        }
    }

    Ok(())
}
