use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_cli::{CliError, CliSpec};
use coranto_core::{
    DiscoveredMailingListDto, DiscoveredMailingListsResponse, GithubAuthAccountDto,
    GithubAuthStatusResponse, GithubRepoSearchItemDto, GithubRepoSearchResponse,
    InspectLocalRepoRequest, InspectLocalRepoResponse, LocalGitRemoteDto, ProtocolKind,
    SubscriptionKind, SwitchGithubAccountRequest,
};
use coranto_db::SubscriptionRecord;
use coranto_github::GithubRepoSlug;
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::{
    map_db_error, redact_sensitive_url_parts, require_mutation_auth, require_session,
    validate_local_git_path,
};
use crate::server::AppState;

const MAX_SEARCH_QUERY_LEN: usize = 200;
const MAX_SLUG_QUERY_LEN: usize = 200;
const MAX_CLI_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_B4_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_MAINTAINERS_BYTES: u64 = 256 * 1024;
const MAX_MAINTAINERS_LISTS: usize = 20;
const MAX_STDERR_SNIPPET_CHARS: usize = 240;

const GH_SEARCH_FIELDS: &str = "fullName,name,description,url,stargazersCount,isPrivate";
const GH_REPO_VIEW_FIELDS: &str = "nameWithOwner,isFork,parent,description,url";

/// Query parameters for `GET /api/v1/onboarding/github-repos`.
#[derive(Debug, Default, Deserialize)]
pub struct GithubRepoSearchQuery {
    pub q: Option<String>,
}

/// Query parameters for `GET /api/v1/onboarding/mailing-lists`.
#[derive(Debug, Default, Deserialize)]
pub struct OnboardingMailingListsQuery {
    pub slug: Option<String>,
    pub local_git_path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhSearchRepoItem {
    full_name: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    url: String,
    #[serde(default)]
    stargazers_count: u64,
    #[serde(default)]
    is_private: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRepoViewPayload {
    #[serde(default)]
    name_with_owner: Option<String>,
    #[serde(default)]
    is_fork: bool,
    #[serde(default)]
    parent: Option<GhRepoParentPayload>,
    #[serde(default)]
    #[allow(dead_code)]
    description: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRepoParentPayload {
    #[serde(default)]
    name_with_owner: Option<String>,
    #[serde(default)]
    owner: Option<GhRepoOwnerPayload>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRepoOwnerPayload {
    login: String,
}

struct CatalogEntry {
    slug_keys: &'static [&'static str],
    slug_prefixes: &'static [&'static str],
    name: &'static str,
    list_address: &'static str,
    description: &'static str,
    query_expr: &'static str,
}

const CURATED_LISTS: &[CatalogEntry] = &[
    // Linux kernel
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-"],
        name: "linux-kernel",
        list_address: "linux-kernel@vger.kernel.org",
        description: "Linux kernel main development list (LKML).",
        query_expr: "l:linux-kernel.vger.kernel.org",
    },
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-mm"],
        name: "linux-mm",
        list_address: "linux-mm@kvack.org",
        description: "Linux memory management subsystem.",
        query_expr: "l:linux-mm.kvack.org",
    },
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-riscv"],
        name: "linux-riscv",
        list_address: "linux-riscv@lists.infradead.org",
        description: "Linux RISC-V architecture mailing list.",
        query_expr: "l:linux-riscv.lists.infradead.org",
    },
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-net", "netdev"],
        name: "netdev",
        list_address: "netdev@vger.kernel.org",
        description: "Linux networking subsystem.",
        query_expr: "l:netdev.vger.kernel.org",
    },
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-fs"],
        name: "linux-fsdevel",
        list_address: "linux-fsdevel@vger.kernel.org",
        description: "Linux filesystem development.",
        query_expr: "l:linux-fsdevel.vger.kernel.org",
    },
    CatalogEntry {
        slug_keys: &["torvalds/linux", "linux"],
        slug_prefixes: &["linux-arm"],
        name: "linux-arm-kernel",
        list_address: "linux-arm-kernel@lists.infradead.org",
        description: "Linux ARM/ARM64 architecture mailing list.",
        query_expr: "l:linux-arm-kernel.lists.infradead.org",
    },
    // QEMU
    CatalogEntry {
        slug_keys: &["qemu/qemu", "qemu"],
        slug_prefixes: &["qemu-"],
        name: "qemu-devel",
        list_address: "qemu-devel@nongnu.org",
        description: "QEMU main development and patch review list.",
        query_expr: "l:qemu-devel.nongnu.org",
    },
    CatalogEntry {
        slug_keys: &["qemu/qemu", "qemu"],
        slug_prefixes: &["qemu-riscv"],
        name: "qemu-riscv",
        list_address: "qemu-riscv@nongnu.org",
        description: "QEMU RISC-V emulation mailing list.",
        query_expr: "l:qemu-riscv.nongnu.org",
    },
    // Git
    CatalogEntry {
        slug_keys: &["git/git", "git"],
        slug_prefixes: &[],
        name: "git",
        list_address: "git@vger.kernel.org",
        description: "Git version control development mailing list.",
        query_expr: "l:git.vger.kernel.org",
    },
    // LLVM
    CatalogEntry {
        slug_keys: &["llvm/llvm-project", "llvm", "llvm-project"],
        slug_prefixes: &["llvm-"],
        name: "llvm-commits",
        list_address: "llvm-commits@lists.llvm.org",
        description: "LLVM commits and patch discussion list.",
        query_expr: "l:llvm-commits.lists.llvm.org",
    },
    CatalogEntry {
        slug_keys: &["llvm/llvm-project", "llvm", "llvm-project", "clang"],
        slug_prefixes: &["llvm-", "clang"],
        name: "cfe-commits",
        list_address: "cfe-commits@lists.llvm.org",
        description: "Clang frontend commits and patch discussion list.",
        query_expr: "l:cfe-commits.lists.llvm.org",
    },
    // GCC
    CatalogEntry {
        slug_keys: &["gcc-mirror/gcc", "gcc"],
        slug_prefixes: &["gcc-"],
        name: "gcc-patches",
        list_address: "gcc-patches@gcc.gnu.org",
        description: "GCC patch submission and review mailing list.",
        query_expr: "l:gcc-patches.gcc.gnu.org",
    },
    // U-Boot
    CatalogEntry {
        slug_keys: &["u-boot/u-boot", "u-boot"],
        slug_prefixes: &["u-boot"],
        name: "u-boot",
        list_address: "u-boot@lists.denx.de",
        description: "Das U-Boot bootloader development list.",
        query_expr: "l:u-boot.lists.denx.de",
    },
    // PostgreSQL
    CatalogEntry {
        slug_keys: &["postgres/postgres", "postgres", "postgresql", "pgsql"],
        slug_prefixes: &["pgsql-"],
        name: "pgsql-hackers",
        list_address: "pgsql-hackers@lists.postgresql.org",
        description: "PostgreSQL core development mailing list.",
        query_expr: "l:pgsql-hackers.lists.postgresql.org",
    },
    // glibc
    CatalogEntry {
        slug_keys: &["bminor/glibc", "glibc", "libc"],
        slug_prefixes: &["glibc"],
        name: "libc-alpha",
        list_address: "libc-alpha@sourceware.org",
        description: "GNU C Library (glibc) development mailing list.",
        query_expr: "l:libc-alpha.sourceware.org",
    },
    // DPDK
    CatalogEntry {
        slug_keys: &["dpdk/dpdk", "dpdk"],
        slug_prefixes: &["dpdk"],
        name: "dpdk-dev",
        list_address: "dev@dpdk.org",
        description: "DPDK development and patch review list.",
        query_expr: "l:dev.dpdk.org",
    },
    // Zephyr
    CatalogEntry {
        slug_keys: &["zephyrproject-rtos/zephyr", "zephyr"],
        slug_prefixes: &["zephyr"],
        name: "zephyr-devel",
        list_address: "devel@lists.zephyrproject.org",
        description: "Zephyr RTOS development mailing list.",
        query_expr: "l:devel.lists.zephyrproject.org",
    },
    // BusyBox
    CatalogEntry {
        slug_keys: &["mirror/busybox", "busybox"],
        slug_prefixes: &["busybox"],
        name: "busybox",
        list_address: "busybox@busybox.net",
        description: "BusyBox development mailing list.",
        query_expr: "l:busybox.busybox.net",
    },
];

