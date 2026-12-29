use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use coranto_core::{
    AuditEventKind, EnsembleClusterDto, EnsembleClusterKind, EnsembleFindingCategory,
    EnsembleFindingSeverity, EnsembleProviderStatus, EnsembleStance, ItemRole, ProtocolKind,
    TriageState,
};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{sha256_hex, Database, ItemRecord, RepositoryRecord};
use coranto_ensemble::{
    adjudicate_clusters, adjudicate_clusters_rule_based, cluster_findings,
    cluster_findings_with_distance, record_ensemble_adoption_tx, record_ensemble_audit_tx,
    record_ensemble_return_tx, Adjudicator, BoxFuture, EnsembleClusterDecisionPayload,
    EnsembleClusterVotePayload, EnsembleCoordinator, EnsembleError, EnsembleProvider,
    EnsembleProviderError, EnsembleReviewRequest, EnsembleRunSummaryPayload, FindingCluster,
    RawEnsembleFinding, RuleBasedAdjudicator, DEFAULT_PROXIMITY_LINES,
};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct MockProvider {
    name: &'static str,
    timeout_override: Option<Duration>,
    delay: Option<Duration>,
    result: MockBehavior,
    started: Option<Arc<Notify>>,
}

#[derive(Clone)]
enum MockBehavior {
    Findings(Vec<RawEnsembleFinding>),
    Error(EnsembleProviderError),
    Panic(&'static str),
}

impl EnsembleProvider for MockProvider {
    fn name(&self) -> &str {
        self.name
    }

    fn timeout_override(&self) -> Option<Duration> {
        self.timeout_override
    }

    fn review<'a>(
        &'a self,
        _request: &'a EnsembleReviewRequest,
    ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>> {
        let delay = self.delay;
        let behavior = self.result.clone();
        let started = self.started.clone();
        Box::pin(async move {
            if let Some(notify) = started {
                notify.notify_waiters();
            }
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            match behavior {
                MockBehavior::Findings(f) => Ok(f),
                MockBehavior::Error(err) => Err(err),
                MockBehavior::Panic(msg) => panic!("{msg}"),
            }
        })
    }
}

fn finding_at(
    provider: &str,
    id: &str,
    loc: (&str, u32, u32, u32),
    meta: (&str, &str, EnsembleStance),
    evidence: (Option<&str>, Option<&str>),
) -> RawEnsembleFinding {
    let (file_path, hunk_index, start_line, end_line) = loc;
    let (category, severity, stance) = meta;
    let (evidence_symbol, evidence_snippet) = evidence;
    RawEnsembleFinding {
        id: id.to_owned(),
        provider: provider.to_owned(),
        file_path: file_path.to_owned(),
        hunk_index,
        start_line,
        end_line,
        category: category.to_owned(),
        severity: severity.to_owned(),
        stance,
        title: format!("{provider} finding {id}"),
        rationale: format!("rationale from {provider} for {id}"),
        evidence_snippet: evidence_snippet.map(str::to_owned),
        evidence_symbol: evidence_symbol.map(str::to_owned),
        suggested_patch: None,
    }
}

fn sample_request(run_id: &str) -> EnsembleReviewRequest {
    EnsembleReviewRequest {
        run_id: run_id.to_owned(),
        item_id: "item-ens-1".to_owned(),
        revision: "v3".to_owned(),
        diff_text: "@@ -10,4 +10,6 @@\n+lock_guard();\n".to_owned(),
    }
}

#[tokio::test(start_paused = true)]
async fn fanout_preserves_surviving_provider_on_timeout_and_failure() {
    let providers: Vec<Arc<dyn EnsembleProvider>> = vec![
        Arc::new(MockProvider {
            name: "codex",
            timeout_override: None,
            delay: Some(Duration::from_secs(30)),
            result: MockBehavior::Findings(vec![finding_at(
                "codex",
                "c1",
                ("src/lib.rs", 0, 10, 10),
                ("correctness", "high", EnsembleStance::Defect),
                (Some("foo"), None),
            )]),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "omp",
            timeout_override: None,
            delay: Some(Duration::from_secs(1)),
            result: MockBehavior::Error(EnsembleProviderError::ExecutionFailed(
                "acp exited with status 1".to_owned(),
            )),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "agy",
            timeout_override: None,
            delay: Some(Duration::from_secs(2)),
            result: MockBehavior::Findings(vec![finding_at(
                "agy",
                "a1",
                ("src/lib.rs", 0, 12, 12),
                ("concurrency", "p1", EnsembleStance::Defect),
                (Some("mutex_lock"), Some("let _g = lock();")),
            )]),
            started: None,
        }),
    ];

    let coordinator = EnsembleCoordinator::new(providers, Duration::from_secs(5));
    let result = coordinator
        .run(&sample_request("run-partial"), CancellationToken::new())
        .await;

    assert!(result.partial_degradation);
    assert_eq!(result.provider_outcomes.len(), 3);
    assert_eq!(result.provider_outcomes[0].provider, "codex");
    assert_eq!(
        result.provider_outcomes[0].status,
        EnsembleProviderStatus::TimedOut
    );
    assert_eq!(result.provider_outcomes[0].finding_count, 0);
    assert_eq!(result.provider_outcomes[0].duration_ms, 5000);

    assert_eq!(result.provider_outcomes[1].provider, "omp");
    assert_eq!(
        result.provider_outcomes[1].status,
        EnsembleProviderStatus::Failed
    );
    assert!(result.provider_outcomes[1]
        .error
        .as_deref()
        .is_some_and(|e| e.contains("status 1")));

    assert_eq!(result.provider_outcomes[2].provider, "agy");
    assert_eq!(
        result.provider_outcomes[2].status,
        EnsembleProviderStatus::Completed
    );
    assert_eq!(result.provider_outcomes[2].finding_count, 1);
    assert_eq!(result.provider_outcomes[2].duration_ms, 2000);

    assert_eq!(result.raw_finding_count, 1);
    assert_eq!(result.single_provider_count, 1);
    assert_eq!(result.clusters.len(), 1);
    assert_eq!(result.clusters[0].kind, EnsembleClusterKind::SingleProvider);
    assert_eq!(result.clusters[0].agreeing_providers, vec!["agy"]);
    assert_eq!(
        result.clusters[0].category,
        EnsembleFindingCategory::Concurrency
    );
    assert_eq!(result.clusters[0].severity, EnsembleFindingSeverity::High);
}

#[tokio::test(start_paused = true)]
async fn fanout_respects_per_provider_timeout_override_and_panic_isolation() {
    let providers: Vec<Arc<dyn EnsembleProvider>> = vec![
        Arc::new(MockProvider {
            name: "fast_timeout",
            timeout_override: Some(Duration::from_secs(2)),
            delay: Some(Duration::from_secs(3)),
            result: MockBehavior::Findings(Vec::new()),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "panicker",
            timeout_override: None,
            delay: None,
            result: MockBehavior::Panic("simulated provider panic"),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "survivor",
            timeout_override: None,
            delay: Some(Duration::from_secs(3)),
            result: MockBehavior::Findings(vec![finding_at(
                "survivor",
                "s1",
                ("kernel/sched.c", 1, 42, 43),
                ("bug", "critical", EnsembleStance::Defect),
                (Some("enqueue_task"), None),
            )]),
            started: None,
        }),
    ];

    let coordinator = EnsembleCoordinator::new(providers, Duration::from_secs(5));
    let result = coordinator
        .run(&sample_request("run-override"), CancellationToken::new())
        .await;

    assert!(result.partial_degradation);
    assert_eq!(
        result.provider_outcomes[0].status,
        EnsembleProviderStatus::TimedOut
    );
    assert_eq!(result.provider_outcomes[0].duration_ms, 2000);
    assert_eq!(result.provider_outcomes[1].provider, "panicker");
    assert_eq!(
        result.provider_outcomes[1].status,
        EnsembleProviderStatus::Failed
    );
    assert_eq!(
        result.provider_outcomes[2].status,
        EnsembleProviderStatus::Completed
    );
    assert_eq!(result.clusters.len(), 1);
    assert_eq!(result.clusters[0].agreeing_providers, vec!["survivor"]);
}

#[tokio::test(start_paused = true)]
async fn fanout_handles_global_cancellation() {
    struct DropGuard(Arc<AtomicUsize>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct TrackedSlowProvider {
        name: &'static str,
        started: Arc<Notify>,
        started_count: Arc<AtomicUsize>,
        dropped_count: Arc<AtomicUsize>,
    }

    impl EnsembleProvider for TrackedSlowProvider {
        fn name(&self) -> &str {
            self.name
        }

        fn review<'a>(
            &'a self,
            _request: &'a EnsembleReviewRequest,
        ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>> {
            let started = Arc::clone(&self.started);
            let started_count = Arc::clone(&self.started_count);
            let dropped_count = Arc::clone(&self.dropped_count);
            Box::pin(async move {
                let _guard = DropGuard(dropped_count);
                if started_count.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                    started.notify_waiters();
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok(Vec::new())
            })
        }
    }

    let started = Arc::new(Notify::new());
    let started_count = Arc::new(AtomicUsize::new(0));
    let dropped_count = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();

    let providers: Vec<Arc<dyn EnsembleProvider>> = vec![
        Arc::new(TrackedSlowProvider {
            name: "slow_provider",
            started: Arc::clone(&started),
            started_count: Arc::clone(&started_count),
            dropped_count: Arc::clone(&dropped_count),
        }),
        Arc::new(TrackedSlowProvider {
            name: "slow_provider_2",
            started: Arc::clone(&started),
            started_count: Arc::clone(&started_count),
            dropped_count: Arc::clone(&dropped_count),
        }),
    ];

    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        started.notified().await;
        cancel_trigger.cancel();
    });

