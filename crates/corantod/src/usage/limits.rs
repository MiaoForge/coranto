use super::*;
use coranto_acp::{
    resolve_effective_path, resolve_provider_executable, scrub_cli_spec_env,
    DEFAULT_DISCOVERY_TIMEOUT,
};
use coranto_cli::{CliRunner, CliSpec};
use serde_json::{json, Value};
use std::{
    io::{self, ErrorKind},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub(super) async fn read(runner: &CliRunner, provider: &str) -> Option<UsageReport> {
    let path = resolve_effective_path(runner, DEFAULT_DISCOVERY_TIMEOUT).await;
    let bin = resolve_provider_executable(provider, &path)?;
    let temp = tempfile::tempdir().ok()?;
    let spec = scrub_cli_spec_env(
        CliSpec::new(bin)
            .env("PATH", path)
            .cwd(temp.path())
            .timeout(Duration::from_secs(12))
            .max_output_bytes(512 * 1024),
    );
    match provider {
        "codex" => runner
            .probe_stdio(&spec.arg("app-server"), codex)
            .await
            .ok(),
        "agy" => {
            let out = runner
                .run_checked(&spec.args(["usage", "--json"]))
                .await
                .ok()?;
            agy(&serde_json::from_slice(&out.stdout).ok()?)
        }
        _ => None,
    }
}

async fn codex(
    mut input: tokio::process::ChildStdin,
    output: tokio::process::ChildStdout,
) -> io::Result<UsageReport> {
    let mut lines = BufReader::new(output.take(512 * 1024)).lines();
    let mut account = None;
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"clientInfo":{"name":"coranto","version":env!("CARGO_PKG_VERSION")}}),
        ),
        (2, "account/read", json!({"refreshToken":false})),
        (3, "account/rateLimits/read", Value::Null),
    ] {
        let request = json!({"id":id,"method":method,"params":params});
        input.write_all(format!("{request}\n").as_bytes()).await?;
        loop {
            let line = lines.next_line().await?.ok_or(ErrorKind::UnexpectedEof)?;
            let frame: Value = serde_json::from_str(&line)?;
            if frame["id"] != id {
                continue;
            }
            if id == 3 {
                // Even a failed limits RPC can identify the account whose last
                // observation is safe to show. Never reuse another workspace.
                return Ok(
                    codex_limits(&frame["result"], account.clone()).unwrap_or_else(|| {
                        UsageReport {
                            account,
                            partial: true,
                            ..Default::default()
                        }
                    }),
                );
            }
            let result = frame.get("result").ok_or(ErrorKind::InvalidData)?;
            match id {
                1 => input.write_all(b"{\"method\":\"initialized\"}\n").await?,
                2 => {
                    account = result["account"]["email"].as_str().map(|email| {
                        opaque(&format!(
                            "{}:{}",
                            email.trim().to_lowercase(),
                            result["account"]["workspaceName"]
                        ))
                    })
                }
                _ => return Err(ErrorKind::InvalidData.into()),
            }
            break;
        }
    }
    Err(ErrorKind::InvalidData.into())
}

fn codex_limits(value: &Value, account: Option<String>) -> Option<UsageReport> {
    let mut windows = Vec::new();
    let mut pools = vec![("codex", &value["rateLimits"])];
    if let Some(map) = value["rateLimitsByLimitId"].as_object() {
        for (name, pool) in map {
            if name == "codex" {
                pools[0].1 = pool;
            } else {
                pools.push((name, pool));
            }
        }
    }
    for (name, pool) in pools {
        for key in ["primary", "secondary"] {
            let w = &pool[key];
            let Some(used) = w["usedPercent"].as_f64() else {
                continue;
            };
            let period = match w["windowDurationMins"].as_u64() {
                Some(300) => "5h".into(),
                Some(10080) => "weekly".into(),
                Some(m) => format!("{m} min"),
                None => key.into(),
            };
            windows.push(QuotaWindow {
                label: format!("{} · {period}", safe_label(name)),
                remaining: (100.0 - used).clamp(0., 100.),
                resets_at: w["resetsAt"].as_i64().filter(|n| *n > 0),
            });
        }
        let monthly = &pool["individualLimit"];
        if let Some(left) = monthly["remainingPercent"].as_f64() {
            windows.push(QuotaWindow {
                label: format!("{} · monthly", safe_label(name)),
                remaining: left.clamp(0., 100.),
                resets_at: monthly["resetsAt"].as_i64().filter(|n| *n > 0),
            });
        }
    }
    (!windows.is_empty()).then_some(UsageReport {
        windows,
        account,
        ..Default::default()
    })
}

fn agy(value: &Value) -> Option<UsageReport> {
    let mut windows = vec![];
    for group in value.pointer("/command/data/groups")?.as_array()? {
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let Some(fraction) = bucket["remaining_fraction"].as_f64() else {
                continue;
            };
            let family = group["name"]
                .as_str()
                .or_else(|| bucket["id"].as_str())
                .unwrap_or("Antigravity");
            let period = bucket["window"].as_str().unwrap_or_default();
            windows.push(QuotaWindow {
                label: format!("{} · {}", safe_label(family), safe_label(period)),
                remaining: (fraction * 100.).clamp(0., 100.),
                resets_at: timestamp(&bucket["reset_time"]).filter(|t| *t > 0),
            });
        }
    }
    (!windows.is_empty()).then_some(UsageReport {
        windows,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usage_limits_keep_independent_pools_and_unknown_resets() {
        let report=codex_limits(&json!({"rateLimits":{"primary":{"usedPercent":99}},"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":68,"windowDurationMins":300,"resetsAt":100},"secondary":{"usedPercent":39,"windowDurationMins":10080}},"other":{"primary":{"usedPercent":100}}}}),None).unwrap();
        assert_eq!(report.windows.len(), 3);
        assert_eq!(report.windows[0].remaining, 32.);
        assert_eq!(report.windows[1].remaining, 61.);
        assert_eq!(report.windows[2].remaining, 0.);
        let ag=agy(&json!({"command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"weekly","remaining_fraction":0.3,"reset_time":"1970-01-01T00:00:00Z"}]}]}}})).unwrap();
        assert_eq!(ag.windows[0].remaining, 30.);
        assert!(ag.windows[0].resets_at.is_none());
        assert!(codex_limits(&json!({}), None).is_none());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn usage_probe_waits_for_handshake_and_reaps_child() {
        let runner = CliRunner::new();
        let mock = CliSpec::new("/bin/sh").args([
            "-c",
            r#"
read -r init
echo '{"id":1,"result":{}}'
read -r ready
read -r account
echo '{"id":2,"result":{"account":{"email":"private@example.invalid"}}}'
read -r limits
echo '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":40}}}}'
read -r done
"#,
        ]);
        let report = runner.probe_stdio(&mock, codex).await.unwrap();
        assert_eq!(report.windows[0].remaining, 60.);
        assert!(!serde_json::to_string(&report).unwrap().contains("private"));
        assert_eq!(runner.active_count(), 0);
    }
}
