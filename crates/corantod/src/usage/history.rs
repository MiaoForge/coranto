use super::*;
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub(super) fn directories(provider: &str) -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return vec![];
    };
    let env = |key: &str| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    match provider {
        "codex" => {
            let base = env("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
            vec![base.join("sessions"), base.join("archived_sessions")]
        }
        "omp" => vec![env("OMP_AGENT_DIR")
            .unwrap_or_else(|| home.join(".omp/agent"))
            .join("sessions")],
        "pi" => vec![env("PI_CODING_AGENT_SESSION_DIR").unwrap_or_else(|| {
            env("PI_CODING_AGENT_DIR")
                .unwrap_or_else(|| home.join(".pi/agent"))
                .join("sessions")
        })],
        "agy" => env("ANTIGRAVITY_DATA_DIR")
            .map(|p| vec![p.join("conversations")])
            .unwrap_or_else(|| {
                vec![
                    home.join(".gemini/antigravity-cli/conversations"),
                    home.join(".gemini/antigravity/conversations"),
                ]
            }),
        _ => vec![],
    }
}

fn collect(
    path: &Path,
    depth: usize,
    files: &mut Vec<(u64, PathBuf)>,
    budget: &mut usize,
    partial: &mut bool,
) {
    if depth > 6 || *budget == 0 {
        *partial = true;
        return;
    }
    if path.is_symlink() {
        return;
    }
    let Ok(dir) = fs::read_dir(path) else {
        if path.exists() {
            *partial = true;
        }
        return;
    };
    for entry in dir {
        if *budget == 0 {
            *partial = true;
            break;
        }
        *budget -= 1;
        let Ok(entry) = entry else {
            *partial = true;
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            *partial = true;
            continue;
        };
        if kind.is_dir() {
            collect(&entry.path(), depth + 1, files, budget, partial);
        } else if kind.is_file()
            && matches!(
                entry.path().extension().and_then(|ext| ext.to_str()),
                Some("jsonl" | "db")
            )
        {
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |t| t.as_secs());
            files.push((modified, entry.path()));
        }
    }
}

pub(super) async fn scan(provider: &str, roots: Vec<PathBuf>, now: i64) -> Option<UsageReport> {
    let mut state = Scan {
        provider: provider.into(),
        since: now - HISTORY,
        ..Default::default()
    };
    let files = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        let mut budget = 30000;
        let mut partial = false;
        for root in roots {
            collect(&root, 0, &mut files, &mut budget, &mut partial);
        }
        files.sort_unstable_by(|a, b| b.cmp(a));
        (files, partial)
    })
    .await
    .ok()?;
    state.report.partial = files.1;
    let mut read = false;
    let mut bytes = 256 * 1024 * 1024_u64;
    for (mtime, path) in files.0 {
        if mtime < state.since.max(0) as u64 {
            break;
        }
        if state.report.records.len() >= MAX_ROWS || bytes == 0 {
            state.report.partial = true;
            break;
        }
        let db = path.extension().is_some_and(|v| v == "db");
        if db != (provider == "agy") {
            continue;
        }
        if db {
            match super::antigravity::read(&path, &mut state).await {
                Ok(found) => read |= found,
                Err(_) => state.report.partial = true,
            }
        } else {
            let (next, remaining, ok) = tokio::task::spawn_blocking(move || {
                let ok = state.file(&path, &mut bytes).is_ok();
                (state, bytes, ok)
            })
            .await
            .ok()?;
            state = next;
            bytes = remaining;
            read |= ok;
            state.report.partial |= !ok;
        }
    }
    read.then_some(state.report)
}