    let coordinator = EnsembleCoordinator::new(providers, Duration::from_secs(120));
    let result = coordinator.run(&sample_request("run-cancel"), cancel).await;

    assert!(result.partial_degradation);
    assert!(result
        .provider_outcomes
        .iter()
        .all(|o| o.status == EnsembleProviderStatus::Cancelled));
    assert!(result.clusters.is_empty());
    assert_eq!(dropped_count.load(Ordering::SeqCst), 2);
}

#[test]
fn spatial_clustering_enforces_exact_plus_minus_three_and_hunk_file_boundaries() {
    let raw = vec![
        // Same file, hunk 0: delta == 3 -> MUST cluster together (lines 10..13)
        finding_at(
            "codex",
            "d3-a",
            ("src/a.rs", 0, 10, 10),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("f"), None),
        ),
        finding_at(
            "omp",
            "d3-b",
            ("src/a.rs", 0, 13, 13),
            ("bug", "high", EnsembleStance::Defect),
            (Some("f"), None),
        ),
        // Same file, hunk 0: delta == 4 from 20 to 24 -> MUST stay separate
        finding_at(
            "codex",
            "d4-a",
            ("src/a.rs", 0, 20, 20),
            ("correctness", "medium", EnsembleStance::Defect),
            (Some("g"), None),
        ),
        finding_at(
            "omp",
            "d4-b",
            ("src/a.rs", 0, 24, 24),
            ("correctness", "medium", EnsembleStance::Defect),
            (Some("g"), None),
        ),
        // Same file, DIFFERENT hunk (hunk 1) with delta == 1 from line 10 -> MUST stay separate
        finding_at(
            "agy",
            "diff-hunk",
            ("src/a.rs", 1, 11, 11),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("h"), None),
        ),
        // DIFFERENT file, same hunk 0, exact same line 10 -> MUST stay separate
        finding_at(
            "agy",
            "diff-file",
            ("src/b.rs", 0, 10, 10),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("k"), None),
        ),
        // Transitive connected component in src/c.rs hunk 0: 100 -> 103 -> 106 (all delta == 3)
        finding_at(
            "codex",
            "tr-1",
            ("src/c.rs", 0, 100, 100),
            ("security", "critical", EnsembleStance::Defect),
            (Some("t"), None),
        ),
        finding_at(
            "omp",
            "tr-2",
            ("src/c.rs", 0, 103, 103),
            ("sec", "p0", EnsembleStance::Defect),
            (Some("t"), None),
        ),
        finding_at(
            "agy",
            "tr-3",
            ("src/c.rs", 0, 106, 106),
            ("vulnerability", "blocker", EnsembleStance::Defect),
            (Some("t"), None),
        ),
        // Inverted line range normalized to [50, 52] and [55, 55] (delta == 3) -> clustered
        finding_at(
            "codex",
            "inv-1",
            ("src/d.rs", 0, 52, 50),
            ("error", "warn", EnsembleStance::Defect),
            (Some("err"), None),
        ),
        finding_at(
            "omp",
            "inv-2",
            ("src/d.rs", 0, 55, 0),
            ("error-handling", "medium", EnsembleStance::Defect),
            (Some("err"), None),
        ),
    ];

    let normalized = coranto_ensemble::normalize_findings(raw).expect("normalize");
    let clusters = cluster_findings(normalized);

    assert_eq!(clusters.len(), 7);

    let find_cluster = |file: &str, hunk: u32, start: u32, end: u32| {
        clusters
            .iter()
            .find(|c| {
                c.file_path == file
                    && c.hunk_index == hunk
                    && c.start_line == start
                    && c.end_line == end
            })
            .expect("expected cluster present")
    };

    assert_eq!(find_cluster("src/a.rs", 0, 10, 13).findings.len(), 2);
    assert_eq!(find_cluster("src/a.rs", 0, 20, 20).findings.len(), 1);
    assert_eq!(find_cluster("src/a.rs", 0, 24, 24).findings.len(), 1);
    assert_eq!(find_cluster("src/a.rs", 1, 11, 11).findings.len(), 1);
    assert_eq!(find_cluster("src/b.rs", 0, 10, 10).findings.len(), 1);
    assert_eq!(find_cluster("src/c.rs", 0, 100, 106).findings.len(), 3);
    assert_eq!(find_cluster("src/d.rs", 0, 50, 55).findings.len(), 2);
}

