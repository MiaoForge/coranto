use super::*;
use crate::config::DaemonConfig;
use axum::http::Method;
use tower::ServiceExt;

#[test]
fn derive_state_dir_handles_custom_relative_memory_and_system_roots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let custom_state = dir.path().join("custom-state");
    std::fs::create_dir_all(&custom_state).expect("mkdir custom state");
    let canon = std::fs::canonicalize(&custom_state).expect("canon");

    assert_eq!(
        derive_state_dir(&custom_state.join("coranto.db")),
        Some(canon)
    );
    assert_eq!(derive_state_dir(std::path::Path::new(":memory:")), None);
    assert_eq!(derive_state_dir(std::path::Path::new("/coranto.db")), None);
    assert_eq!(
        derive_state_dir(std::path::Path::new("/tmp/coranto.db")),
        None
    );
    if std::path::Path::new("/var/tmp").is_dir() {
        assert_eq!(
            derive_state_dir(std::path::Path::new("/var/tmp/coranto.db")),
            None
        );
    }
}

#[tokio::test]
async fn start_server_propagates_custom_db_state_dir_to_sandbox_and_default_ensemble() {
    let dir = tempfile::tempdir().expect("tempdir");
    let custom_state = dir.path().join("custom-state");
    let independent_wt = dir.path().join("independent-wt");
    std::fs::create_dir_all(&independent_wt).expect("mkdir wt");
    let db_path = custom_state.join("coranto.db");

    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path),
        worktree_root: Some(independent_wt),
        ..DaemonConfig::default()
    };

    let handle = start_server(config).await.expect("start server");
    assert!(
        handle.agent_coordinator().transport_factory().is_some(),
        "default daemon must wire sandboxed local ACP transport factory"
    );
    let expected_state_dir = std::fs::canonicalize(&custom_state).expect("canon state");
    assert_eq!(
        handle.sandbox_config().coranto_home.as_deref(),
        Some(expected_state_dir.as_path())
    );

    let providers = crate::ensemble_acp::build_default_acp_providers(
        handle.db().clone(),
        handle.worktrees().root().to_path_buf(),
        handle.worktrees().leases().clone(),
        handle.sandbox_config().clone(),
        None,
        handle.agent_coordinator().mcp_bridge(),
        Arc::new(crate::ensemble_acp::EnsembleMcpRegistry::new()),
    );
    assert_eq!(providers.len(), 4);
    for provider in &providers {
        assert_eq!(
            provider.sandbox_config().coranto_home.as_deref(),
            Some(expected_state_dir.as_path())
        );
    }

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn duplicate_startup_cannot_reconcile_active_daemons_running_jobs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.db");

    let handle1 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path.clone()),
        ..DaemonConfig::default()
    })
    .await
    .expect("start primary daemon");

    // Seed an active running build and an active running ensemble run on the live daemon.
    let mut tx = handle1.db().begin_immediate().await.expect("begin tx");
    sqlx::query(
        "INSERT INTO repositories (id, slug, display_name, protocol, created_at, updated_at) \
         VALUES ('repo-lock', 'o/r', 'o/r', 'github_pr', 100, 100)",
    )
    .execute(&mut *tx)
    .await
    .expect("insert repo");
    sqlx::query(
        "INSERT INTO items (id, repo_id, protocol, external_id, title, author_name, status, role, triage_state, latest_revision, created_at, updated_at) \
         VALUES ('item-lock', 'repo-lock', 'github_pr', 'pr#1', 'Lock test', 'Alice', 'open', 'to_review', 'inbox', 'rev1', 100, 100)",
    )
    .execute(&mut *tx)
    .await
    .expect("insert item");
    sqlx::query(
        "INSERT INTO verification_runs \
         (id, item_id, repo_id, recipe_name, worktree_path, revision, git_head_sha, worktree_tree_digest, status, source, started_at) \
         VALUES ('run-live', 'item-lock', 'repo-lock', 'check', '/tmp/wt', 'rev1', 'abc123', 'digest1', 'running', 'daemon_recipe_runner', 100)",
    )
    .execute(&mut *tx)
    .await
    .expect("insert build run");
    sqlx::query(
        "INSERT INTO ensemble_runs (id, item_id, revision, status, providers_json, created_at) \
         VALUES ('ens-live', 'item-lock', 'rev1', 'running', '[\"codex\"]', 100)",
    )
    .execute(&mut *tx)
    .await
    .expect("insert ensemble run");
    tx.commit().await.expect("commit seed");

    // Duplicate startup on the same occupied address fails at bind before touching DB.
    let same_addr_err = start_server(DaemonConfig {
        bind_addr: handle1.addr(),
        db_path: Some(db_path.clone()),
        ..DaemonConfig::default()
    })
    .await
    .err()
    .expect("same-address duplicate startup must fail");
    assert!(matches!(same_addr_err, DaemonError::Bind { .. }));

    // Duplicate startup on a different port targeting the same DB fails on exclusive lock.
    let diff_addr_err = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path.clone()),
        ..DaemonConfig::default()
    })
    .await
    .err()
    .expect("same-db duplicate startup must fail");
    assert!(matches!(diff_addr_err, DaemonError::InvalidConfig(_)));

    // Both active runs remain `running` untouched.
    let build_status: String =
        sqlx::query_scalar("SELECT status FROM verification_runs WHERE id = 'run-live'")
            .fetch_one(handle1.db().pool())
            .await
            .expect("query build status");
    let ens_status: String =
        sqlx::query_scalar("SELECT status FROM ensemble_runs WHERE id = 'ens-live'")
            .fetch_one(handle1.db().pool())
            .await
            .expect("query ensemble status");
    assert_eq!(build_status, "running");
    assert_eq!(ens_status, "running");

    // After shutting down the primary daemon, a restarted daemon acquires ownership and reconciles both.
    handle1.shutdown().await.expect("shutdown primary");
    let handle2 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path),
        ..DaemonConfig::default()
    })
    .await
    .expect("start restarted daemon");

    let build_after: String =
        sqlx::query_scalar("SELECT status FROM verification_runs WHERE id = 'run-live'")
            .fetch_one(handle2.db().pool())
            .await
            .expect("query build after restart");
    let ens_after: String =
        sqlx::query_scalar("SELECT status FROM ensemble_runs WHERE id = 'ens-live'")
            .fetch_one(handle2.db().pool())
            .await
            .expect("query ensemble after restart");
    assert_eq!(build_after, "error");
    assert_eq!(ens_after, "failed");

    handle2.shutdown().await.expect("shutdown restarted");
}