/// `GET /api/v1/onboarding/github-repos?q=<query>`
pub async fn search_github_repos_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GithubRepoSearchQuery>,
) -> Result<Json<GithubRepoSearchResponse>, HttpError> {
    require_session(&state, &headers)?;
    let search_q = validate_search_query(query.q.as_deref())?;

    // Always place `--` before the user query so leading `-` characters
    // (such as `-archived` or `--help`) are never parsed as CLI flags.
    let spec = CliSpec::new(&state.gh_bin)
        .args([
            "search",
            "repos",
            "--limit",
            "10",
            "--json",
            GH_SEARCH_FIELDS,
            "--",
            &search_q,
        ])
        .timeout(state.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    let output = state
        .cli_runner
        .run_checked_with_cancel(&spec, state.shutdown.child_token())
        .await
        .map_err(map_gh_search_error)?;

    let raw_items: Vec<GhSearchRepoItem> =
        serde_json::from_slice(&output.stdout).map_err(|err| {
            HttpError::with_status(
                StatusCode::BAD_GATEWAY,
                "gh_invalid_output",
                format!("GitHub CLI returned invalid JSON: {err}"),
            )
        })?;

    let items = raw_items
        .into_iter()
        .map(|item| GithubRepoSearchItemDto {
            full_name: item.full_name,
            name: item.name,
            description: item
                .description
                .map(|d| d.trim().to_owned())
                .filter(|d| !d.is_empty()),
            url: item.url,
            stargazers_count: item.stargazers_count,
            is_private: item.is_private,
        })
        .collect();

    Ok(Json(GithubRepoSearchResponse {
        query: search_q,
        items,
    }))
}

/// `POST /api/v1/onboarding/inspect-local-repo`
pub async fn inspect_local_repo_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<InspectLocalRepoRequest>,
) -> Result<Json<InspectLocalRepoResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let canonical_path = validate_existing_local_dir(&req.local_git_path)?;
    let canonical_str = canonical_path.to_string_lossy().into_owned();

    let remotes = inspect_git_remotes(&state, &canonical_path).await?;

    let explicit_upstream = remotes
        .iter()
        .find(|r| r.name == "upstream")
        .and_then(|r| r.github_slug.as_deref())
        .map(str::to_owned);
    let origin_slug = remotes
        .iter()
        .find(|r| r.name == "origin")
        .and_then(|r| r.github_slug.as_deref())
        .map(str::to_owned);
    let mut detected_slug = origin_slug
        .clone()
        .or_else(|| explicit_upstream.clone())
        .or_else(|| remotes.iter().find_map(|r| r.github_slug.clone()));

    let mut upstream_slug: Option<String> = None;
    let mut is_fork = false;
    let mut gh_lookup_note: Option<String> = None;

    let has_distinct_explicit_upstream = matches!(
        (explicit_upstream.as_deref(), detected_slug.as_deref()),
        (Some(up), Some(det)) if !up.eq_ignore_ascii_case(det)
    );

    if has_distinct_explicit_upstream {
        upstream_slug = explicit_upstream;
        is_fork = true;
    } else if let Some(slug) = detected_slug.clone() {
        match lookup_github_repo_view(&state, &slug).await {
            Ok(view) => {
                if let Some(nwo) = view
                    .name_with_owner
                    .as_deref()
                    .and_then(|s| GithubRepoSlug::parse(s).ok())
                {
                    detected_slug = Some(nwo.full_name());
                }
                if view.is_fork {
                    if let Some(parent_slug) = extract_parent_slug(view.parent.as_ref()) {
                        upstream_slug = Some(parent_slug);
                        is_fork = true;
                    } else {
                        is_fork = true;
                        gh_lookup_note = Some(
                            "GitHub reported this repository as a fork, but no parent slug was returned."
                                .to_owned(),
                        );
                    }
                } else if let Some(up) = explicit_upstream {
                    upstream_slug = Some(up);
                }
            }
            Err(note) => {
                if let Some(up) = explicit_upstream {
                    upstream_slug = Some(up);
                }
                gh_lookup_note = Some(note);
            }
        }
    }

    let effective_slug = upstream_slug.as_deref().or(detected_slug.as_deref());
    let discovered_mailing_lists =
        discover_mailing_lists(&state, effective_slug, Some(&canonical_path)).await;

    let suggested_display_name = effective_slug
        .and_then(|s| s.rsplit('/').next())
        .or_else(|| canonical_path.file_name().and_then(|n| n.to_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let suggested_protocol = if effective_slug.is_some() {
        ProtocolKind::GithubPr
    } else if !discovered_mailing_lists.is_empty() {
        ProtocolKind::MailingList
    } else {
        ProtocolKind::GithubPr
    };

    Ok(Json(InspectLocalRepoResponse {
        local_path: canonical_str,
        remotes,
        detected_slug,
        upstream_slug,
        is_fork,
        suggested_display_name,
        suggested_protocol,
        gh_lookup_note,
        discovered_mailing_lists,
    }))
}

/// `GET /api/v1/onboarding/mailing-lists?slug=...&local_git_path=...`
pub async fn discover_onboarding_mailing_lists_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OnboardingMailingListsQuery>,
) -> Result<Json<DiscoveredMailingListsResponse>, HttpError> {
    require_session(&state, &headers)?;

    let slug = match query
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if raw.len() > MAX_SLUG_QUERY_LEN || raw.chars().any(char::is_control) {
                return Err(HttpError::bad_request(
                    "invalid_slug",
                    "slug must be at most 200 bytes and must not contain control characters",
                ));
            }
            Some(raw.to_owned())
        }
        None => None,
    };

    let canonical_dir = match query
        .local_git_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_existing_local_dir(raw)?),
        None => None,
    };

    let items = discover_mailing_lists(&state, slug.as_deref(), canonical_dir.as_deref()).await;
    Ok(Json(DiscoveredMailingListsResponse {
        repo_id: None,
        slug,
        local_git_path: canonical_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        items,
    }))
}