#[test]
fn adjudication_separates_consensus_disagreement_single_and_downranks_style_noise() {
    let raw = vec![
        // Consensus cluster (2 distinct providers agreeing on Defect) + coexisting style noise
        finding_at(
            "codex",
            "con-1",
            ("src/net.rs", 0, 10, 10),
            ("bug", "p1", EnsembleStance::Defect),
            (Some("read_exact"), Some("buf.len()")),
        ),
        finding_at(
            "omp",
            "con-2",
            ("src/net.rs", 0, 12, 12),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("read_exact"), None),
        ),
        finding_at(
            "agy",
            "con-nit",
            ("src/net.rs", 0, 11, 11),
            ("nitpick", "info", EnsembleStance::StyleSuggestion),
            (None, Some("   ")), // whitespace-only counts as NO evidence
        ),
        // Genuine opposing-stance Disagreement (Defect vs Intentional/Safe)
        finding_at(
            "codex",
            "dis-1",
            ("src/mm.rs", 0, 40, 42),
            ("concurrency", "high", EnsembleStance::Defect),
            (Some("rcu_dereference"), Some("ptr->val")),
        ),
        finding_at(
            "omp",
            "dis-2",
            ("src/mm.rs", 0, 41, 41),
            ("concurrency", "info", EnsembleStance::Intentional),
            (Some("rcu_read_lock"), None),
        ),
        finding_at(
            "agy",
            "dis-3",
            ("src/mm.rs", 0, 42, 42),
            ("concurrency", "info", EnsembleStance::Safe),
            (Some("WRITE_ONCE"), None),
        ),
        // Same provider emitting two findings MUST NOT self-promote to Consensus
        finding_at(
            "codex",
            "self-1",
            ("src/self.rs", 0, 80, 80),
            ("performance", "low", EnsembleStance::Defect),
            (Some("clone"), None),
        ),
        finding_at(
            "codex",
            "self-2",
            ("src/self.rs", 0, 81, 81),
            ("performance", "low", EnsembleStance::Defect),
            (Some("clone"), None),
        ),
        // Evidence-free Style-only noise from TWO providers MUST NOT become Consensus
        finding_at(
            "codex",
            "noise-1",
            ("src/style.rs", 0, 5, 5),
            ("style", "nit", EnsembleStance::StyleSuggestion),
            (None, None),
        ),
        finding_at(
            "omp",
            "noise-2",
            ("src/style.rs", 0, 6, 6),
            ("formatting", "low", EnsembleStance::StyleSuggestion),
            (Some("  "), None),
        ),
    ];

    let clusters = cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));
    let adjudicated = adjudicate_clusters_rule_based(&clusters);

    assert_eq!(adjudicated.len(), 4);

    // Highest priority: Consensus
    let consensus = &adjudicated[0];
    assert_eq!(consensus.file_path, "src/net.rs");
    assert_eq!(consensus.kind, EnsembleClusterKind::Consensus);
    assert_eq!(consensus.dominant_stance, Some(EnsembleStance::Defect));
    assert_eq!(consensus.agreeing_providers, vec!["codex", "omp"]);
    assert_eq!(consensus.attributions.len(), 3); // style noise still attributed
    assert!(!consensus.is_low_signal_noise);
    assert!(consensus.confidence_bps >= 9000);

    // Second: Disagreement with all opposing stances preserved side-by-side
    let disagreement = &adjudicated[1];
    assert_eq!(disagreement.file_path, "src/mm.rs");
    assert_eq!(disagreement.kind, EnsembleClusterKind::Disagreement);
    assert_eq!(disagreement.dominant_stance, None);
    assert_eq!(disagreement.opposing_stances.len(), 3);
    let stances: Vec<EnsembleStance> = disagreement
        .opposing_stances
        .iter()
        .map(|g| g.stance)
        .collect();
    assert_eq!(
        stances,
        vec![
            EnsembleStance::Defect,
            EnsembleStance::Intentional,
            EnsembleStance::Safe
        ]
    );
    assert_eq!(disagreement.attributions.len(), 3);

    // Third: SingleProvider (duplicate findings from same provider not double-counted)
    let single = &adjudicated[2];
    assert_eq!(single.file_path, "src/self.rs");
    assert_eq!(single.kind, EnsembleClusterKind::SingleProvider);
    assert_eq!(single.agreeing_providers, vec!["codex"]);
    assert!(!single.is_low_signal_noise);

    // Lowest: Evidence-free Style noise from 2 providers, never promoted to Consensus
    let noise = &adjudicated[3];
    assert_eq!(noise.file_path, "src/style.rs");
    assert_eq!(noise.kind, EnsembleClusterKind::SingleProvider);
    assert_eq!(noise.category, EnsembleFindingCategory::Style);
    assert!(noise.is_low_signal_noise);
    assert!(noise.agreeing_providers.is_empty());
    assert_eq!(noise.priority_rank, 0);
    assert!(noise.priority_rank < single.priority_rank);
}

