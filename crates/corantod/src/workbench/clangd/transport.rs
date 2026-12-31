//! Drain progress even when no editor request is outstanding. A long LLVM
//! indexing run can fill both pipes while a user is reading a file.
use super::*;
use tokio::sync::{mpsc, watch};

pub(super) type Monitor = watch::Sender<IndexProgress>;

pub(super) fn log(p: &mut IndexProgress, message: String) {
    if p.logs.len() >= 24 {
        p.logs.remove(0);
    }
    p.logs.push(message.chars().take(240).collect());
}

fn notification(p: &mut IndexProgress, msg: &Value) {
    let params = &msg["params"];
    if msg["method"] == "textDocument/clangd.fileStatus" {
        p.file_status = params["state"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(100)
            .collect();
    } else if params["token"] == "backgroundIndexProgress" {
        let v = &params["value"];
        match v["kind"].as_str() {
            Some("begin") => {
                p.phase = "loading".into();
                p.completed = 0;
                p.total = 0;
            }
            Some("report") => {
                if let Some((done, total)) = v["message"].as_str().and_then(|s| s.split_once('/')) {
                    p.completed = done.parse().unwrap_or_default();
                    p.total = total.parse().unwrap_or_default();
                    if p.total > 1 {
                        p.phase = "indexing".into();
                    }
                }
            }
            Some("end") => {
                p.phase = "ready".into();
                p.completed = p.total;
                log(p, format!("clangd · {}/{}", p.completed, p.total));
            }
            _ => {}
        }
    }
}

fn trace(p: &mut IndexProgress, line: &str) {
    if let Some((_, tail)) = line.split_once("] Enqueueing ") {
        p.queued = tail
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_default();
    } else if line.contains("] Indexed /") {
        p.indexed += 1;
    } else if line.contains("] Failed to compile ") || line.starts_with("E[") {
        if line.contains("Failed to compile ") || line.contains("] Indexing ") {
            p.failed += 1;
        }
        log(p, line.into());
    } else if line.contains("] Loaded compilation database") || line.contains("] clangd version") {
        log(p, line.into());
    }
}

async fn write(input: &Mutex<ChildStdin>, mut msg: Value) -> io::Result<()> {
    msg["jsonrpc"] = json!("2.0");
    let body = msg.to_string();
    input
        .lock()
        .await
        .write_all(format!("Content-Length: {}\r\n\r\n{}", body.len(), body).as_bytes())
        .await
}

pub(super) struct Transport {
    input: Arc<Mutex<ChildStdin>>,
    messages: mpsc::Receiver<Value>,
    reader: tokio::task::JoinHandle<()>,
    logger: tokio::task::JoinHandle<()>,
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.reader.abort();
        self.logger.abort();
    }
}
impl Transport {
    pub(super) fn new(child: &mut Child, monitor: Monitor) -> io::Result<Self> {
        let input = Arc::new(Mutex::new(child.stdin.take().ok_or_else(malformed)?));
        let writer = input.clone();
        let mut stdout = BufReader::new(child.stdout.take().ok_or_else(malformed)?);
        let mut lines = BufReader::new(child.stderr.take().ok_or_else(malformed)?).lines();
        let stats = monitor.clone();
        let logger = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.contains("] -->") && !line.contains("] <--") {
                    stats.send_modify(|p| trace(p, &line));
                }
            }
        });
        let (tx, messages) = mpsc::channel(16);
        let reader = tokio::spawn(async move {
            while let Ok(msg) = frame(&mut stdout).await {
                match msg["method"].as_str() {
                    Some("window/workDoneProgress/create") => {
                        if write(&writer, json!({"id":msg["id"],"result":null}))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some("$/progress" | "textDocument/clangd.fileStatus") => {
                        monitor.send_modify(|p| notification(p, &msg))
                    }
                    Some("textDocument/publishDiagnostics") | None => {
                        let Ok(()) = tx.send(msg).await else { break };
                    }
                    _ => {}
                }
            }
            monitor.send_modify(|p| {
                if p.phase != "ready" {
                    p.phase = "failed".into();
                }
            });
        });
        Ok(Self {
            input,
            messages,
            reader,
            logger,
        })
    }

    pub(super) async fn send(&self, msg: Value) -> io::Result<()> {
        write(&self.input, msg).await
    }
    pub(super) async fn next(&mut self) -> io::Result<Value> {
        self.messages.recv().await.ok_or_else(malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_index_queue_from_current_file() {
        let mut p = IndexProgress::default();
        notification(
            &mut p,
            &json!({"params":{"token":"backgroundIndexProgress","value":{"kind":"report","message":"5/12"}}}),
        );
        notification(
            &mut p,
            &json!({"method":"textDocument/clangd.fileStatus","params":{"state":"idle"}}),
        );
        trace(&mut p, "I[00] Enqueueing 450 commands for indexing");
        trace(&mut p, "I[00] Indexed /src/a.cpp (2 symbols)");
        assert_eq!((p.completed, p.total, p.queued, p.indexed), (5, 12, 450, 1));
        assert_eq!(p.file_status, "idle");
        assert_eq!(p.phase, "indexing");
    }
}