/// `GET /api/v1/repos/:repo_id/mailing-lists`
pub async fn list_repo_mailing_lists_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Result<Json<DiscoveredMailingListsResponse>, HttpError> {
    require_session(&state, &headers)?;
    let repo = state
        .db
        .get_repository(&repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })?;

    // If a saved local_git_path has been moved or removed, gracefully skip
    // local inspection and still return curated catalog matches.
    let valid_local_dir = repo
        .local_git_path
        .as_deref()
        .and_then(|raw| validate_existing_local_dir(raw).ok());

    let mut items =
        discover_mailing_lists(&state, Some(&repo.slug), valid_local_dir.as_deref()).await;

    let subs = state
        .db
        .list_subscriptions(&repo_id)
        .await
        .map_err(map_db_error)?;
    apply_subscription_state(&mut items, &subs);

    Ok(Json(DiscoveredMailingListsResponse {
        repo_id: Some(repo.id),
        slug: Some(repo.slug),
        local_git_path: repo.local_git_path,
        items,
    }))
}

fn validate_search_query(raw: Option<&str>) -> Result<String, HttpError> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Err(HttpError::bad_request(
            "invalid_search_query",
            "search query `q` must not be empty",
        ));
    }
    if trimmed.len() > MAX_SEARCH_QUERY_LEN || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_search_query",
            format!(
                "search query `q` must be at most {MAX_SEARCH_QUERY_LEN} bytes and must not contain control characters"
            ),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_existing_local_dir(raw: &str) -> Result<PathBuf, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_local_git_path",
            "local_git_path must not be empty or contain control characters",
        ));
    }
    let validated = validate_local_git_path(Some(trimmed.to_owned()))?
        .ok_or_else(|| HttpError::bad_request("invalid_local_git_path", "local_git_path empty"))?;
    let path = Path::new(&validated);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(HttpError::bad_request(
            "invalid_local_git_path",
            "local_git_path must not contain `..` traversal segments",
        ));
    }
    let meta = fs::metadata(path).map_err(|_| {
        HttpError::bad_request(
            "local_git_path_not_found",
            format!("local_git_path `{validated}` does not exist or is inaccessible"),
        )
    })?;
    if !meta.is_dir() {
        return Err(HttpError::bad_request(
            "local_git_path_not_directory",
            format!("local_git_path `{validated}` must be a directory"),
        ));
    }
    fs::canonicalize(path).map_err(|err| {
        HttpError::bad_request(
            "invalid_local_git_path",
            format!("failed to resolve local_git_path `{validated}`: {err}"),
        )
    })
}