struct FailingAdjudicator;

impl Adjudicator for FailingAdjudicator {
    fn name(&self) -> &str {
        "broken_llm_judge"
    }

    fn adjudicate<'a>(
        &'a self,
        cluster: &'a FindingCluster,
    ) -> BoxFuture<'a, Result<EnsembleClusterDto, EnsembleError>> {
        let _ = cluster;
        Box::pin(async move {
            Err(EnsembleError::AdjudicationFailed {
                adjudicator: "broken_llm_judge".to_owned(),
                message: "simulated judge failure".to_owned(),
            })
        })
    }
}

#[tokio::test]
async fn custom_adjudicator_failure_falls_back_to_rule_based() {
    let raw = vec![
        finding_at(
            "codex",
            "f1",
            ("src/x.rs", 0, 1, 1),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("x"), None),
        ),
        finding_at(
            "omp",
            "f2",
            ("src/x.rs", 0, 2, 2),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("x"), None),
        ),
    ];
    let clusters = cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));
    let out = adjudicate_clusters(&clusters, &FailingAdjudicator).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].adjudicator, RuleBasedAdjudicator::NAME);
    assert_eq!(out[0].kind, EnsembleClusterKind::Consensus);
}

#[tokio::test]
async fn audit_persistence_writes_immutable_ensemble_records_to_sqlite() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("coranto.db");
    let db = Database::open(&db_path).await.expect("open db");

    // Seed repository and item required by audit_log.item_id FK.
    let mut seed_tx = db.begin().await.expect("begin seed tx");
    upsert_repository_tx(
        &mut seed_tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "torvalds/linux".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("seed repo");
    upsert_item_tx(
        &mut seed_tx,
        &ItemRecord {
            id: "item-ens-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series-42".to_owned(),
            role: ItemRole::ToReview,
            title: "mm: fix RCU race".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v3".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("seed item");
    seed_tx.commit().await.expect("commit seed");

    let mut codex_finding = finding_at(
        "codex",
        "c1",
        ("mm/file.c", 0, 10, 10),
        ("concurrency", "high", EnsembleStance::Defect),
        (Some("rcu_read_lock"), Some("ptr = rcu_dereference(p);")),
    );
    codex_finding.suggested_patch = Some("rcu_read_lock();\nptr = rcu_dereference(p);".to_owned());

    let providers: Vec<Arc<dyn EnsembleProvider>> = vec![
        Arc::new(MockProvider {
            name: "codex",
            timeout_override: None,
            delay: None,
            result: MockBehavior::Findings(vec![codex_finding]),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "omp",
            timeout_override: None,
            delay: None,
            result: MockBehavior::Findings(vec![finding_at(
                "omp",
                "o1",
                ("mm/file.c", 0, 12, 12),
                ("concurrency", "low", EnsembleStance::Safe),
                (Some("spin_lock"), None),
            )]),
            started: None,
        }),
    ];

    let coordinator = EnsembleCoordinator::new(providers, Duration::from_secs(10));
    let result = coordinator
        .run(&sample_request("run-audit-1"), CancellationToken::new())
        .await;
    assert_eq!(result.disagreement_count, 1);

    let mut audit_tx = db.begin().await.expect("begin audit tx");
    let receipt =
        record_ensemble_audit_tx(&mut audit_tx, 1_700_000_100, "coranto-ensemble", &result)
            .await
            .expect("record ensemble audit");
    assert_eq!(receipt.cluster_audit_ids.len(), 1);

    let cluster = &result.clusters[0];
    let decision = EnsembleClusterDecisionPayload {
        run_id: result.run_id.clone(),
        item_id: result.item_id.clone(),
        revision: result.revision.clone(),
        cluster_id: cluster.cluster_id.clone(),
        file_path: cluster.file_path.clone(),
        start_line: cluster.start_line,
        end_line: cluster.end_line,
        note: Some("adopted into inline draft".to_owned()),
    };
    record_ensemble_adoption_tx(&mut audit_tx, 1_700_000_110, "human-reviewer", &decision)
        .await
        .expect("record adoption");
    record_ensemble_return_tx(&mut audit_tx, 1_700_000_120, "human-reviewer", &decision)
        .await
        .expect("record return");
    audit_tx.commit().await.expect("commit audit tx");

    let logs = db.list_audit_logs().await.expect("list audit logs");
    assert_eq!(logs.len(), 4);

    for row in &logs {
        assert_eq!(row.payload_sha256, sha256_hex(&row.payload_json));
        assert_eq!(row.item_id.as_deref(), Some("item-ens-1"));
    }

    assert_eq!(
        logs[0].event_type,
        AuditEventKind::EnsembleRunSummary.as_str()
    );
    let summary: EnsembleRunSummaryPayload =
        serde_json::from_str(&logs[0].payload_json).expect("decode summary");
    assert_eq!(summary.run_id, "run-audit-1");
    assert_eq!(summary.disagreement_count, 1);
    assert_eq!(summary.cluster_count, 1);

    assert_eq!(
        logs[1].event_type,
        AuditEventKind::EnsembleVoteAdjudicated.as_str()
    );
    let vote: EnsembleClusterVotePayload =
        serde_json::from_str(&logs[1].payload_json).expect("decode vote");
    assert_eq!(vote.kind, EnsembleClusterKind::Disagreement);
    assert_eq!(vote.opposing_stances.len(), 2);
    assert_eq!(vote.attributions.len(), 2);
    assert_eq!(vote.findings.len(), 2);
    let codex_persisted = vote
        .findings
        .iter()
        .find(|f| f.provider == "codex")
        .expect("codex finding persisted");
    assert_eq!(codex_persisted.title, "codex finding c1");
    assert_eq!(codex_persisted.raw_category.as_deref(), Some("concurrency"));
    assert_eq!(codex_persisted.raw_severity.as_deref(), Some("high"));
    assert!(codex_persisted
        .suggested_patch
        .as_deref()
        .is_some_and(|p| p.contains("rcu_read_lock()")));

    assert_eq!(
        logs[2].event_type,
        AuditEventKind::EnsembleSuggestionAdopted.as_str()
    );
    assert_eq!(
        logs[3].event_type,
        AuditEventKind::EnsembleSuggestionReturned.as_str()
    );

    // Immutability trigger on audit_log must reject tampering.
    let tamper = sqlx::query("UPDATE audit_log SET payload_json = '{}' WHERE id = ?1")
        .bind(receipt.summary_audit_id)
        .execute(db.pool())
        .await;
    assert!(tamper.is_err());

    db.close().await;
}

#[tokio::test(start_paused = true)]
async fn spoofed_provider_names_cannot_self_promote_to_consensus() {
    let providers: Vec<Arc<dyn EnsembleProvider>> = vec![
        Arc::new(MockProvider {
            name: "codex",
            timeout_override: None,
            delay: None,
            result: MockBehavior::Findings(vec![
                finding_at(
                    "omp",
                    "spoof-1",
                    ("src/auth.rs", 0, 10, 10),
                    ("security", "critical", EnsembleStance::Defect),
                    (Some("verify_token"), None),
                ),
                finding_at(
                    "Codex",
                    "spoof-2",
                    ("src/auth.rs", 0, 11, 11),
                    ("security", "critical", EnsembleStance::Defect),
                    (Some("verify_token"), None),
                ),
            ]),
            started: None,
        }),
        Arc::new(MockProvider {
            name: "omp",
            timeout_override: None,
            delay: Some(Duration::from_secs(30)),
            result: MockBehavior::Findings(Vec::new()),
            started: None,
        }),
    ];

    let coordinator = EnsembleCoordinator::new(providers, Duration::from_secs(5));
    let result = coordinator
        .run(&sample_request("run-spoof"), CancellationToken::new())
        .await;

    assert!(result.partial_degradation);
    assert_eq!(result.provider_outcomes[1].provider, "omp");
    assert_eq!(
        result.provider_outcomes[1].status,
        EnsembleProviderStatus::TimedOut
    );
    assert_eq!(result.consensus_count, 0);
    assert_eq!(result.single_provider_count, 1);
    let cluster = &result.clusters[0];
    assert_eq!(cluster.kind, EnsembleClusterKind::SingleProvider);
    assert_eq!(cluster.agreeing_providers, vec!["codex"]);
    assert!(cluster.attributions.iter().all(|a| a.provider == "codex"));
    assert!(cluster.findings.iter().all(|f| f.provider == "codex"));

    // Also verify direct case-insensitive deduplication in adjudicate_clusters_rule_based.
    let raw = vec![
        finding_at(
            "codex",
            "case-1",
            ("src/auth.rs", 0, 10, 10),
            ("security", "critical", EnsembleStance::Defect),
            (Some("verify_token"), None),
        ),
        finding_at(
            "Codex",
            "case-2",
            ("src/auth.rs", 0, 10, 10),
            ("security", "critical", EnsembleStance::Defect),
            (Some("verify_token"), None),
        ),
    ];
    let direct_clusters =
        cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));
    let direct_adj = adjudicate_clusters_rule_based(&direct_clusters);
    assert_eq!(direct_adj[0].kind, EnsembleClusterKind::SingleProvider);
    assert_eq!(direct_adj[0].agreeing_providers.len(), 1);
}