#[derive(Default)]
pub(super) struct Scan {
    pub(super) report: UsageReport,
    provider: String,
    pub(super) since: i64,
    seen: HashSet<String>,
}
impl Scan {
    pub(super) fn add(
        &mut self,
        id: String,
        session: &str,
        sample: TokenSample,
        reported_usd: Option<f64>,
    ) {
        if sample.at < self.since || sample.counts.total_tokens == 0 {
            return;
        }
        if !sample.counts.valid() || self.report.records.len() >= MAX_ROWS {
            self.report.partial = true;
            return;
        }
        if self.seen.insert(opaque(&id)) {
            self.report.records.push(SessionUsage {
                provider: self.provider.clone(),
                session: opaque(session),
                sample,
                reported_usd,
            });
        }
    }
    fn file(&mut self, path: &Path, budget: &mut u64) -> std::io::Result<()> {
        let file = fs::File::open(path)?;
        let size = file.metadata()?.len();
        if size > *budget {
            self.report.partial = true;
            return Ok(());
        }
        *budget -= size;
        let mut reader = BufReader::new(file.take(size));
        let mut session = opaque(&path.to_string_lossy());
        let mut model = None;
        // Legacy token_count repeats on limit refresh. An identified ledger
        // supersedes snapshots in its turn. Never sum cumulative token counts.
        let mut previous = None;
        let mut copied_before = None;
        let mut ledger = false;
        let mut index = 0u64;
        let mut buf = vec![];
        loop {
            buf.clear();
            if (&mut reader)
                .take(4 * 1024 * 1024)
                .read_until(b'\n', &mut buf)?
                == 0
            {
                break;
            }
            if !buf.ends_with(b"\n") && buf.len() == 4 * 1024 * 1024 {
                reader.skip_until(b'\n')?;
                self.report.partial = true;
                continue;
            }
            if self.report.records.len() >= MAX_ROWS {
                self.report.partial = true;
                break;
            }
            index += 1;
            let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
                self.report.partial = true;
                continue;
            };
            let p = &v["payload"];
            let ty = v["type"].as_str().unwrap_or_default();
            if matches!(ty, "session_meta" | "session") {
                if p["forked_from_id"].is_string() {
                    copied_before =
                        timestamp(&p["timestamp"]).or_else(|| timestamp(&v["timestamp"]));
                }
                if let Some(id) = p["id"].as_str().or_else(|| v["id"].as_str()) {
                    session = id.into();
                }
                continue;
            }
            if ty == "turn_context" {
                model = p["model"].as_str().map(safe_label);
                ledger = false;
                continue;
            }
            if self.provider == "codex" {
                let (usage, id) = if ty == "token_usage_record" {
                    let Some(id) = p["response_id"].as_str() else {
                        self.report.partial = true;
                        continue;
                    };
                    ledger = true;
                    (&p["usage"], format!("{session}:{id}"))
                } else if p["type"] == "token_count" {
                    let info = &p["info"];
                    if info.is_null() {
                        continue;
                    }
                    let total = info["total_token_usage"]["total_tokens"].as_u64();
                    let same = total.is_some() && previous == total;
                    previous = total;
                    if ledger || same {
                        continue;
                    }
                    (&info["last_token_usage"], format!("{session}:line:{index}"))
                } else {
                    continue;
                };
                let Some(at) = timestamp(&v["timestamp"]) else {
                    self.report.partial = true;
                    continue;
                };
                if copied_before.is_some_and(|start| at < start) {
                    continue;
                }
                let (Some(input), Some(output)) = (
                    usage["input_tokens"].as_u64(),
                    usage["output_tokens"].as_u64(),
                ) else {
                    self.report.partial = true;
                    continue;
                };
                let counts = TokenCounts {
                    total_tokens: input.saturating_add(output),
                    input_tokens: Some(input),
                    output_tokens: Some(output),
                    cached_read_tokens: usage["cached_input_tokens"].as_u64(),
                    cached_write_tokens: usage["cache_write_input_tokens"].as_u64(),
                    thought_tokens: usage["reasoning_output_tokens"].as_u64(),
                };
                self.add(
                    id,
                    &session,
                    TokenSample {
                        model: model.clone(),
                        at,
                        counts,
                    },
                    None,
                );
            } else {
                let msg = if ty == "message" { &v["message"] } else { &v };
                let u = &msg["usage"];
                if !u.is_object() {
                    continue;
                }
                let Some(at) = timestamp(&v["timestamp"])
                    .or_else(|| msg["timestamp"].as_i64().map(|ms| ms / 1000))
                else {
                    self.report.partial = true;
                    continue;
                };
                let (Some(input), Some(output)) = (u["input"].as_u64(), u["output"].as_u64())
                else {
                    self.report.partial = true;
                    continue;
                };
                let read = u["cacheRead"].as_u64();
                let write = u["cacheWrite"].as_u64();
                let inclusive = input
                    .saturating_add(read.unwrap_or(0))
                    .saturating_add(write.unwrap_or(0));
                let counts = TokenCounts {
                    total_tokens: inclusive.saturating_add(output),
                    input_tokens: Some(inclusive),
                    output_tokens: Some(output),
                    cached_read_tokens: read,
                    cached_write_tokens: write,
                    thought_tokens: u["reasoning"].as_u64(),
                };
                let model = msg["responseModel"]
                    .as_str()
                    .or_else(|| msg["model"].as_str())
                    .map(safe_label);
                let id = v["id"]
                    .as_str()
                    .map(|id| format!("{id}:{}:{model:?}", v["timestamp"]))
                    .unwrap_or_else(|| format!("{session}:{index}"));
                self.add(
                    id,
                    &session,
                    TokenSample { model, at, counts },
                    u["cost"]["total"].as_f64().filter(|n| *n >= 0.),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn usage_resume_deduplicates_ledger_and_keeps_cache_inside_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut rows = vec![json!({"type":"session_meta","payload":{"id":"private-id"}})];
        for (model, id, input, output, read, write, reason) in [
            ("A", "r1", 1000, 200, 600, 100, 40),
            ("B", "r2", 500, 100, 300, 50, 20),
            ("B", "r2", 500, 100, 300, 50, 20),
            ("B", "r3", 200, 50, 100, 0, 10),
        ] {
            rows.push(json!({"type":"turn_context","payload":{"model":model}}));
            rows.push(json!({"type":"token_usage_record","timestamp":"2026-12-29T00:02:00.100Z","payload":{"response_id":id,"usage":{"input_tokens":input,"output_tokens":output,"cached_input_tokens":read,"cache_write_input_tokens":write,"reasoning_output_tokens":reason}}}));
            rows.push(json!({"type":"event_msg","timestamp":"2026-12-29T00:02:00Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":input,"output_tokens":output}}}}));
        }
        fs::write(
            dir.path().join("turn.jsonl"),
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        // Fix the fixture mtime as well as the scan clock.
        let now = timestamp(&json!("2026-12-29T00:03:00Z")).unwrap();
        fs::File::options()
            .write(true)
            .open(dir.path().join("turn.jsonl"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(now as u64))
            .unwrap();
        let report = scan("codex", vec![dir.path().into()], now).await.unwrap();
        assert_eq!(report.records.len(), 3);
        assert_eq!(
            report
                .records
                .iter()
                .map(|r| r.sample.counts.total_tokens)
                .sum::<u64>(),
            2050
        );
        assert_eq!(
            report
                .records
                .iter()
                .filter_map(|r| r.sample.counts.cached_read_tokens)
                .sum::<u64>(),
            1000
        );
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("private-id"));
    }

    #[test]
    fn usage_pi_disjoint_input_and_missing_prices() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pi.jsonl");
        let line = json!({"type":"message","id":"entry","timestamp":"2026-12-29T00:03:00Z","message":{"model":"a","usage":{"input":300,"cacheRead":600,"cacheWrite":100,"output":200,"reasoning":40}}});
        fs::write(&file, format!("{line}\n{line}\n")).unwrap();
        let mut scan = Scan {
            provider: "pi".into(),
            ..Default::default()
        };
        scan.file(&file, &mut 10000).unwrap();
        assert_eq!(scan.report.records.len(), 1);
        assert_eq!(scan.report.records[0].sample.counts.total_tokens, 1200);
        assert!(scan.report.records[0].reported_usd.is_none());
    }
}