fn read_only_git_spec(state: &AppState, repo_path: &Path) -> CliSpec {
    CliSpec::new(&state.git_bin)
        .args(["-c", "core.fsmonitor=false", "-C"])
        .arg(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("GIT_PAGER")
        .env_remove("PAGER")
        .env_remove("GH_TOKEN")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("GPG_AGENT_INFO")
        .timeout(state.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES)
}

async fn inspect_git_remotes(
    state: &AppState,
    repo_path: &Path,
) -> Result<Vec<LocalGitRemoteDto>, HttpError> {
    let spec = read_only_git_spec(state, repo_path).args(["remote", "-v"]);
    let output = state
        .cli_runner
        .run_checked_with_cancel(&spec, state.shutdown.child_token())
        .await
        .map_err(|err| match err {
            CliError::Spawn { source, .. } => HttpError::service_unavailable(
                "git_unavailable",
                format!("git CLI is unavailable: {source}"),
            ),
            CliError::Timeout { timeout, .. } => HttpError::with_status(
                StatusCode::GATEWAY_TIMEOUT,
                "git_timeout",
                format!("git remote inspection timed out after {timeout:?}"),
            ),
            CliError::Cancelled { .. } => {
                HttpError::service_unavailable("git_cancelled", "git remote inspection cancelled")
            }
            CliError::NonZeroExit { stderr, .. } => {
                let snippet = format_stderr_snippet(&stderr);
                HttpError::bad_request(
                    "not_git_repository",
                    if snippet.is_empty() {
                        format!("`{}` is not a valid git repository", repo_path.display())
                    } else {
                        format!("failed to inspect git remotes: {snippet}")
                    },
                )
            }
            CliError::Io { source, .. } => HttpError::internal(
                "git_io_error",
                format!("i/o error running git remote -v: {source}"),
            ),
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut by_name: BTreeMap<String, LocalGitRemoteDto> = BTreeMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((name, rest)) = trimmed.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let Some(url_part) = rest.strip_suffix("(fetch)") else {
            continue;
        };
        let raw_url = url_part.trim();
        if raw_url.is_empty() {
            continue;
        }
        let github_slug = parse_github_slug_from_remote_url(raw_url);
        let safe_url = redact_sensitive_url_parts(raw_url);
        by_name.entry(name.to_owned()).or_insert(LocalGitRemoteDto {
            name: name.to_owned(),
            fetch_url: safe_url,
            github_slug,
        });
    }

    let mut remotes: Vec<LocalGitRemoteDto> = by_name.into_values().collect();
    remotes.sort_by(|a, b| {
        remote_priority(&a.name)
            .cmp(&remote_priority(&b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(remotes)
}

fn remote_priority(name: &str) -> u8 {
    match name {
        "upstream" => 0,
        "origin" => 1,
        _ => 2,
    }
}

fn parse_github_slug_from_remote_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let path = if let Some(after_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let (authority, rest) = after_scheme.split_once('/')?;
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = host_port.split(':').next().unwrap_or(host_port);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        rest
    } else if let Some((prefix, rest)) = trimmed.split_once(':') {
        // scp-like SSH syntax: git@github.com:owner/repo.git
        let host = prefix.rsplit('@').next().unwrap_or(prefix);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        rest
    } else {
        return None;
    };

    let cleaned = path.trim_matches('/');
    let without_git = cleaned.strip_suffix(".git").unwrap_or(cleaned);
    let slug = GithubRepoSlug::parse(without_git).ok()?;
    Some(slug.full_name())
}

async fn lookup_github_repo_view(
    state: &AppState,
    slug: &str,
) -> Result<GhRepoViewPayload, String> {
    let spec = CliSpec::new(&state.gh_bin)
        .args(["repo", "view", slug, "--json", GH_REPO_VIEW_FIELDS])
        .timeout(state.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    let output = state
        .cli_runner
        .run_checked_with_cancel(&spec, state.shutdown.child_token())
        .await
        .map_err(|err| match err {
            CliError::Spawn { .. } => {
                "GitHub CLI (`gh`) is unavailable; showing local git remote only.".to_owned()
            }
            CliError::Timeout { .. } => {
                "Timed out querying GitHub CLI (`gh repo view`); showing local git remote only."
                    .to_owned()
            }
            CliError::Cancelled { .. } => {
                "GitHub upstream lookup cancelled; showing local git remote only.".to_owned()
            }
            CliError::NonZeroExit { stderr, stdout, .. } => {
                if is_gh_auth_error(&stderr, &stdout) {
                    "GitHub CLI is not authenticated; run `gh auth login` to auto-resolve fork upstream parents.".to_owned()
                } else {
                    "Could not query fork parent via `gh repo view`; showing local git remote only."
                        .to_owned()
                }
            }
            CliError::Io { .. } => {
                "I/O error invoking `gh repo view`; showing local git remote only.".to_owned()
            }
        })?;

    serde_json::from_slice::<GhRepoViewPayload>(&output.stdout)
        .map_err(|_| "GitHub CLI returned unexpected JSON for `gh repo view`.".to_owned())
}

fn extract_parent_slug(parent: Option<&GhRepoParentPayload>) -> Option<String> {
    let parent = parent?;
    if let Some(nwo) = parent.name_with_owner.as_deref() {
        if let Ok(parsed) = GithubRepoSlug::parse(nwo) {
            return Some(parsed.full_name());
        }
    }
    if let (Some(owner), Some(name)) = (parent.owner.as_ref(), parent.name.as_deref()) {
        let candidate = format!("{}/{}", owner.login.trim(), name.trim());
        if let Ok(parsed) = GithubRepoSlug::parse(&candidate) {
            return Some(parsed.full_name());
        }
    }
    None
}

async fn discover_mailing_lists(
    state: &AppState,
    slug: Option<&str>,
    local_git_path: Option<&Path>,
) -> Vec<DiscoveredMailingListDto> {
    let mut results = Vec::new();
    let mut seen: HashSet<(SubscriptionKind, String)> = HashSet::new();

    if let Some(raw_slug) = slug {
        for item in discover_catalog_lists(raw_slug) {
            let key = (item.kind, item.query_expr.clone());
            if seen.insert(key) {
                results.push(item);
            }
        }
    }

    if let Some(repo_path) = local_git_path {
        for item in discover_local_git_config_lists(state, repo_path).await {
            let key = (item.kind, item.query_expr.clone());
            if seen.insert(key) {
                results.push(item);
            }
        }
        for item in discover_b4_config_lists(repo_path) {
            let key = (item.kind, item.query_expr.clone());
            if seen.insert(key) {
                results.push(item);
            }
        }
        for item in discover_maintainers_lists(repo_path) {
            let key = (item.kind, item.query_expr.clone());
            if seen.insert(key) {
                results.push(item);
            }
        }
    }

    results
}

fn discover_catalog_lists(slug: &str) -> Vec<DiscoveredMailingListDto> {
    let normalized = slug.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    let repo_name = normalized.rsplit('/').next().unwrap_or(&normalized);

    let mut out = Vec::new();
    for entry in CURATED_LISTS {
        let exact_match = entry
            .slug_keys
            .iter()
            .any(|k| normalized == *k || repo_name == *k);
        let prefix_match = entry
            .slug_prefixes
            .iter()
            .any(|p| repo_name.starts_with(p) || normalized.starts_with(p));
        if exact_match || prefix_match {
            out.push(DiscoveredMailingListDto {
                id: mailing_list_id(entry.list_address),
                name: entry.name.to_owned(),
                list_address: entry.list_address.to_owned(),
                description: entry.description.to_owned(),
                kind: SubscriptionKind::LeiQuery,
                query_expr: entry.query_expr.to_owned(),
                source: "catalog".to_owned(),
                subscribed: false,
                subscription_id: None,
            });
        }
    }
    out
}

async fn discover_local_git_config_lists(
    state: &AppState,
    repo_path: &Path,
) -> Vec<DiscoveredMailingListDto> {
    let mut out = Vec::new();
    for (key, desc) in [
        ("sendemail.to", "Configured in local git `sendemail.to`."),
        ("sendemail.cc", "Configured in local git `sendemail.cc`."),
    ] {
        let spec =
            read_only_git_spec(state, repo_path).args(["config", "--local", "--get-all", key]);
        let Ok(output) = state
            .cli_runner
            .run_checked_with_cancel(&spec, state.shutdown.child_token())
            .await
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        for addr in extract_email_addresses(&text) {
            if let Some(dto) = email_to_discovered_dto(&addr, desc, "git_config") {
                out.push(dto);
            }
        }
    }
    out
}

fn discover_b4_config_lists(repo_path: &Path) -> Vec<DiscoveredMailingListDto> {
    let Some(content) = read_repo_file_bounded(repo_path, ".b4-config", MAX_B4_CONFIG_BYTES) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with(';')
            || trimmed.starts_with('[')
        {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val = value.trim();
        if matches!(
            key_lower.as_str(),
            "sendemail-to"
                | "sendemail-cc"
                | "send-series-to"
                | "send-series-cc"
                | "to"
                | "cc"
                | "am-perpatch-cc"
        ) {
            for addr in extract_email_addresses(val) {
                if let Some(dto) =
                    email_to_discovered_dto(&addr, "Discovered from `.b4-config`.", "b4_config")
                {
                    out.push(dto);
                }
            }
        } else if matches!(key_lower.as_str(), "midmask" | "linkmask") {
            if let Some(list_name) = extract_lore_list_name(val) {
                if let Some(curated) = CURATED_LISTS
                    .iter()
                    .find(|entry| entry.name.eq_ignore_ascii_case(&list_name))
                {
                    out.push(DiscoveredMailingListDto {
                        id: mailing_list_id(curated.list_address),
                        name: curated.name.to_owned(),
                        list_address: curated.list_address.to_owned(),
                        description: "Discovered from `.b4-config` lore archive URL.".to_owned(),
                        kind: SubscriptionKind::LeiQuery,
                        query_expr: curated.query_expr.to_owned(),
                        source: "b4_config".to_owned(),
                        subscribed: false,
                        subscription_id: None,
                    });
                } else {
                    let list_address = format!("{list_name}@lore.kernel.org");
                    out.push(DiscoveredMailingListDto {
                        id: mailing_list_id(&list_address),
                        name: list_name.clone(),
                        list_address,
                        description: "Discovered from `.b4-config` lore archive URL.".to_owned(),
                        kind: SubscriptionKind::LeiQuery,
                        query_expr: format!("l:{list_name}.vger.kernel.org"),
                        source: "b4_config".to_owned(),
                        subscribed: false,
                        subscription_id: None,
                    });
                }
            }
        }
    }
    out
}

fn discover_maintainers_lists(repo_path: &Path) -> Vec<DiscoveredMailingListDto> {
    let Some(content) = read_repo_file_bounded(repo_path, "MAINTAINERS", MAX_MAINTAINERS_BYTES)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_addrs: HashSet<String> = HashSet::new();
    for line in content.lines() {
        let rest = line
            .strip_prefix("L:\t")
            .or_else(|| line.strip_prefix("L: "));
        let Some(value) = rest else {
            continue;
        };
        for addr in extract_email_addresses(value) {
            if seen_addrs.insert(addr.clone()) {
                if let Some(dto) =
                    email_to_discovered_dto(&addr, "Discovered from `MAINTAINERS`.", "maintainers")
                {
                    out.push(dto);
                    if out.len() >= MAX_MAINTAINERS_LISTS {
                        return out;
                    }
                }
            }
        }
    }
    out
}

fn read_repo_file_bounded(root: &Path, rel_name: &str, max_bytes: u64) -> Option<String> {
    let candidate = root.join(rel_name);
    let sym_meta = fs::symlink_metadata(&candidate).ok()?;
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return None;
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&candidate)
            .ok()?
    };
    #[cfg(not(unix))]
    let file = File::open(&candidate).ok()?;

    read_bounded_utf8(file, max_bytes)
}

fn read_bounded_utf8(file: File, max_bytes: u64) -> Option<String> {
    let mut buf = Vec::new();
    let mut reader = file.take(max_bytes);
    reader.read_to_end(&mut buf).ok()?;
    if buf.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn extract_email_addresses(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in input.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '<' | '>' | '"' | '\'' | '(' | ')')
    }) {
        let cleaned = raw.trim_matches(|c: char| matches!(c, '.' | ':' | ','));
        if is_valid_email_addr(cleaned) {
            let lower = cleaned.to_ascii_lowercase();
            if seen.insert(lower.clone()) {
                out.push(lower);
            }
        }
    }
    out
}

fn is_valid_email_addr(raw: &str) -> bool {
    if raw.len() < 5 || raw.len() > 160 || raw.starts_with('-') {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return false;
    }
    let local_ok = local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'));
    let domain_ok = domain
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    local_ok && domain_ok
}

fn extract_lore_list_name(url: &str) -> Option<String> {
    let marker = "lore.kernel.org/";
    let idx = url.find(marker)?;
    let rest = &url[idx + marker.len()..];
    let seg = rest.split('/').next()?.trim();
    if seg.is_empty() || seg == "all" || seg == "r" || seg.starts_with('-') || seg.contains('%') {
        return None;
    }
    if seg
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Some(seg.to_ascii_lowercase())
    } else {
        None
    }
}

fn email_to_discovered_dto(
    addr: &str,
    description: &str,
    source: &str,
) -> Option<DiscoveredMailingListDto> {
    let (local, domain) = addr.split_once('@')?;
    let query_expr = format!("l:{local}.{domain}");
    if query_expr.starts_with('-') || query_expr.chars().any(char::is_control) {
        return None;
    }
    Some(DiscoveredMailingListDto {
        id: mailing_list_id(addr),
        name: local.to_owned(),
        list_address: addr.to_owned(),
        description: description.to_owned(),
        kind: SubscriptionKind::LeiQuery,
        query_expr,
        source: source.to_owned(),
        subscribed: false,
        subscription_id: None,
    })
}

fn mailing_list_id(addr: &str) -> String {
    let sanitized: String = addr
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("ml-{sanitized}")
}

fn apply_subscription_state(items: &mut [DiscoveredMailingListDto], subs: &[SubscriptionRecord]) {
    for item in items {
        if let Some(matched) = subs.iter().find(|sub| {
            SubscriptionKind::from_str(&sub.kind).ok() == Some(item.kind)
                && sub.query.trim() == item.query_expr
        }) {
            item.subscribed = matched.enabled;
            item.subscription_id = Some(matched.id.clone());
        }
    }
}

fn is_gh_auth_error(stderr: &[u8], stdout: &[u8]) -> bool {
    let combined = format!(
        "{} {}",
        String::from_utf8_lossy(stderr).to_ascii_lowercase(),
        String::from_utf8_lossy(stdout).to_ascii_lowercase()
    );
    combined.contains("not logged into")
        || combined.contains("gh auth login")
        || combined.contains("authentication")
        || combined.contains("http 401")
        || combined.contains("401 unauthorized")
        || combined.contains("bad credentials")
        || combined.contains("no token")
        || combined.contains("token is invalid")
}

fn format_stderr_snippet(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars().take(MAX_STDERR_SNIPPET_CHARS) {
        out.push(ch);
    }
    out
}

fn map_gh_search_error(err: CliError) -> HttpError {
    match err {
        CliError::Spawn { source, .. } => HttpError::service_unavailable(
            "gh_unavailable",
            format!("GitHub CLI (`gh`) is unavailable ({source}). Install `gh` or configure `--gh-bin`."),
        ),
        CliError::Timeout { timeout, .. } => HttpError::with_status(
            StatusCode::GATEWAY_TIMEOUT,
            "gh_timeout",
            format!("GitHub repository search timed out after {timeout:?}."),
        ),
        CliError::Cancelled { .. } => {
            HttpError::service_unavailable("gh_cancelled", "GitHub repository search was cancelled.")
        }
        CliError::NonZeroExit { stderr, stdout, .. } => {
            if is_gh_auth_error(&stderr, &stdout) {
                HttpError::with_status(
                    StatusCode::BAD_GATEWAY,
                    "gh_auth_required",
                    "GitHub CLI is not authenticated. Run `gh auth login` and try again.",
                )
            } else {
                let snippet = format_stderr_snippet(&stderr);
                HttpError::with_status(
                    StatusCode::BAD_GATEWAY,
                    "gh_failed",
                    if snippet.is_empty() {
                        "GitHub CLI repository search failed.".to_owned()
                    } else {
                        format!("GitHub CLI repository search failed: {snippet}")
                    },
                )
            }
        }
        CliError::Io { source, .. } => HttpError::with_status(
            StatusCode::BAD_GATEWAY,
            "gh_io_error",
            format!("I/O error running GitHub CLI: {source}"),
        ),
    }
}

fn validate_github_username(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 39
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(HttpError::bad_request(
            "invalid_github_username",
            "GitHub username must be 1-39 ASCII letters, digits, or hyphens",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_github_host(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(HttpError::bad_request(
            "invalid_github_host",
            "GitHub hostname must contain only ASCII letters, digits, dots, or hyphens",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Parses `gh auth status` output (without exposing any token values) into
/// structured GitHub accounts.
pub fn parse_gh_auth_status(output: &str) -> Vec<GithubAuthAccountDto> {
    let mut accounts: Vec<GithubAuthAccountDto> = Vec::new();
    let mut current_host = "github.com".to_owned();
    let mut saw_explicit_active = false;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Top-level hostname heading (e.g. `github.com`, `ghe.example.com`).
        if !raw_line.starts_with(' ')
            && !raw_line.starts_with('\t')
            && !trimmed.contains(' ')
            && trimmed.contains('.')
        {
            current_host = trimmed.to_owned();
            continue;
        }

        // Account line:
        //   `✓ Logged in to github.com account ChenMiaoi (...)`
        //   `✓ Logged in to github.com as ChenMiaoi (...)`
        if let Some(after) = trimmed
            .find("Logged in to ")
            .map(|idx| &trimmed[idx + "Logged in to ".len()..])
        {
            let tokens: Vec<&str> = after.split_whitespace().collect();
            if tokens.len() >= 3 && (tokens[1] == "account" || tokens[1] == "as") {
                let host = tokens[0].to_owned();
                let username = tokens[2]
                    .trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '\'' | '"'))
                    .to_owned();
                if !username.is_empty() {
                    current_host = host.clone();
                    accounts.push(GithubAuthAccountDto {
                        host,
                        username,
                        active: false,
                        protocol: None,
                        scopes: Vec::new(),
                    });
                }
            }
            continue;
        }

        let Some(current) = accounts.last_mut() else {
            continue;
        };

        let detail = trimmed
            .trim_start_matches('-')
            .trim_start_matches('✓')
            .trim();
        if let Some(val) = detail.strip_prefix("Active account:") {
            saw_explicit_active = true;
            current.active = val.trim().eq_ignore_ascii_case("true");
        } else if let Some(val) = detail.strip_prefix("Git operations protocol:") {
            let proto = val.trim();
            if !proto.is_empty() {
                current.protocol = Some(proto.to_owned());
            }
        } else if let Some(val) = detail.strip_prefix("Token scopes:") {
            let scopes: Vec<String> = val
                .split(',')
                .map(|s| s.trim().trim_matches('\'').trim_matches('"').to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            current.scopes = scopes;
        }
    }

    // Older `gh` versions only support a single account per host and omit
    // the `- Active account:` line; mark that account active automatically.
    if !saw_explicit_active && accounts.len() == 1 {
        accounts[0].active = true;
    }

    // Preserve current host if no accounts were parsed.
    let _ = current_host;
    accounts
}

async fn query_github_auth_status(state: &AppState) -> GithubAuthStatusResponse {
    let spec = CliSpec::new(&state.gh_bin)
        .args(["auth", "status"])
        .timeout(state.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    match state.cli_runner.run(&spec).await {
        Ok(output) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let accounts = parse_gh_auth_status(&combined);
            let active_account = accounts
                .iter()
                .find(|a| a.active)
                .map(|a| a.username.clone());
            GithubAuthStatusResponse {
                gh_available: true,
                accounts,
                active_account,
                error: None,
            }
        }
        Err(CliError::Spawn { source, .. }) => GithubAuthStatusResponse {
            gh_available: false,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!(
                "GitHub CLI (`gh`) is unavailable ({source}). Install `gh` or configure `--gh-bin`."
            )),
        },
        Err(CliError::NonZeroExit { stdout, stderr, .. }) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            let accounts = parse_gh_auth_status(&combined);
            let active_account = accounts
                .iter()
                .find(|a| a.active)
                .map(|a| a.username.clone());
            let error = if !accounts.is_empty() {
                None
            } else if is_gh_auth_error(&stderr, &stdout) {
                Some(
                    "GitHub CLI is not authenticated. Run `gh auth login` in your terminal."
                        .to_owned(),
                )
            } else {
                let snippet = format_stderr_snippet(&stderr);
                Some(if snippet.is_empty() {
                    "Failed to inspect GitHub CLI authentication status.".to_owned()
                } else {
                    snippet
                })
            };
            GithubAuthStatusResponse {
                gh_available: true,
                accounts,
                active_account,
                error,
            }
        }
        Err(CliError::Timeout { timeout, .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!("`gh auth status` timed out after {timeout:?}.")),
        },
        Err(CliError::Cancelled { .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some("`gh auth status` was cancelled.".to_owned()),
        },
        Err(CliError::Io { source, .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!("I/O error running `gh auth status`: {source}")),
        },
    }
}

/// `GET /api/v1/auth/github`
///
/// Inspects the local `gh` CLI authentication status and returns configured
/// GitHub accounts (with active status, protocol, and scopes, never tokens).
pub async fn get_github_auth_status_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<GithubAuthStatusResponse>, HttpError> {
    require_session(&state, &headers)?;
    Ok(Json(query_github_auth_status(&state).await))
}

/// `POST /api/v1/auth/github/switch`
///
/// Switches the active GitHub CLI account via `gh auth switch --hostname <host> --user <username>`
/// and returns the refreshed authentication status.
pub async fn switch_github_account_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SwitchGithubAccountRequest>,
) -> Result<Json<GithubAuthStatusResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let username = validate_github_username(&req.username)?;
    let host = match req.host.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_github_host(raw)?,
        _ => "github.com".to_owned(),
    };

    let spec = CliSpec::new(&state.gh_bin)
        .args([
            "auth",
            "switch",
            "--hostname",
            host.as_str(),
            "--user",
            username.as_str(),
        ])
        .timeout(state.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    state.cli_runner.run(&spec).await.map_err(|err| match err {
        CliError::Spawn { source, .. } => HttpError::service_unavailable(
            "gh_unavailable",
            format!("GitHub CLI (`gh`) is unavailable ({source})."),
        ),
        CliError::NonZeroExit { stderr, .. } => {
            let snippet = format_stderr_snippet(&stderr);
            HttpError::with_status(
                StatusCode::BAD_GATEWAY,
                "gh_switch_failed",
                if snippet.is_empty() {
                    format!("Failed to switch GitHub account to `{username}`.")
                } else {
                    format!("Failed to switch GitHub account to `{username}`: {snippet}")
                },
            )
        }
        CliError::Timeout { timeout, .. } => HttpError::with_status(
            StatusCode::GATEWAY_TIMEOUT,
            "gh_timeout",
            format!("`gh auth switch` timed out after {timeout:?}."),
        ),
        CliError::Cancelled { .. } => {
            HttpError::service_unavailable("gh_cancelled", "`gh auth switch` was cancelled.")
        }
        CliError::Io { source, .. } => HttpError::with_status(
            StatusCode::BAD_GATEWAY,
            "gh_io_error",
            format!("I/O error running `gh auth switch`: {source}"),
        ),
    })?;

    tracing::info!(
        component = "github_auth",
        host = %host,
        username = %username,
        "switched active GitHub CLI account"
    );

    Ok(Json(query_github_auth_status(&state).await))
}