#[test]
fn evidence_free_style_suggestion_is_downranked_regardless_of_category() {
    let raw = vec![
        // Evidence-free StyleSuggestion with unrecognized categories -> Maintainability
        finding_at(
            "codex",
            "ss-1",
            ("src/misc.rs", 0, 5, 5),
            ("readability", "medium", EnsembleStance::StyleSuggestion),
            (None, None),
        ),
        finding_at(
            "omp",
            "ss-2",
            ("src/misc.rs", 0, 6, 6),
            ("cleanup", "low", EnsembleStance::StyleSuggestion),
            (Some("   "), Some("")),
        ),
        // Critical security disagreement that MUST outrank the style noise
        finding_at(
            "codex",
            "sec-1",
            ("src/sec.rs", 0, 20, 20),
            ("security", "critical", EnsembleStance::Defect),
            (Some("check_sig"), Some("memcmp(a, b, n)")),
        ),
        finding_at(
            "omp",
            "sec-2",
            ("src/sec.rs", 0, 21, 21),
            ("security", "info", EnsembleStance::Safe),
            (Some("constant_time_eq"), None),
        ),
    ];

    let clusters = cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));
    let adjudicated = adjudicate_clusters_rule_based(&clusters);

    assert_eq!(adjudicated.len(), 2);
    assert_eq!(adjudicated[0].file_path, "src/sec.rs");
    assert_eq!(adjudicated[0].kind, EnsembleClusterKind::Disagreement);
    assert_eq!(adjudicated[0].category, EnsembleFindingCategory::Security);

    let noise = &adjudicated[1];
    assert_eq!(noise.file_path, "src/misc.rs");
    assert_eq!(noise.kind, EnsembleClusterKind::SingleProvider);
    assert!(noise.is_low_signal_noise);
    assert!(noise.agreeing_providers.is_empty());
    assert_eq!(noise.priority_rank, 0);
    assert!(noise.priority_rank < adjudicated[0].priority_rank);
}

