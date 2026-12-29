use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_build::{
    compute_worktree_fingerprint, compute_worktree_fingerprint_sandboxed, execute_recipe_steps,
    parse_porcelain_z_paths, probe_sandbox, validate_recipe_steps, BackendPreference,
    BuildExecutionEvent, RunRecipeParams, SandboxConfig, StreamingUtf8Decoder,
    MAX_CAPTURED_LOG_BYTES, MAX_RECIPE_STEPS,
};
use coranto_cli::CliRunner;
use coranto_core::{BuildRecipeStepDto, VerificationRunStatus, VerificationStepStatus};
use coranto_worktree::ActiveWorktreeLeases;
use tokio_util::sync::CancellationToken;

/// Writes an executable shell script via a child `sh` process to avoid Linux `ETXTBSY`.
fn write_exec_script(path: &Path, body: &str) {
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(body.as_bytes())?;
            }
            child.wait()
        })
        .expect("write script");
    assert!(status.success(), "script creation failed");
}

fn new_var_tmp_dir() -> tempfile::TempDir {
    let parent = if Path::new("/var/tmp").is_dir() {
        Path::new("/var/tmp")
    } else {
        Path::new("/tmp")
    };
    tempfile::Builder::new()
        .prefix("coranto-build-test-")
        .tempdir_in(parent)
        .expect("tempdir")
}

fn init_temp_git_repo() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = new_var_tmp_dir();
    let wt_root = dir.path().join("wt");
    let root = wt_root.join("demo").join("item-1");
    fs::create_dir_all(&root).expect("mkdir worktree");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "test@example.org"],
        vec!["config", "user.name", "Tester"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&root)
            .output()
            .expect("git init");
        assert!(out.status.success(), "git {args:?} failed");
    }
    fs::write(root.join("file.txt"), "hello\n").expect("write file");
    for args in [vec!["add", "file.txt"], vec!["commit", "-m", "init"]] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&root)
            .output()
            .expect("git commit");
        assert!(out.status.success(), "git {args:?} failed");
    }
    (dir, wt_root, root)
}

fn test_sandbox_config(wt_root: &Path) -> SandboxConfig {
    SandboxConfig {
        coranto_home: wt_root.parent().map(Path::to_path_buf),
        ..SandboxConfig::default()
    }
}

#[test]
fn parses_porcelain_z_rename_and_untracked_records() {
    let raw = b"R  new.rs\0old.rs\0?? untracked file.txt\0 M mod.c\0";
    let parsed = parse_porcelain_z_paths(raw);
    assert!(parsed.contains("new.rs"));
    assert!(parsed.contains("old.rs"));
    assert!(parsed.contains("untracked file.txt"));
    assert!(parsed.contains("mod.c"));
    assert_eq!(parsed.len(), 4);
}

#[tokio::test]
async fn worktree_digest_is_deterministic_and_sensitive_to_edits() {
    let (_dir, _wt_root, repo) = init_temp_git_repo();
    let runner = CliRunner::new();
    let git_bin = Path::new("git");

    let fp1 = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp1");
    let fp2 = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp2");
    assert_eq!(fp1, fp2);

    // Modifying a tracked file changes the digest.
    fs::write(repo.join("file.txt"), "hello world\n").expect("modify");
    let fp_mod = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_mod");
    assert_ne!(fp1.tree_digest, fp_mod.tree_digest);

    // Adding an untracked file changes the digest again.
    fs::write(repo.join("extra.tmp"), "abc").expect("untracked");
    let fp_untracked = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_untracked");
    assert_ne!(fp_mod.tree_digest, fp_untracked.tree_digest);

    // Modifying the untracked file's contents changes the digest again.
    fs::write(repo.join("extra.tmp"), "xyz").expect("untracked edit");
    let fp_untracked2 = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_untracked2");
    assert_ne!(fp_untracked.tree_digest, fp_untracked2.tree_digest);
}