#[test]
fn spa_navigation_allows_app_routes_with_dots_and_rejects_missing_assets() {
    assert!(is_spa_navigation_request(&Method::GET, "/", true));
    assert!(is_spa_navigation_request(
        &Method::GET,
        "/settings/translation",
        true
    ));
    assert!(is_spa_navigation_request(&Method::GET, "/workbench", true));
    assert!(is_spa_navigation_request(
        &Method::GET,
        "/items/ml%3Afoo.bar/diff",
        true
    ));
    assert!(is_spa_navigation_request(
        &Method::GET,
        "/items/gh%3Aowner%2Frepo.rs%2342",
        true
    ));
    assert!(!is_spa_navigation_request(
        &Method::GET,
        "/assets/index.js",
        true
    ));
    assert!(!is_spa_navigation_request(
        &Method::GET,
        "/items/item-1",
        false
    ));
    assert!(!is_spa_navigation_request(
        &Method::POST,
        "/items/item-1",
        true
    ));
}

#[tokio::test]
async fn router_auth_middleware_protects_bare_handlers_without_handler_checks() {
    async fn bare_get() -> &'static str {
        "read-ok"
    }
    async fn bare_post() -> &'static str {
        "write-ok"
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let (handle, state) = start_server_inner(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("auth-mw.db")),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let (session_id, info) = state
        .http
        .sessions
        .create(Duration::from_secs(300))
        .expect("create session");
    let cookie = format_session_cookie(&session_id);
    let host = handle.addr().to_string();
    let origin = format!("http://{host}");

    let router = Router::new()
        .route("/bare", get(bare_get).post(bare_post))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            session_or_mutation_auth_middleware,
        ))
        .with_state(state);

    // GET without session -> 401.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    // GET with valid session -> 200.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .header(axum::http::header::COOKIE, &cookie)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::OK
    );

    // POST with valid session but missing Origin -> 403.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .header(axum::http::header::COOKIE, &cookie)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // POST with valid session + Origin but missing CSRF -> 403.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .header(axum::http::header::ORIGIN, &origin)
        .header(axum::http::header::COOKIE, &cookie)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // POST with valid session + Origin + wrong CSRF -> 403.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .header(axum::http::header::ORIGIN, &origin)
        .header(axum::http::header::COOKIE, &cookie)
        .header(crate::session::CSRF_HEADER_NAME, "wrong")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // POST with valid session + Origin + matching CSRF -> 200.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/bare")
        .header(axum::http::header::HOST, &host)
        .header(axum::http::header::ORIGIN, &origin)
        .header(axum::http::header::COOKIE, &cookie)
        .header(crate::session::CSRF_HEADER_NAME, &info.csrf_token)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(router.oneshot(req).await.unwrap().status(), StatusCode::OK);

    handle.shutdown().await.expect("shutdown");
}