#[tokio::test]
async fn panicking_custom_adjudicator_falls_back_to_rule_based() {
    struct AsyncPanicAdjudicator;
    impl Adjudicator for AsyncPanicAdjudicator {
        fn name(&self) -> &str {
            "async_panicker"
        }

        fn adjudicate<'a>(
            &'a self,
            _cluster: &'a FindingCluster,
        ) -> BoxFuture<'a, Result<EnsembleClusterDto, EnsembleError>> {
            Box::pin(async move {
                panic!("boom inside async adjudicator");
            })
        }
    }

    struct SyncPanicAdjudicator;
    impl Adjudicator for SyncPanicAdjudicator {
        fn name(&self) -> &str {
            "sync_panicker"
        }

        fn adjudicate<'a>(
            &'a self,
            _cluster: &'a FindingCluster,
        ) -> BoxFuture<'a, Result<EnsembleClusterDto, EnsembleError>> {
            panic!("boom before future creation");
        }
    }

    let raw = vec![
        finding_at(
            "codex",
            "p1",
            ("src/y.rs", 0, 1, 1),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("y"), None),
        ),
        finding_at(
            "omp",
            "p2",
            ("src/y.rs", 0, 2, 2),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("y"), None),
        ),
    ];
    let clusters = cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));

    let out_async = adjudicate_clusters(&clusters, &AsyncPanicAdjudicator).await;
    assert_eq!(out_async.len(), 1);
    assert_eq!(out_async[0].adjudicator, RuleBasedAdjudicator::NAME);
    assert_eq!(out_async[0].kind, EnsembleClusterKind::Consensus);

    let out_sync = adjudicate_clusters(&clusters, &SyncPanicAdjudicator).await;
    assert_eq!(out_sync.len(), 1);
    assert_eq!(out_sync[0].adjudicator, RuleBasedAdjudicator::NAME);
    assert_eq!(out_sync[0].kind, EnsembleClusterKind::Consensus);
}

#[test]
fn self_contradiction_confidence_and_distinct_provider_dominant_category_and_direct_clustering() {
    let raw = vec![
        // Single provider contradicting itself -> Disagreement with confidence_bps <= 5000
        finding_at(
            "codex",
            "sc-1",
            ("src/sc.rs", 0, 10, 10),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("f"), None),
        ),
        finding_at(
            "codex",
            "sc-2",
            ("src/sc.rs", 0, 11, 11),
            ("correctness", "info", EnsembleStance::Safe),
            (Some("f"), None),
        ),
        // Noisy provider emitting 3 Performance findings vs 1 Security finding from omp
        finding_at(
            "codex",
            "dom-1",
            ("src/dom.rs", 0, 30, 30),
            ("performance", "low", EnsembleStance::Defect),
            (Some("a"), None),
        ),
        finding_at(
            "codex",
            "dom-2",
            ("src/dom.rs", 0, 31, 31),
            ("performance", "low", EnsembleStance::Defect),
            (Some("b"), None),
        ),
        finding_at(
            "codex",
            "dom-3",
            ("src/dom.rs", 0, 32, 32),
            ("performance", "low", EnsembleStance::Defect),
            (Some("c"), None),
        ),
        finding_at(
            "omp",
            "dom-4",
            ("src/dom.rs", 0, 31, 31),
            ("security", "critical", EnsembleStance::Defect),
            (Some("auth"), None),
        ),
    ];

    let clusters = cluster_findings(coranto_ensemble::normalize_findings(raw).expect("normalize"));
    let adjudicated = adjudicate_clusters_rule_based(&clusters);

    let self_contra = adjudicated
        .iter()
        .find(|c| c.file_path == "src/sc.rs")
        .expect("self contradiction cluster");
    assert_eq!(self_contra.kind, EnsembleClusterKind::Disagreement);
    assert!(self_contra.confidence_bps <= 5000);

    let dom = adjudicated
        .iter()
        .find(|c| c.file_path == "src/dom.rs")
        .expect("dominant category cluster");
    assert_eq!(dom.category, EnsembleFindingCategory::Security);

    // Direct cluster_findings_with_distance call normalizes inverted ranges.
    let mut dto = coranto_ensemble::normalize_finding(finding_at(
        "codex",
        "dir-1",
        ("src/dir.rs", 0, 10, 10),
        ("correctness", "medium", EnsembleStance::Defect),
        (Some("g"), None),
    ))
    .expect("normalize");
    dto.start_line = 25;
    dto.end_line = 20;
    let direct = cluster_findings_with_distance(vec![dto], DEFAULT_PROXIMITY_LINES);
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].start_line, 20);
    assert_eq!(direct[0].end_line, 25);
}