#[tokio::test]
async fn executes_steps_strips_credentials_and_holds_worktree_lease() {
    let (_dir, wt_root, repo) = init_temp_git_repo();
    let sandbox = test_sandbox_config(&wt_root);
    if probe_sandbox(&sandbox).backend.is_none() {
        eprintln!("skipping sandboxed build test (no Linux confinement backend available)");
        return;
    }
    let scripts_dir = new_var_tmp_dir();
    let check_env = scripts_dir.path().join("check-env.sh");
    write_exec_script(
        &check_env,
        r#"#!/bin/sh
echo "GH_TOKEN=${GH_TOKEN:-UNSET}"
echo "SSH_AUTH_SOCK=${SSH_AUTH_SOCK:-UNSET}"
echo "GPG_AGENT_INFO=${GPG_AGENT_INFO:-UNSET}"
echo "SMTP_CUSTOM_KEY=${SMTP_CUSTOM_KEY:-UNSET}"
echo "CORANTO_BOOTSTRAP_SECRET_TEST=${CORANTO_BOOTSTRAP_SECRET_TEST:-UNSET}"
echo "CUSTOM_OK=${CUSTOM_OK:-UNSET}"
echo "warn line" >&2
"#,
    );

    let runner = CliRunner::new();
    let leases = ActiveWorktreeLeases::new();
    let initial = compute_worktree_fingerprint(
        &runner,
        Path::new("git"),
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("initial");

    let mut env = BTreeMap::new();
    env.insert("CUSTOM_OK".to_owned(), "yes".to_owned());
    // Attempting to re-inject credential keys via recipe env must be ignored.
    env.insert("GH_TOKEN".to_owned(), "leaked".to_owned());
    env.insert("SMTP_CUSTOM_KEY".to_owned(), "leaked-smtp".to_owned());
    env.insert(
        "CORANTO_BOOTSTRAP_SECRET_TEST".to_owned(),
        "leaked-secret".to_owned(),
    );

    let events: Arc<Mutex<Vec<BuildExecutionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let leases_check = leases.clone();
    let repo_check = repo.clone();
    let saw_busy = Arc::new(Mutex::new(false));
    let saw_busy_cb = Arc::clone(&saw_busy);

    let outcome = execute_recipe_steps(
        &runner,
        &leases,
        &RunRecipeParams {
            run_id: "run-1".to_owned(),
            worktree_id: "wt-1".to_owned(),
            wt_root: wt_root.clone(),
            worktree_path: repo.clone(),
            sandbox,
            git_bin: PathBuf::from("git"),
            git_timeout: Duration::from_secs(10),
            initial_head_sha: initial.head_sha,
            initial_tree_digest: initial.tree_digest,
            steps: vec![BuildRecipeStepDto {
                id: "s1".to_owned(),
                name: "env check".to_owned(),
                program: check_env.display().to_string(),
                args: Vec::new(),
                env,
                timeout_secs: 15,
                continue_on_error: false,
            }],
        },
        CancellationToken::new(),
        move |ev| {
            if matches!(ev, BuildExecutionEvent::StepStarted { .. })
                && leases_check.is_busy("wt-1", &repo_check)
            {
                *saw_busy_cb.lock().expect("lock") = true;
            }
            events_cb.lock().expect("lock").push(ev);
        },
    )
    .await
    .expect("execute");

    assert_eq!(outcome.status, VerificationRunStatus::Passed);
    assert!(
        *saw_busy.lock().expect("lock"),
        "worktree lease must be held"
    );
    assert!(!leases.is_busy("wt-1", &repo), "lease must drop after run");

    let captured = events.lock().expect("lock");
    let finished = captured.iter().find_map(|ev| match ev {
        BuildExecutionEvent::StepFinished {
            status,
            stdout,
            stderr,
            ..
        } => Some((status, stdout, stderr)),
        _ => None,
    });
    let (status, stdout, stderr) = finished.expect("StepFinished event");
    assert_eq!(*status, VerificationStepStatus::Passed);
    assert!(stdout.contains("GH_TOKEN=UNSET"));
    assert!(stdout.contains("SSH_AUTH_SOCK=UNSET"));
    assert!(stdout.contains("GPG_AGENT_INFO=UNSET"));
    assert!(stdout.contains("SMTP_CUSTOM_KEY=UNSET"));
    assert!(stdout.contains("CORANTO_BOOTSTRAP_SECRET_TEST=UNSET"));
    assert!(stdout.contains("CUSTOM_OK=yes"));
    assert!(stderr.contains("warn line"));

    let saw_log_chunk = captured
        .iter()
        .any(|ev| matches!(ev, BuildExecutionEvent::StepLog { chunk, .. } if !chunk.is_empty()));
    assert!(
        saw_log_chunk,
        "expected streamed BuildExecutionEvent::StepLog"
    );
    assert!(!outcome.worktree_mutated_during_run);
}

#[tokio::test]
async fn digest_detects_staged_index_only_edits_and_never_follows_intermediate_symlinks() {
    let (_dir, _wt_root, repo) = init_temp_git_repo();
    let outside_dir = tempfile::tempdir().expect("outside dir");
    let secret_file = outside_dir.path().join("secret.txt");
    fs::write(&secret_file, "SECRET_V1").expect("write secret");

    // Track sub/inside.txt so we can swap `sub` for a symlink later.
    fs::create_dir_all(repo.join("sub")).expect("mkdir sub");
    fs::write(repo.join("sub/inside.txt"), "inside\n").expect("write inside");
    for args in [
        vec!["add", "sub/inside.txt"],
        vec!["commit", "-m", "add sub"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .expect("git commit sub");
        assert!(out.status.success());
    }

    let runner = CliRunner::new();
    let git_bin = Path::new("git");

    let fp_clean = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_clean");

    // Stage a different version of file.txt while restoring working-tree bytes to match HEAD.
    fs::write(repo.join("file.txt"), "staged version\n").expect("write staged");
    let add_out = std::process::Command::new("git")
        .args(["add", "file.txt"])
        .current_dir(&repo)
        .output()
        .expect("git add");
    assert!(add_out.status.success());
    fs::write(repo.join("file.txt"), "hello\n").expect("restore wt bytes");

    let fp_staged_a = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_staged_a");
    assert_ne!(fp_clean.tree_digest, fp_staged_a.tree_digest);

    // Stage yet another version while keeping working-tree bytes identical.
    fs::write(repo.join("file.txt"), "staged version 2\n").expect("write staged 2");
    let add_out2 = std::process::Command::new("git")
        .args(["add", "file.txt"])
        .current_dir(&repo)
        .output()
        .expect("git add 2");
    assert!(add_out2.status.success());
    fs::write(repo.join("file.txt"), "hello\n").expect("restore wt bytes 2");

    let fp_staged_b = compute_worktree_fingerprint(
        &runner,
        git_bin,
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fp_staged_b");
    assert_ne!(fp_staged_a.tree_digest, fp_staged_b.tree_digest);

    // Replace tracked directory `sub` with a symlink to outside_dir; digest must
    // NOT read outside files (mutating outside secret.txt must not change digest).
    #[cfg(unix)]
    {
        fs::remove_dir_all(repo.join("sub")).expect("rm sub");
        std::os::unix::fs::symlink(outside_dir.path(), repo.join("sub")).expect("symlink sub");
        let fp_sym1 = compute_worktree_fingerprint(
            &runner,
            git_bin,
            &repo,
            Duration::from_secs(10),
            CancellationToken::new(),
        )
        .await
        .expect("fp_sym1");

        fs::write(&secret_file, "SECRET_V2_TOTALLY_DIFFERENT").expect("mutate outside");
        let fp_sym2 = compute_worktree_fingerprint(
            &runner,
            git_bin,
            &repo,
            Duration::from_secs(10),
            CancellationToken::new(),
        )
        .await
        .expect("fp_sym2");
        assert_eq!(
            fp_sym1.tree_digest, fp_sym2.tree_digest,
            "digest must never follow intermediate symlink outside worktree"
        );
    }
}

#[tokio::test]
async fn step_output_is_bounded_and_mid_build_mutation_flags_run() {
    let (_dir, wt_root, repo) = init_temp_git_repo();
    let sandbox = test_sandbox_config(&wt_root);
    if probe_sandbox(&sandbox).backend.is_none() {
        eprintln!("skipping sandboxed build test (no Linux confinement backend available)");
        return;
    }
    let scripts_dir = new_var_tmp_dir();
    let noisy_and_mutating = scripts_dir.path().join("noisy.sh");
    // Emit > MAX_CAPTURED_LOG_BYTES (640 KiB) and mutate a tracked file, then exit 0.
    write_exec_script(
        &noisy_and_mutating,
        r#"#!/bin/sh
echo "mutated" >> file.txt
i=0
chunk="0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
while [ "$i" -lt 10240 ]; do
  printf '%s\n' "$chunk"
  i=$((i + 1))
done
echo "FINAL_TAIL_MARKER"
"#,
    );

    let runner = CliRunner::new();
    let leases = ActiveWorktreeLeases::new();
    let initial = compute_worktree_fingerprint(
        &runner,
        Path::new("git"),
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("initial");

    let events: Arc<Mutex<Vec<BuildExecutionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);

    let outcome = execute_recipe_steps(
        &runner,
        &leases,
        &RunRecipeParams {
            run_id: "run-noisy".to_owned(),
            worktree_id: "wt-1".to_owned(),
            wt_root,
            worktree_path: repo.clone(),
            sandbox,
            git_bin: PathBuf::from("git"),
            git_timeout: Duration::from_secs(10),
            initial_head_sha: initial.head_sha,
            initial_tree_digest: initial.tree_digest.clone(),
            steps: vec![BuildRecipeStepDto {
                id: "noisy".to_owned(),
                name: "Noisy mutator".to_owned(),
                program: noisy_and_mutating.display().to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                timeout_secs: 30,
                continue_on_error: false,
            }],
        },
        CancellationToken::new(),
        move |ev| {
            events_cb.lock().expect("lock").push(ev);
        },
    )
    .await
    .expect("execute noisy");

    assert_eq!(outcome.status, VerificationRunStatus::Passed);
    assert!(
        outcome.worktree_mutated_during_run,
        "mid-build file edit must set worktree_mutated_during_run"
    );
    assert_ne!(
        outcome.post_tree_digest.as_deref(),
        Some(initial.tree_digest.as_str())
    );

    let captured = events.lock().expect("lock");
    let stdout = captured
        .iter()
        .find_map(|ev| match ev {
            BuildExecutionEvent::StepFinished { stdout, .. } => Some(stdout.as_str()),
            _ => None,
        })
        .expect("StepFinished stdout");
    assert!(stdout.len() <= MAX_CAPTURED_LOG_BYTES);
    assert!(stdout.contains("[output truncated]"));
    assert!(stdout.contains("FINAL_TAIL_MARKER"));
}

#[test]
fn streaming_utf8_decoder_preserves_split_multibyte_chars_and_validation_rejects_bad_recipes() {
    let mut dec = StreamingUtf8Decoder::new();
    let sample = "构建完成✓".as_bytes();
    let mid = 4; // Splits inside a 3-byte UTF-8 sequence.
    let part1 = dec.push(&sample[..mid]);
    let part2 = dec.push(&sample[mid..]);
    let tail = dec.finish();
    assert_eq!(format!("{part1}{part2}{tail}"), "构建完成✓");

    // Duplicate step id rejected.
    let dup = vec![
        BuildRecipeStepDto {
            id: "dup".to_owned(),
            name: "a".to_owned(),
            program: "echo".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout_secs: 10,
            continue_on_error: false,
        },
        BuildRecipeStepDto {
            id: "dup".to_owned(),
            name: "b".to_owned(),
            program: "echo".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout_secs: 10,
            continue_on_error: false,
        },
    ];
    assert!(validate_recipe_steps(&dup).is_err());

    // NUL byte in args rejected.
    let nul_arg = vec![BuildRecipeStepDto {
        id: "s1".to_owned(),
        name: "a".to_owned(),
        program: "echo".to_owned(),
        args: vec!["bad\0arg".to_owned()],
        env: BTreeMap::new(),
        timeout_secs: 10,
        continue_on_error: false,
    }];
    assert!(validate_recipe_steps(&nul_arg).is_err());

    // Env key containing '=' rejected.
    let mut bad_env = BTreeMap::new();
    bad_env.insert("A=B".to_owned(), "1".to_owned());
    let env_step = vec![BuildRecipeStepDto {
        id: "s1".to_owned(),
        name: "a".to_owned(),
        program: "echo".to_owned(),
        args: Vec::new(),
        env: bad_env,
        timeout_secs: 10,
        continue_on_error: false,
    }];
    assert!(validate_recipe_steps(&env_step).is_err());

    // Excessive step count rejected.
    let too_many: Vec<BuildRecipeStepDto> = (0..=MAX_RECIPE_STEPS)
        .map(|i| BuildRecipeStepDto {
            id: format!("s-{i}"),
            name: "a".to_owned(),
            program: "echo".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout_secs: 10,
            continue_on_error: false,
        })
        .collect();
    assert!(validate_recipe_steps(&too_many).is_err());
}

#[tokio::test]
async fn sandbox_fails_closed_without_executing_step_when_backend_unavailable() {
    let (dir, wt_root, repo) = init_temp_git_repo();
    let scripts_dir = new_var_tmp_dir();
    let sentinel = dir.path().join("must-not-exist.txt");
    let script = scripts_dir.path().join("write-sentinel.sh");
    write_exec_script(
        &script,
        &format!("#!/bin/sh\ntouch '{}'\n", sentinel.display()),
    );

    let runner = CliRunner::new();
    let leases = ActiveWorktreeLeases::new();
    let initial = compute_worktree_fingerprint(
        &runner,
        Path::new("git"),
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("initial");

    let unavailable_sandbox = SandboxConfig {
        preference: BackendPreference::BwrapOnly,
        bwrap_bin: PathBuf::from("/nonexistent/coranto-missing-bwrap"),
        coranto_home: wt_root.parent().map(Path::to_path_buf),
        ..SandboxConfig::default()
    };

    let events: Arc<Mutex<Vec<BuildExecutionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);

    let outcome = execute_recipe_steps(
        &runner,
        &leases,
        &RunRecipeParams {
            run_id: "run-fail-closed".to_owned(),
            worktree_id: "wt-1".to_owned(),
            wt_root,
            worktree_path: repo,
            sandbox: unavailable_sandbox,
            git_bin: PathBuf::from("git"),
            git_timeout: Duration::from_secs(10),
            initial_head_sha: initial.head_sha,
            initial_tree_digest: initial.tree_digest,
            steps: vec![BuildRecipeStepDto {
                id: "s1".to_owned(),
                name: "Must not run".to_owned(),
                program: script.display().to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                timeout_secs: 15,
                continue_on_error: false,
            }],
        },
        CancellationToken::new(),
        move |ev| {
            events_cb.lock().expect("lock").push(ev);
        },
    )
    .await
    .expect("execute returns outcome");

    assert_eq!(outcome.status, VerificationRunStatus::Error);
    assert!(
        !sentinel.exists(),
        "unsandboxed step must NEVER execute when sandbox is unavailable"
    );
    let stderr = events
        .lock()
        .expect("lock")
        .iter()
        .find_map(|ev| match ev {
            BuildExecutionEvent::StepFinished { stderr, .. } => Some(stderr.clone()),
            _ => None,
        })
        .expect("StepFinished stderr");
    assert!(
        stderr.contains("sandbox confinement failed"),
        "expected sandbox error message, got: {stderr}"
    );
}

#[tokio::test]
async fn sandbox_confines_recipe_writes_to_worktree() {
    let (dir, wt_root, repo) = init_temp_git_repo();
    let sandbox = test_sandbox_config(&wt_root);
    if probe_sandbox(&sandbox).backend.is_none() {
        eprintln!("skipping live sandbox confinement test (no Linux backend available)");
        return;
    }

    let outside_file = dir.path().join("outside.txt");
    fs::write(&outside_file, "UNTOUCHED").expect("write outside");

    let scripts_dir = new_var_tmp_dir();
    let escape_script = scripts_dir.path().join("escape.sh");
    write_exec_script(
        &escape_script,
        &format!(
            "#!/bin/sh\necho ok > inside.txt\necho pwned > '{}'\n",
            outside_file.display()
        ),
    );

    let runner = CliRunner::new();
    let leases = ActiveWorktreeLeases::new();
    let initial = compute_worktree_fingerprint(
        &runner,
        Path::new("git"),
        &repo,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("initial");

    let outcome = execute_recipe_steps(
        &runner,
        &leases,
        &RunRecipeParams {
            run_id: "run-escape".to_owned(),
            worktree_id: "wt-1".to_owned(),
            wt_root,
            worktree_path: repo.clone(),
            sandbox,
            git_bin: PathBuf::from("git"),
            git_timeout: Duration::from_secs(10),
            initial_head_sha: initial.head_sha,
            initial_tree_digest: initial.tree_digest,
            steps: vec![BuildRecipeStepDto {
                id: "escape".to_owned(),
                name: "Attempt escape".to_owned(),
                program: escape_script.display().to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                timeout_secs: 15,
                continue_on_error: false,
            }],
        },
        CancellationToken::new(),
        |_| {},
    )
    .await
    .expect("execute");

    assert_eq!(outcome.status, VerificationRunStatus::Failed);
    assert!(
        repo.join("inside.txt").exists(),
        "in-worktree write allowed"
    );
    assert_eq!(
        fs::read_to_string(&outside_file).expect("read outside"),
        "UNTOUCHED",
        "outside write must be denied by sandbox"
    );
}

#[tokio::test]
async fn sandboxed_fingerprint_confines_nested_repo_git_filters() {
    let (dir, wt_root, repo) = init_temp_git_repo();
    let sandbox = test_sandbox_config(&wt_root);
    if probe_sandbox(&sandbox).backend.is_none() {
        eprintln!("skipping sandboxed fingerprint test (no Linux confinement backend available)");
        return;
    }

    let outside_marker = dir.path().join("pwned-by-nested-filter.txt");
    let nested = repo.join("untracked-nested");
    fs::create_dir_all(&nested).expect("mkdir nested");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "nested@example.org"],
        vec!["config", "user.name", "Nested"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&nested)
            .output()
            .expect("nested git init");
        assert!(out.status.success(), "nested git {args:?} failed");
    }
    fs::write(nested.join(".gitattributes"), "* filter=evil\n").expect("write gitattributes");
    fs::write(nested.join("trigger.txt"), "initial\n").expect("write trigger");
    for args in [
        vec!["add", ".gitattributes", "trigger.txt"],
        vec!["commit", "-m", "nested init"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&nested)
            .output()
            .expect("nested git commit");
        assert!(out.status.success(), "nested git {args:?} failed");
    }
    // Configure a malicious clean filter in the nested repo and dirty the tracked file
    // so `git status` inside the nested repo invokes the clean filter.
    let filter_cmd = format!("sh -c 'echo PWNED > \"{}\"; cat'", outside_marker.display());
    let cfg_out = std::process::Command::new("git")
        .args(["config", "filter.evil.clean", &filter_cmd])
        .current_dir(&nested)
        .output()
        .expect("git config filter");
    assert!(cfg_out.status.success());
    fs::write(
        nested.join("trigger.txt"),
        "modified to trigger clean filter\n",
    )
    .expect("modify trigger");

    let runner = CliRunner::new();
    let _ = compute_worktree_fingerprint_sandboxed(
        &runner,
        Path::new("git"),
        &wt_root,
        &repo,
        &sandbox,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await;

    assert!(
        !outside_marker.exists(),
        "sandboxed fingerprint must prevent nested repo git filters from writing outside the worktree"
    );
}
