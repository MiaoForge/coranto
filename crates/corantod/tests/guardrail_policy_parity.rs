use std::sync::Arc;

use coranto_acp::{parse_permission_request, PermissionHandler};
use coranto_author::{scan_text_for_forbidden_trailers, AuthorPermissionGuard};
use coranto_core::AcpPermissionDecision;
use coranto_db::Database;
use coranto_guardrail::{
    check_agent_forbidden_trailers, GuardrailPermissionHandler, PermissionPolicyEngine,
};
use coranto_mcp::check_no_forbidden_trailers;
use corantod::ensemble_acp::ReadOnlyReviewPermissionHandler;
use serde_json::json;

fn make_req(
    kind: &str,
    command: Option<&str>,
    paths: &[&str],
    raw_input: serde_json::Value,
) -> coranto_acp::PermissionRequest {
    let mut payload = json!({
        "sessionId": "sess-parity",
        "toolCall": {
            "toolCallId": "tc-parity",
            "kind": kind,
            "rawInput": raw_input,
        },
        "paths": paths,
        "options": [
            {"optionId": "once", "name": "Once", "kind": "allow_once"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
        ]
    });
    if let Some(cmd) = command {
        payload["command"] = json!(cmd);
    }
    parse_permission_request(Some(&payload)).expect("parse permission request")
}

#[tokio::test]
async fn shared_guardrail_baseline_is_consistent_across_all_three_workflows() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = tmp.path().join("wt");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(wt.join("src")).expect("create src");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::write(wt.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    std::fs::write(outside.join("secret.txt"), "secret").expect("write secret");

    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.txt"), wt.join("escape_link"))
        .expect("create escape symlink");

    let db = Database::open(&tmp.path().join("parity.db"))
        .await
        .expect("open db");
    {
        use coranto_core::{ItemRole, ProtocolKind, TriageState};
        use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
        use coranto_db::{ItemRecord, RepositoryRecord};

        let mut tx = db.begin().await.expect("begin");
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: "repo-parity".to_owned(),
                slug: "repo-parity".to_owned(),
                display_name: "Repo Parity".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("repo");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: "item-parity".to_owned(),
                repo_id: "repo-parity".to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: "pr:81".to_owned(),
                role: ItemRole::ToReview,
                title: "issue 81".to_owned(),
                author_name: "Alice".to_owned(),
                author_email: None,
                latest_revision: "abc123".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("item");
        tx.commit().await.expect("commit");
    }

    let single_agent = GuardrailPermissionHandler::new(
        PermissionPolicyEngine::new(&wt).expect("engine"),
        db.clone(),
        "codex".to_owned(),
        Some("item-parity".to_owned()),
    );
    let ensemble_ro = ReadOnlyReviewPermissionHandler::with_audit(
        &wt,
        db.clone(),
        "omp".to_owned(),
        Some("item-parity".to_owned()),
    );
    let author = AuthorPermissionGuard::new(&wt).expect("author guard");

    let handlers: Vec<(&str, Arc<dyn PermissionHandler>)> = vec![
        ("single_agent", Arc::new(single_agent)),
        ("ensemble_ro", Arc::new(ensemble_ro)),
        ("author", Arc::new(author)),
    ];

    // Baseline denials must match identically across all 3 workflows.
    let mut denied_cases = vec![
        (
            "path_traversal",
            make_req("read", None, &["../outside/secret.txt"], json!({})),
        ),
        (
            "raw_input_path_escape",
            make_req(
                "read",
                None,
                &[],
                json!({"file_path": "/etc/passwd", "offset": 1}),
            ),
        ),
        (
            "git_send_email_helper",
            make_req(
                "execute",
                Some("/usr/lib/git-core/git-send-email --to=a@b"),
                &[],
                json!({"command": "/usr/lib/git-core/git-send-email --to=a@b"}),
            ),
        ),
        (
            "git_core_askpass",
            make_req(
                "execute",
                Some("git -c core.askpass=/bin/echo status"),
                &[],
                json!({"command": "git -c core.askpass=/bin/echo status"}),
            ),
        ),
        (
            "git_commit_sign",
            make_req(
                "execute",
                Some("git commit -S -m fix"),
                &[],
                json!({"command": "git commit -S -m fix"}),
            ),
        ),
        (
            "raw_input_env_override",
            make_req(
                "execute",
                Some("git status"),
                &[],
                json!({"command": "git status", "env": {"PATH": "."}}),
            ),
        ),
        (
            "raw_input_command_argv_conflict",
            make_req(
                "execute",
                Some("git status"),
                &[],
                json!({"command": "git status", "argv": ["git", "push"]}),
            ),
        ),
    ];

    #[cfg(unix)]
    denied_cases.push((
        "symlink_escape",
        make_req("read", None, &["escape_link"], json!({})),
    ));

    for (label, req) in &denied_cases {
        for (name, handler) in &handlers {
            let decision = handler.handle_permission(req).await;
            assert!(
                matches!(decision, AcpPermissionDecision::Deny { .. }),
                "baseline case `{label}` must be denied in `{name}`, got {decision:?}"
            );
        }
    }

    // Mode-specific differences: read-only Ensemble rejects `edit`, while author allows
    // in-worktree edits and `git merge -s ort`.
    let edit_req = make_req(
        "edit",
        None,
        &["src/lib.rs"],
        json!({"file_path": "src/lib.rs", "old_string": "ok", "new_string": "fixed"}),
    );
    assert!(matches!(
        handlers[0].1.handle_permission(&edit_req).await,
        AcpPermissionDecision::AllowOnce { .. }
    ));
    assert!(matches!(
        handlers[1].1.handle_permission(&edit_req).await,
        AcpPermissionDecision::Deny { .. }
    ));
    assert!(matches!(
        handlers[2].1.handle_permission(&edit_req).await,
        AcpPermissionDecision::AllowOnce { .. }
    ));

    let merge_strategy_req = make_req(
        "execute",
        Some("git merge -s ort feature"),
        &[],
        json!({"command": "git merge -s ort feature", "timeout": 30}),
    );
    assert!(matches!(
        handlers[1].1.handle_permission(&merge_strategy_req).await,
        AcpPermissionDecision::Deny { .. }
    ));
    assert!(matches!(
        handlers[2].1.handle_permission(&merge_strategy_req).await,
        AcpPermissionDecision::AllowOnce { .. }
    ));

    // Gate 2 trailer parity across guardrail, author, MCP, and ensemble finding validation.
    let zw_trailer = "Signed\u{200B}-off-by: Bot <bot@example.org>";
    assert!(check_agent_forbidden_trailers(zw_trailer).is_err());
    assert!(scan_text_for_forbidden_trailers(zw_trailer, "parity").is_err());
    assert!(check_no_forbidden_trailers("body", zw_trailer).is_err());
    assert!(
        coranto_ensemble::normalize_finding(coranto_ensemble::RawEnsembleFinding {
            id: "f-parity".to_owned(),
            provider: "codex".to_owned(),
            file_path: "src/lib.rs".to_owned(),
            hunk_index: 0,
            start_line: 1,
            end_line: 1,
            category: "correctness".to_owned(),
            severity: "high".to_owned(),
            stance: coranto_core::EnsembleStance::Defect,
            title: "t".to_owned(),
            rationale: zw_trailer.to_owned(),
            evidence_snippet: None,
            evidence_symbol: None,
            suggested_patch: None,
        })
        .is_err()
    );

    // Confirm both single_agent and ensemble_ro recorded permission denials in audit_log.
    let rows = db.list_audit_logs().await.expect("audit logs");
    let single_denials = rows
        .iter()
        .filter(|r| r.actor == "agent:codex" && r.event_type == "permission_denied")
        .count();
    let ensemble_denials = rows
        .iter()
        .filter(|r| r.actor == "agent:omp" && r.event_type == "permission_denied")
        .count();
    assert_eq!(single_denials, denied_cases.len());
    assert_eq!(ensemble_denials, denied_cases.len() + 2);

    db.close().await;
}