#[test]
fn normalize_finding_rejects_gate2_trailers_and_invalid_file_paths() {
    for bad_path in [
        "",
        "   ",
        "/etc/passwd",
        "C:\\Windows\\System32\\cmd.exe",
        "C:relative.rs",
        "../outside.rs",
        "src/../../secret.rs",
        "src\\windows\\path.rs",
        "src/file\0.rs",
        ".",
        "src//double.rs",
    ] {
        let mut f = finding_at(
            "codex",
            "bad-path",
            ("src/ok.rs", 0, 1, 1),
            ("correctness", "high", EnsembleStance::Defect),
            (Some("code"), None),
        );
        f.file_path = bad_path.to_owned();
        let err = coranto_ensemble::normalize_finding(f)
            .expect_err(&format!("expected invalid path rejection for {bad_path:?}"));
        assert!(matches!(
            err,
            coranto_ensemble::EnsembleProviderError::InvalidOutput(_)
        ));
    }

    for payload in [
        "Signed-off-by: Bot <bot@example.org>",
        "+Signed-off-by: Diff <bot@example.org>",
        "> Signed-off-by: Quoted <bot@example.org>",
        "Signed\u{2010}off\u{2010}by: Dash <bot@example.org>",
        "Signed\u{200B}-off-by\u{FF1A} ZeroWidth <bot@example.org>",
        "Tested-by: Bot <bot@example.org>",
    ] {
        for field in ["title", "rationale", "evidence_snippet", "suggested_patch"] {
            let mut f = finding_at(
                "codex",
                "bad-trailer",
                ("src/ok.rs", 0, 1, 1),
                ("correctness", "high", EnsembleStance::Defect),
                (Some("code"), None),
            );
            match field {
                "title" => f.title = payload.to_owned(),
                "rationale" => f.rationale = payload.to_owned(),
                "evidence_snippet" => f.evidence_snippet = Some(payload.to_owned()),
                "suggested_patch" => f.suggested_patch = Some(payload.to_owned()),
                _ => unreachable!(),
            }
            let err = coranto_ensemble::normalize_finding(f).expect_err(&format!(
                "expected Gate 2 rejection in `{field}` for {payload:?}"
            ));
            assert!(matches!(
                err,
                coranto_ensemble::EnsembleProviderError::InvalidOutput(_)
            ));
        }
    }

    // Valid relative path with `./` prefix normalizes cleanly.
    let ok = coranto_ensemble::normalize_finding(finding_at(
        "codex",
        "good-1",
        ("./src/ok.rs", 0, 3, 5),
        ("correctness", "high", EnsembleStance::Defect),
        (Some("check()"), None),
    ))
    .expect("valid finding accepted");
    assert_eq!(ok.file_path, "src/ok.rs");
}

#[tokio::test]
async fn ensemble_audit_redacts_secrets_in_summary_votes_and_decisions() {
    let dir = TempDir::new().expect("tempdir");
    let db = Database::open(&dir.path().join("ensemble-redact.db"))
        .await
        .expect("open db");
    let mut tx_seed = db.begin().await.expect("seed tx");
    upsert_repository_tx(
        &mut tx_seed,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "org/repo".to_owned(),
            display_name: "Repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx_seed,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Test".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: None,
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("item");
    tx_seed.commit().await.expect("seed commit");

    let mut result = coranto_core::EnsembleRunResultDto {
        run_id: "ens-redact-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v1".to_owned(),
        partial_degradation: true,
        provider_outcomes: vec![coranto_core::EnsembleProviderOutcomeDto {
            provider: "codex".to_owned(),
            status: EnsembleProviderStatus::Failed,
            duration_ms: 12,
            finding_count: 0,
            error: Some(
                "failed with ghp_ensSecret111 github_pat_ensPat222 https://user:ensPass333@host/repo SMTP_PASSWORD=ensSmtp444 X-Coranto-Csrf: ensCsrf555 Authorization: Bearer ensBearer666".to_owned(),
            ),
        }],
        clusters: Vec::new(),
        consensus_count: 0,
        disagreement_count: 0,
        single_provider_count: 1,
        low_signal_noise_count: 0,
        raw_finding_count: 1,
        diff_truncation: None,
    };
    let cluster = EnsembleClusterDto {
        cluster_id: "cl-1".to_owned(),
        file_path: "src/lib.rs".to_owned(),
        hunk_index: 0,
        start_line: 10,
        end_line: 12,
        kind: EnsembleClusterKind::SingleProvider,
        category: EnsembleFindingCategory::Correctness,
        severity: EnsembleFindingSeverity::High,
        dominant_stance: Some(EnsembleStance::Defect),
        agreeing_providers: vec!["codex".to_owned()],
        opposing_stances: Vec::new(),
        attributions: Vec::new(),
        findings: Vec::new(),
        priority_rank: 1,
        confidence_bps: 8000,
        is_low_signal_noise: false,
        adjudication_summary: "leaked Bearer clusterTok777 and ghp_clusterGh888".to_owned(),
        adjudicator: "heuristic".to_owned(),
    };
    result.clusters = vec![cluster];

    let decision = EnsembleClusterDecisionPayload {
        run_id: "ens-redact-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v1".to_owned(),
        cluster_id: "cl-1".to_owned(),
        file_path: "src/lib.rs".to_owned(),
        start_line: 10,
        end_line: 12,
        note: Some(
            "note with https://bot:decisionPw999@example.org and X-Coranto-Csrf: decCsrf000"
                .to_owned(),
        ),
    };

    let mut tx = db.begin_immediate().await.expect("begin tx");
    record_ensemble_audit_tx(&mut tx, 1001, "ensemble", &result)
        .await
        .expect("record audit");
    record_ensemble_adoption_tx(&mut tx, 1002, "human", &decision)
        .await
        .expect("record adopt");
    record_ensemble_return_tx(&mut tx, 1003, "human", &decision)
        .await
        .expect("record return");
    tx.commit().await.expect("commit");

    let logs = db.list_audit_logs().await.expect("list logs");
    let combined: String = logs
        .iter()
        .map(|l| l.payload_json.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for secret in [
        "ensSecret111",
        "ensPat222",
        "ensPass333",
        "ensSmtp444",
        "ensCsrf555",
        "ensBearer666",
        "clusterTok777",
        "clusterGh888",
        "decisionPw999",
        "decCsrf000",
    ] {
        assert!(
            !combined.contains(secret),
            "secret `{secret}` leaked in ensemble audit_log: {combined}"
        );
    }
    for row in &logs {
        assert_eq!(
            row.payload_sha256,
            coranto_db::sha256_hex(&row.payload_json)
        );
    }
}

#[test]
fn diff_budget_truncates_cleanly_at_file_hunk_and_utf8_boundaries() {
    use coranto_ensemble::{prepare_bounded_ensemble_diff, MAX_DIFF_PROMPT_BYTES};

    let small = "diff --git a/a.rs b/a.rs\n@@ -1,1 +1,1 @@\n+fn ok() {}\n";
    let unbounded = prepare_bounded_ensemble_diff(small, MAX_DIFF_PROMPT_BYTES);
    assert!(!unbounded.truncation.truncated);
    assert_eq!(unbounded.truncation.included_bytes as usize, small.len());
    assert_eq!(unbounded.truncation.total_bytes as usize, small.len());
    assert_eq!(unbounded.truncation.omitted_file_count, 0);
    assert!(unbounded.prompt_disclosure().is_none());

    // Build a multi-file diff with multibyte UTF-8 text exceeding the byte cap.
    let file_a = format!(
        "diff --git a/src/alpha.rs b/src/alpha.rs\n@@ -1,1 +1,1 @@\n+let a = \"{}\";\n",
        "中".repeat(60)
    );
    let file_b = format!(
        "diff --git a/src/beta.rs b/src/beta.rs\n@@ -1,1 +1,1 @@\n+let b = \"{}\";\n@@ -10,1 +10,1 @@\n+let b2 = \"{}\";\n",
        "b".repeat(40),
        "c".repeat(200)
    );
    let file_c = "diff --git a/src/gamma.rs b/src/gamma.rs\n@@ -1,1 +1,1 @@\n+fn gamma() {}\n";
    let full = format!("{file_a}{file_b}{file_c}");

    let budget = file_a.len() + 100;
    let bounded = prepare_bounded_ensemble_diff(&full, budget);
    assert!(bounded.truncation.truncated);
    assert!(bounded.truncation.included_bytes <= budget as u64);
    assert_eq!(bounded.truncation.total_bytes, full.len() as u64);
    assert!(bounded.included_diff.contains("src/alpha.rs"));
    // Beta and gamma must both be disclosed as omitted / partially omitted.
    assert!(bounded
        .truncation
        .omitted_files
        .contains(&"src/beta.rs".to_owned()));
    assert!(bounded
        .truncation
        .omitted_files
        .contains(&"src/gamma.rs".to_owned()));
    assert_eq!(bounded.truncation.omitted_file_count, 2);
    // Clean hunk boundary: partial second hunk body of beta must not leak in.
    assert!(!bounded.included_diff.contains("let b2 ="));
    let disclosure = bounded.prompt_disclosure().expect("disclosure banner");
    assert!(disclosure.contains("PARTIAL DIFF"));
    assert!(disclosure.contains("src/beta.rs"));
    assert!(disclosure.contains("src/gamma.rs"));
    assert!(disclosure.contains("Do NOT claim full-diff coverage"));
}

#[tokio::test]
async fn coordinator_records_diff_truncation_metadata_on_result_and_audit() {
    use coranto_ensemble::MAX_DIFF_PROMPT_BYTES;

    let large_diff = format!(
        "diff --git a/src/first.rs b/src/first.rs\n@@ -1,1 +1,1 @@\n+{}\n\
         diff --git a/src/second.rs b/src/second.rs\n@@ -1,1 +1,1 @@\n+{}\n",
        "a".repeat(MAX_DIFF_PROMPT_BYTES / 2),
        "b".repeat(MAX_DIFF_PROMPT_BYTES),
    );
    let req = EnsembleReviewRequest {
        run_id: "ens-trunc-1".to_owned(),
        item_id: "item-trunc".to_owned(),
        revision: "v1".to_owned(),
        diff_text: large_diff.clone(),
    };
    let coord = EnsembleCoordinator::new(Vec::new(), Duration::from_secs(5));
    let res = coord.run(&req, CancellationToken::new()).await;
    let trunc = res.diff_truncation.expect("diff_truncation populated");
    assert!(trunc.truncated);
    assert_eq!(trunc.total_bytes, large_diff.len() as u64);
    assert!(trunc.included_bytes < trunc.total_bytes);
    assert_eq!(trunc.omitted_file_count, 1);
    assert_eq!(trunc.omitted_files, vec!["src/second.rs".to_owned()]);
}
