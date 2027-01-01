use std::path::PathBuf;
use std::time::Duration;

use coranto_cli::{CliRunner, CliSpec, DEFAULT_KILL_GRACE};
use coranto_core::inbox::{PrLabelDto, PrPageRequest};
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{classify_graphql_error, GithubError, SnapshotMismatchDetails};
use crate::models::{
    compute_approval_count, parse_rfc3339_unix_secs, summarize_checks, FetchedCheck,
    FetchedIssueComment, FetchedPrCommit, FetchedPullRequest, FetchedReview, FetchedReviewComment,
    FetchedReviewThread, GithubRepoSlug, PullRequestSummary,
};

const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_MAX_PAGES: usize = 20;
/// Maximum allowed byte length for a GitHub PR `--search=<query>` argument.
pub const MAX_PR_SEARCH_QUERY_LEN: usize = 1024;

const OPEN_PRS_QUERY: &str = r#"query CorantoOpenPrs($owner: String!, $name: String!, $cursor: String) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    pullRequests(first: 20, after: $cursor, states: [OPEN], orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount pageInfo { hasNextPage endCursor }
      nodes { ...Listing }
    }
  }
}"#;

const SEARCH_PRS_QUERY: &str = r#"query CorantoSearch($search:String!, $cursor:String) {
  viewer { login }
  search(type: ISSUE, query: $search, first: 20, after: $cursor) {
    totalCount: issueCount
    pageInfo { hasNextPage endCursor }
    nodes { ...Listing }
  }
}"#;

const LOOKUP_PR_QUERY: &str = r#"query CorantoLookup($owner:String!, $name:String!, $number:Int!) {
  viewer { login }
  repository(owner:$owner, name:$name) { pullRequest(number:$number) { ...Listing } }
}"#;

const LISTING_FRAGMENT: &str = r#"fragment Listing on PullRequest {
  number title state isDraft updatedAt createdAt author { login ... on User { name } }
  headRefOid baseRefOid baseRefName headRefName mergeable reviewDecision additions deletions
  labels(first: 100) { nodes { name color } }
  reviewRequests(first: 100) { nodes { requestedReviewer { ... on User { login } } } }
  comments { totalCount }
  reviews { totalCount }
  reviewThreads { totalCount }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  files(first: 100) { nodes { path } pageInfo { hasNextPage endCursor } }
}"#;

const LABELS_QUERY: &str = r#"query CorantoLabels($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    labels(first: 100, after: $cursor, orderBy: {field: NAME, direction: ASC}) { nodes { name color } pageInfo { hasNextPage endCursor } }
  }
}"#;

fn search_expression(
    repo: &GithubRepoSlug,
    req: &PrPageRequest,
) -> Result<Option<String>, GithubError> {
    let bad = || GithubError::InvalidInput("invalid PR filter".into());
    let mut terms = Vec::new();
    if req.labels.len() > 10
        || req
            .cursor
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > 2048 || s.chars().any(char::is_control))
    {
        return Err(bad());
    }
    for label in &req.labels {
        if label.len() > 256 || label.trim().is_empty() || label.chars().any(char::is_control) {
            return Err(bad());
        }
        terms.push(format!("label:{}", serde_json::to_string(label)?));
    }
    if let Some(text) = &req.text {
        if text.chars().any(char::is_control) {
            return Err(bad());
        }
        terms.push(format!("{} in:title", serde_json::to_string(text)?));
    }
    if let Some(author) = &req.author {
        if author.is_empty()
            || !author
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(bad());
        }
        terms.push(format!("author:{author}"));
    }
    if let Some(draft) = req.draft {
        terms.push(format!("draft:{draft}"));
    }
    if let Some(review) = &req.review {
        terms.push(
            match review.as_str() {
                "review_required" => "review:required",
                "approved" => "review:approved",
                "changes_requested" => "review:changes_requested",
                _ => return Err(bad()),
            }
            .into(),
        );
    }
    if let Some(checks) = &req.checks {
        terms.push(
            match checks.as_str() {
                "passing" => "status:success",
                "failing" => "status:failure",
                "running" => "status:pending",
                _ => return Err(bad()),
            }
            .into(),
        );
    }
    let order = match req.sort.as_deref() {
        None | Some("updated") => "updated-desc",
        Some("created") => "created-desc",
        Some("oldest") => "created-asc",
        _ => return Err(bad()),
    };
    if terms.is_empty() || (terms.len() == 1 && req.labels.len() == 1) {
        return Ok(None);
    }
    let q = format!(
        "repo:{} is:pr is:open {} sort:{order}",
        repo.full_name(),
        terms.join(" ")
    );
    if q.len() > MAX_PR_SEARCH_QUERY_LEN {
        return Err(bad());
    }
    Ok(Some(q))
}

const FILE_NAMES_QUERY: &str = r#"query CorantoFileNames($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid baseRefOid
      files(first: 100, after: $cursor) { nodes { path } pageInfo { hasNextPage endCursor } }
    }
  }
}"#;

pub struct OpenPrPage {
    pub limited: bool,
    pub viewer: String,
    pub entries: Vec<PrListing>,
    pub total: usize,
    pub next: Option<String>,
}

fn strip_headers(body: &mut Vec<u8>) -> String {
    if body.starts_with(b"HTTP/") {
        for sep in [b"\r\n\r\n".as_slice(), b"\n\n"] {
            if let Some(index) = body.windows(sep.len()).position(|s| s == sep) {
                let headers = String::from_utf8_lossy(&body[..index]).into_owned();
                body.drain(..index + sep.len());
                return headers;
            }
        }
    }
    String::new()
}

pub struct PrActivity {
    pub head: String,
    pub base: String,
    pub updated: i64,
    pub state: String,
    pub checks: &'static str,
    pub fingerprint: String,
}

fn checks_state(state: Option<&str>) -> &'static str {
    match state {
        Some("SUCCESS") => "passing",
        Some("FAILURE" | "ERROR") => "failing",
        Some("PENDING" | "EXPECTED") => "running",
        _ => "none",
    }
}

pub struct PrListing {
    pub created_iso: String,
    pub summary: PullRequestSummary,
    pub author_name: Option<String>,
    pub reviewers: Vec<String>,
    pub labels: Vec<String>,
    pub label_colors: std::collections::BTreeMap<String, String>,
    pub base_ref: String,
    pub base_sha: String,
    pub head_ref: String,
    pub head_sha: String,
    pub created_at: i64,
    pub mergeable: Option<String>,
    pub review_decision: Option<String>,
    pub additions: i64,
    pub deletions: i64,
    pub paths: Vec<String>,
    pub checks: &'static str,
    pub comments: i64,
}

const PR_CORE_QUERY: &str = r#"query CorantoPrCore($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number
      title
      body
      state
      isDraft
      baseRefName
      baseRefOid
      headRefName
      headRefOid
      mergeable
      reviewDecision
      additions
      deletions
      labels(first: 100) {
        nodes {
          name
          color
        }
      }
      reviewRequests(first: 100) {
        nodes {
          requestedReviewer {
            __typename
            ... on User { login }
            ... on Bot { login }
            ... on Team { name slug }
          }
        }
      }
      createdAt
      updatedAt
      author { login ... on User { name } }
      commits(first: 100) {
        pageInfo { hasNextPage endCursor }
        nodes {
          commit {
            oid
            messageHeadline
            messageBody
            committedDate
            author { name email }
          }
        }
      }
      reviews(first: 100) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          databaseId
          author { login ... on User { name } }
          body
          state
          submittedAt
          createdAt
          updatedAt
          commit { oid }
          url
        }
      }
      reviewThreads(first: 100) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          path
          diffSide
          startLine
          originalStartLine
          line
          originalLine
          isResolved
          isOutdated
          comments(first: 100) {
            pageInfo { hasNextPage endCursor }
            nodes {
              id
              body
              createdAt
              updatedAt
              author { login }
              replyTo { id }
              url
              pullRequestReview { id url }
              diffHunk
            }
          }
        }
      }
      comments(first: 100) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          body
          createdAt
          updatedAt
          author { login }
        }
      }
      statusCheckRollup: commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup {
              contexts(first: 100) {
                pageInfo { hasNextPage endCursor }
                nodes {
                  __typename
                  ... on CheckRun {
                    id
                    name
                    status
                    conclusion
                    detailsUrl
                    completedAt
                    startedAt
                  }
                  ... on StatusContext {
                    id
                    context
                    state
                    targetUrl
                    createdAt
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}"#;

const PR_COMMITS_PAGE_QUERY: &str = r#"query CorantoPrCommits($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      commits(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          commit {
            oid
            messageHeadline
            messageBody
            committedDate
            author { name email }
          }
        }
      }
    }
  }
}"#;

const PR_REVIEWS_PAGE_QUERY: &str = r#"query CorantoPrReviews($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviews(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          databaseId
          author { login ... on User { name } }
          body
          state
          submittedAt
          createdAt
          updatedAt
          commit { oid }
          url
        }
      }
    }
  }
}"#;

const PR_THREADS_PAGE_QUERY: &str = r#"query CorantoPrThreads($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          path
          diffSide
          startLine
          originalStartLine
          line
          originalLine
          isResolved
          isOutdated
          comments(first: 100) {
            pageInfo { hasNextPage endCursor }
            nodes {
              id
              body
              createdAt
              updatedAt
              author { login }
              replyTo { id }
              url
              pullRequestReview { id url }
              diffHunk
            }
          }
        }
      }
    }
  }
}"#;

const PR_SNAPSHOT_QUERY: &str = r#"query CorantoPrSnapshot($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      baseRefOid
      headRefOid
    }
  }
}"#;

const PR_THREAD_COMMENTS_PAGE_QUERY: &str = r#"query CorantoPrThreadComments($threadId: ID!, $cursor: String!) {
  node(id: $threadId) {
    ... on PullRequestReviewThread {
      comments(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          body
          createdAt
          updatedAt
          author { login }
          replyTo { id }
              url
              pullRequestReview { id url }
              diffHunk
        }
      }
    }
  }
}"#;

const PR_ISSUE_COMMENTS_PAGE_QUERY: &str = r#"query CorantoPrIssueComments($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      comments(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          body
          createdAt
          updatedAt
          author { login }
        }
      }
    }
  }
}"#;

const PR_CHECKS_PAGE_QUERY: &str = r#"query CorantoPrChecks($owner: String!, $name: String!, $number: Int!, $cursor: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      statusCheckRollup: commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup {
              contexts(first: 100, after: $cursor) {
                pageInfo { hasNextPage endCursor }
                nodes {
                  __typename
                  ... on CheckRun {
                    id
                    name
                    status
                    conclusion
                    detailsUrl
                    completedAt
                    startedAt
                  }
                  ... on StatusContext {
                    id
                    context
                    state
                    targetUrl
                    createdAt
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}"#;

/// Configuration for the strictly read-only `gh` CLI client.
#[derive(Debug, Clone)]
pub struct GhConfig {
    pub bin: PathBuf,
    pub timeout: Duration,
    pub kill_grace: Duration,
    /// Hard cap on pagination requests per connection to prevent infinite loops.
    pub max_pages: usize,
}

impl Default for GhConfig {
    fn default() -> Self {
        Self {
            bin: PathBuf::from("gh"),
            timeout: DEFAULT_CLI_TIMEOUT,
            kill_grace: DEFAULT_KILL_GRACE,
            max_pages: DEFAULT_MAX_PAGES,
        }
    }
}

/// Strictly read-only wrapper around system `gh` CLI (`gh api graphql` queries,
/// `gh pr diff`, and `gh pr list`). Write/mutation commands are strictly forbidden.
#[derive(Debug, Clone)]
pub struct GhClient {
    runner: CliRunner,
    config: GhConfig,
    budget: Option<std::sync::Arc<crate::budget::RefreshBudget>>,
}

impl GhClient {
    pub fn new(runner: CliRunner, config: GhConfig) -> Self {
        Self {
            runner,
            config,
            budget: None,
        }
    }

    pub fn automatic(mut self, budget: std::sync::Arc<crate::budget::RefreshBudget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Only read a small change fingerprint. Include CI counts because individual
    /// jobs can finish while the aggregate state remains pending.
    pub async fn activity(
        &self,
        repo: &GithubRepoSlug,
        number: u64,
        cancel: CancellationToken,
    ) -> Result<PrActivity, GithubError> {
        let data = self
            .run_graphql_query(
                r#"query CorantoActivity($owner:String!, $name:String!, $number:Int!) {
            repository(owner:$owner,name:$name) { pullRequest(number:$number) {
                updatedAt headRefOid baseRefOid state isDraft mergeable reviewDecision
                comments { totalCount }
  reviews { totalCount }
  reviewThreads { totalCount } reviews { totalCount } reviewThreads { totalCount }
                commits(last:1) { nodes { commit { statusCheckRollup {
                    state contexts(first:100) { totalCount nodes {
                        ... on CheckRun { id status conclusion }
                        ... on StatusContext { id state }
                    } }
                } } } }
            } }
        }"#,
                &[
                    GqlVar::Str("owner", repo.owner()),
                    GqlVar::Str("name", repo.repo()),
                    GqlVar::Int("number", number),
                ],
                cancel,
            )
            .await?;
        let pr = &data["repository"]["pullRequest"];
        let field = |name: &str| {
            pr[name]
                .as_str()
                .ok_or_else(|| GithubError::ParseFailed(format!("missing activity field {name}")))
        };
        let rollup = pr
            .pointer("/commits/nodes/0/commit/statusCheckRollup/state")
            .and_then(Value::as_str);
        Ok(PrActivity {
            head: field("headRefOid")?.to_owned(),
            base: field("baseRefOid")?.to_owned(),
            updated: parse_rfc3339_unix_secs(field("updatedAt")?)?,
            state: field("state")?.to_ascii_lowercase(),
            checks: checks_state(rollup),
            fingerprint: coranto_db::sha256_hex(&pr.to_string()),
        })
    }

    pub async fn labels(
        &self,
        repo: &GithubRepoSlug,
        cancel: CancellationToken,
    ) -> Result<Vec<PrLabelDto>, GithubError> {
        let mut labels = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..self.config.max_pages {
            let mut vars = vec![
                GqlVar::Str("owner", repo.owner()),
                GqlVar::Str("name", repo.repo()),
            ];
            if let Some(value) = &cursor {
                vars.push(GqlVar::Str("cursor", value));
            }
            let data = self
                .run_graphql_query(LABELS_QUERY, &vars, cancel.clone())
                .await?;
            let page: RawConnection<PrLabelDto> =
                serde_json::from_value(data["repository"]["labels"].clone())?;
            labels.extend(page.nodes.into_iter().flatten());
            if !page.page_info.has_next_page {
                return Ok(labels);
            }
            cursor = Some(
                page.page_info
                    .end_cursor
                    .filter(|c| !c.is_empty() && seen.insert(c.clone()))
                    .ok_or_else(|| GithubError::ParseFailed("invalid label cursor".into()))?,
            );
        }
        Err(GithubError::PaginationLimitExceeded {
            resource: "labels",
            max_pages: self.config.max_pages,
        })
    }

    pub async fn personal_pr_page(
        &self,
        repo: &GithubRepoSlug,
        scope: &str,
        before: Option<&str>,
        cursor: Option<String>,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        self.personal_page(repo, scope, before, cursor, false, cancel)
            .await
    }

    pub async fn recent_personal_page(
        &self,
        repo: &GithubRepoSlug,
        scope: &str,
        cursor: Option<String>,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        self.personal_page(repo, scope, None, cursor, true, cancel)
            .await
    }

    async fn personal_page(
        &self,
        repo: &GithubRepoSlug,
        scope: &str,
        before: Option<&str>,
        cursor: Option<String>,
        recent: bool,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        let filter = match scope {
            "authored" => "author:@me",
            "requested" => "review-requested:@me",
            "involved" => "involves:@me",
            _ => return Err(GithubError::InvalidInput("invalid personal scope".into())),
        };
        let date = before
            .map(|d| format!(" created:<={d}"))
            .unwrap_or_default();
        let sort = if recent { "updated" } else { "created" };
        let query = format!(
            "repo:{} is:pr is:open {filter}{date} sort:{sort}-desc",
            repo.full_name()
        );
        self.fetch_page(
            repo,
            &PrPageRequest {
                cursor,
                ..Default::default()
            },
            Some(query),
            false,
            cancel,
        )
        .await
    }

    /// Use the repository connection without search's 1,000-result ceiling when possible.
    pub async fn open_pr_page(
        &self,
        repo: &GithubRepoSlug,
        req: &PrPageRequest,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        self.fetch_page(repo, req, search_expression(repo, req)?, false, cancel)
            .await
    }

    /// A selected PR can close or merge between reads. Its lookup must not
    /// use the open-only search filter or replace the open-page cache.
    pub async fn current_listing(
        &self,
        repo: &GithubRepoSlug,
        number: u32,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        let request = PrPageRequest {
            number: Some(number),
            ..Default::default()
        };
        let page = self.fetch_page(repo, &request, None, true, cancel).await?;
        if !page
            .entries
            .first()
            .is_some_and(|e| e.summary.number == u64::from(number))
        {
            return Err(GithubError::NotFound(format!("{repo}#{number}")));
        }
        Ok(page)
    }

    async fn fetch_page(
        &self,
        repo: &GithubRepoSlug,
        req: &PrPageRequest,
        expression: Option<String>,
        include_closed: bool,
        cancel: CancellationToken,
    ) -> Result<OpenPrPage, GithubError> {
        let mut vars = vec![
            GqlVar::Str("owner", repo.owner()),
            GqlVar::Str("name", repo.repo()),
        ];
        let mut query = if let Some(number) = req.number {
            vars.push(GqlVar::Int("number", number.into()));
            LOOKUP_PR_QUERY.to_owned()
        } else if let Some(q) = &expression {
            vars = vec![GqlVar::Str("search", q)];
            SEARCH_PRS_QUERY.to_owned()
        } else {
            match req.sort.as_deref() {
                Some("oldest") => OPEN_PRS_QUERY
                    .replace("UPDATED_AT, direction: DESC", "CREATED_AT, direction: ASC"),
                Some("created") => OPEN_PRS_QUERY.replace("UPDATED_AT", "CREATED_AT"),
                _ => OPEN_PRS_QUERY.to_owned(),
            }
        };
        // A single label can use the repository connection even for large
        // projects. Only compound searches require GitHub's search index.
        if req.number.is_none() && expression.is_none() {
            if let [label] = req.labels.as_slice() {
                vars.push(GqlVar::Str("label", label));
                query = query
                    .replace("$cursor: String)", "$cursor: String, $label: String!)")
                    .replace("states: [OPEN]", "states: [OPEN], labels: [$label]");
            }
        }
        if let Some(cursor) = &req.cursor {
            if req.number.is_some() {
                return Err(GithubError::InvalidInput("unexpected cursor".into()));
            }
            vars.push(GqlVar::Str("cursor", cursor));
        }
        let statement = format!("{query}\n{LISTING_FRAGMENT}");
        let data = match self
            .run_graphql_query(&statement, &vars, cancel.clone())
            .await
        {
            // Large diffs can exceed the gateway's time budget. Retry once,
            // preserving the same remote filters and cursor.
            Err(GithubError::CliFailed { stderr, .. })
                if req.number.is_none()
                    && ["HTTP 502", "HTTP 503", "HTTP 504"]
                        .iter()
                        .any(|v| stderr.contains(v)) =>
            {
                self.run_graphql_query(
                    &statement.replace("first: 20,", "first: 5,"),
                    &vars,
                    cancel.clone(),
                )
                .await?
            }
            result => result?,
        };
        let connection = if req.number.is_some() {
            let node = &data["repository"]["pullRequest"];
            let nodes: Vec<_> = node
                .as_object()
                .filter(|_| include_closed || node["state"] == "OPEN")
                .into_iter()
                .collect();
            serde_json::json!({"totalCount":nodes.len(),"nodes":nodes,"pageInfo":{"hasNextPage":false}})
        } else if expression.is_some() {
            data["search"].clone()
        } else {
            data["repository"]["pullRequests"].clone()
        };
        if connection.is_null() {
            return Err(GithubError::NotFound(repo.full_name()));
        }
        let viewer = data
            .pointer("/viewer/login")
            .and_then(Value::as_str)
            .ok_or_else(|| GithubError::ParseFailed("missing viewer".into()))?
            .to_owned();
        let total = connection["totalCount"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok());
        let page: RawConnection<RawOpenPr> = serde_json::from_value(connection)?;
        let next = if page.page_info.has_next_page {
            Some(
                page.page_info
                    .end_cursor
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| GithubError::ParseFailed("missing PR cursor".into()))?,
            )
        } else {
            None
        };
        let entries = self.listing_entries(repo, page.nodes, cancel).await?;
        Ok(OpenPrPage {
            viewer,
            total: total.unwrap_or(entries.len()),
            limited: expression.is_some() && total.is_some_and(|n| n > 1000),
            entries,
            next,
        })
    }

    async fn listing_entries(
        &self,
        repo: &GithubRepoSlug,
        nodes: Vec<Option<RawOpenPr>>,
        cancel: CancellationToken,
    ) -> Result<Vec<PrListing>, GithubError> {
        let mut entries = Vec::new();
        for mut node in nodes.into_iter().flatten() {
            let mut paths = Vec::new();
            let mut seen = std::collections::HashSet::new();
            while let Some(files) = node.files.take() {
                paths.extend(files.nodes.into_iter().flatten().map(|f| f.path));
                if !files.page_info.has_next_page {
                    break;
                }
                let cursor = files
                    .page_info
                    .end_cursor
                    .filter(|c| !c.is_empty() && seen.insert(c.clone()))
                    .ok_or_else(|| GithubError::ParseFailed("invalid file cursor".into()))?;
                let more = self
                    .run_graphql_query(
                        FILE_NAMES_QUERY,
                        &[
                            GqlVar::Str("owner", repo.owner()),
                            GqlVar::Str("name", repo.repo()),
                            GqlVar::Int("number", node.item.number),
                            GqlVar::Str("cursor", &cursor),
                        ],
                        cancel.clone(),
                    )
                    .await?;
                let pr = &more["repository"]["pullRequest"];
                if pr["headRefOid"] != node.head_ref_oid || pr["baseRefOid"] != node.base_ref_oid {
                    return Err(GithubError::ParseFailed(
                        "PR changed during file pagination".into(),
                    ));
                }
                node.files = Some(serde_json::from_value(pr["files"].clone())?);
            }
            let checks = checks_state(
                node.commits
                    .pointer("/nodes/0/commit/statusCheckRollup/state")
                    .and_then(Value::as_str),
            );
            let (labels, label_colors) = parse_labels(node.labels);
            entries.push(PrListing {
                author_name: node.item.author.as_ref().and_then(|a| a.name.clone()),
                summary: pr_summary(node.item)?,
                reviewers: parse_review_requests(node.review_requests),
                labels,
                label_colors,
                base_ref: node.base_ref_name,
                base_sha: node.base_ref_oid,
                head_ref: node.head_ref_name,
                head_sha: node.head_ref_oid,
                created_at: parse_rfc3339_unix_secs(&node.created_at)?,
                created_iso: node.created_at,
                mergeable: node.mergeable,
                review_decision: node.review_decision,
                additions: node.additions,
                deletions: node.deletions,
                paths,
                checks,
                comments: node.comments["totalCount"].as_i64().unwrap_or_default()
                    + node.reviews["totalCount"].as_i64().unwrap_or_default()
                    + node.review_threads["totalCount"]
                        .as_i64()
                        .unwrap_or_default(),
            });
        }
        Ok(entries)
    }

    /// Search indexing can omit ordinary conversation comments. Read a bounded
    /// activity window, including private events visible to the signed-in user.
    pub async fn participation_numbers(
        &self,
        repo: &GithubRepoSlug,
        viewer: &str,
        full: bool,
        cancel: CancellationToken,
    ) -> Result<std::collections::BTreeSet<u64>, GithubError> {
        if viewer.is_empty()
            || !viewer
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(GithubError::InvalidInput("invalid viewer login".into()));
        }
        let mut numbers = std::collections::BTreeSet::new();
        let slug = repo.full_name();
        for page in 1..=if full { 3 } else { 1 } {
            let spec = CliSpec::new(&self.config.bin)
                .args([
                    "api",
                    &format!("users/{viewer}/events?per_page=100&page={page}"),
                ])
                .timeout(self.config.timeout)
                .kill_grace(self.config.kill_grace);
            let (body, _) = self.read_api(spec, cancel.clone()).await?;
            let events: Vec<Value> = serde_json::from_slice(&body)?;
            for event in &events {
                if !event["actor"]["login"]
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case(viewer))
                    || !event["repo"]["name"]
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case(&slug))
                {
                    continue;
                }
                let payload = &event["payload"];
                let number = match event["type"].as_str() {
                    Some("IssueCommentEvent") => payload["issue"]["number"].as_u64(),
                    Some("PullRequestReviewEvent" | "PullRequestReviewCommentEvent") => payload
                        ["pull_request"]["number"]
                        .as_u64()
                        .or_else(|| payload["number"].as_u64()),
                    _ => None,
                };
                if let Some(n) = number.filter(|&n| n > 0 && i32::try_from(n).is_ok()) {
                    numbers.insert(n);
                }
            }
            if events.len() < 100 {
                break;
            }
        }
        Ok(numbers)
    }

    /// IssueCommentEvent also covers ordinary issues. Resolving the union
    /// directly avoids both search indexing and a request per comment.
    pub async fn participation_listings(
        &self,
        repo: &GithubRepoSlug,
        viewer: &str,
        numbers: &[u64],
        cancel: CancellationToken,
    ) -> Result<Vec<PrListing>, GithubError> {
        let mut entries = Vec::new();
        for batch in numbers.chunks(20) {
            let fields = batch
                .iter()
                .map(|n| format!("p{n}:issueOrPullRequest(number:{n}){{...Listing}}"))
                .collect::<Vec<_>>()
                .join(" ");
            let query = format!("query CorantoParticipation($owner:String!,$name:String!){{viewer{{login}} repository(owner:$owner,name:$name){{{fields}}}}}\n{LISTING_FRAGMENT}");
            let data = self
                .run_graphql_query(
                    &query,
                    &[
                        GqlVar::Str("owner", repo.owner()),
                        GqlVar::Str("name", repo.repo()),
                    ],
                    cancel.clone(),
                )
                .await?;
            if data["viewer"]["login"] != viewer {
                return Err(GithubError::InvalidInput(
                    "GitHub viewer changed during sync".into(),
                ));
            }
            let mut nodes = Vec::new();
            for n in batch {
                let node = &data["repository"][format!("p{n}")];
                if node["state"] == "OPEN" && node["number"] == *n {
                    nodes.push(Some(serde_json::from_value(node.clone())?));
                }
            }
            entries.extend(self.listing_entries(repo, nodes, cancel.clone()).await?);
        }
        Ok(entries)
    }

    /// Fetch only lifecycle changes for cached rows absent from the open pages.
    pub async fn terminal_pr_states(
        &self,
        repo: &GithubRepoSlug,
        numbers: &[u64],
        cancel: CancellationToken,
    ) -> Result<Vec<(u64, String, i64)>, GithubError> {
        let mut changes = Vec::new();
        for batch in numbers.chunks(50) {
            // Only typed numbers are interpolated. Owner and name remain variables.
            let fields = batch
                .iter()
                .map(|n| format!("p{n}:pullRequest(number:{n}){{state updatedAt}}"))
                .collect::<Vec<_>>()
                .join(" ");
            let query=format!("query CorantoCachedStates($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}");
            let data = self
                .run_graphql_query(
                    &query,
                    &[
                        GqlVar::Str("owner", repo.owner()),
                        GqlVar::Str("name", repo.repo()),
                    ],
                    cancel.clone(),
                )
                .await?;
            for &number in batch {
                let node = &data["repository"][format!("p{number}")];
                if let Some(state @ ("CLOSED" | "MERGED")) = node["state"].as_str() {
                    let updated =
                        parse_rfc3339_unix_secs(node["updatedAt"].as_str().unwrap_or_default())?;
                    changes.push((number, state.to_ascii_lowercase(), updated));
                }
            }
        }
        Ok(changes)
    }

    /// Reconcile a previously open PR without pulling its discussion or patch.
    pub async fn pr_state(
        &self,
        repo: &GithubRepoSlug,
        number: u64,
        cancel: CancellationToken,
    ) -> Result<String, GithubError> {
        let data = self.run_graphql_query(
            "query CorantoPrState($owner: String!, $name: String!, $number: Int!) { repository(owner:$owner,name:$name) { pullRequest(number:$number) { state } } }",
            &[GqlVar::Str("owner",repo.owner()),GqlVar::Str("name",repo.repo()),GqlVar::Int("number",number)], cancel
        ).await?;
        data.pointer("/repository/pullRequest/state")
            .and_then(Value::as_str)
            .map(str::to_lowercase)
            .ok_or_else(|| GithubError::NotFound(format!("{repo}#{number}")))
    }

    /// Lists pull requests using read-only `gh pr list`, optionally passing `--search <query>`.
    pub async fn list_pull_requests_with_search(
        &self,
        repo: &GithubRepoSlug,
        search_query: Option<&str>,
        limit: u32,
        cancel: CancellationToken,
    ) -> Result<Vec<PullRequestSummary>, GithubError> {
        let normalized_search = search_query.map(str::trim).filter(|s| !s.is_empty());
        let state_flag = if normalized_search.is_some_and(query_specifies_state) {
            "all"
        } else {
            "open"
        };
        let clamped = limit.clamp(1, 1000);
        let mut spec = CliSpec::new(&self.config.bin)
            .args([
                "pr",
                "list",
                "-R",
                &repo.full_name(),
                "--state",
                state_flag,
                "--limit",
                &clamped.to_string(),
                "--json",
                "number,title,state,isDraft,author,updatedAt",
            ])
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);

        if let Some(raw) = normalized_search {
            if raw.len() > MAX_PR_SEARCH_QUERY_LEN || raw.chars().any(char::is_control) {
                return Err(GithubError::InvalidInput(format!(
                    "invalid GitHub PR search query `{raw}`"
                )));
            }
            // Pass `--search=<query>` as a single argv token so leading negation
            // qualifiers like `-is:draft -label:wip` are never parsed as CLI flags.
            spec = spec.args([&format!("--search={raw}")]);
        }

        let output = self.runner.run_checked_with_cancel(&spec, cancel).await?;
        parse_pr_list_output(&output.stdout)
    }

    /// Lists open pull requests authored by `@me` using read-only `gh pr list --author @me`.
    pub async fn list_authored_open_pull_requests(
        &self,
        repo: &GithubRepoSlug,
        limit: u32,
        cancel: CancellationToken,
    ) -> Result<Vec<PullRequestSummary>, GithubError> {
        let clamped = limit.clamp(1, 1000);
        let spec = CliSpec::new(&self.config.bin)
            .args([
                "pr",
                "list",
                "-R",
                &repo.full_name(),
                "--state",
                "open",
                "--author",
                "@me",
                "--limit",
                &clamped.to_string(),
                "--json",
                "number,title,state,isDraft,author,updatedAt",
            ])
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);
        let output = self.runner.run_checked_with_cancel(&spec, cancel).await?;
        parse_pr_list_output(&output.stdout)
    }

    /// Lists open pull requests where review is requested from `@me` using
    /// read-only `gh pr list --search=review-requested:@me`.
    pub async fn list_review_requested_open_pull_requests(
        &self,
        repo: &GithubRepoSlug,
        limit: u32,
        cancel: CancellationToken,
    ) -> Result<Vec<PullRequestSummary>, GithubError> {
        self.list_pull_requests_with_search(repo, Some("review-requested:@me"), limit, cancel)
            .await
    }

    /// Fetches a complete pull request snapshot (metadata, commits, review threads,
    /// issue comments, CI checks, and unified diff) using strictly read-only `gh` commands.
    pub async fn fetch_pull_request(
        &self,
        repo: &GithubRepoSlug,
        pr_number: u64,
        cancel: CancellationToken,
    ) -> Result<FetchedPullRequest, GithubError> {
        self.fetch_with_cached_diff(repo, pr_number, None, cancel)
            .await
    }

    pub async fn fetch_with_cached_diff(
        &self,
        repo: &GithubRepoSlug,
        pr_number: u64,
        cached: Option<coranto_db::PrDiffRecord>,
        cancel: CancellationToken,
    ) -> Result<FetchedPullRequest, GithubError> {
        if pr_number == 0 {
            return Err(GithubError::InvalidInput(
                "pull request number must be > 0".to_owned(),
            ));
        }

        let core_data = self
            .run_graphql_query(
                PR_CORE_QUERY,
                &[
                    GqlVar::Str("owner", repo.owner()),
                    GqlVar::Str("name", repo.repo()),
                    GqlVar::Int("number", pr_number),
                ],
                cancel.clone(),
            )
            .await?;
        let pr_val = core_data
            .pointer("/repository/pullRequest")
            .filter(|v| !v.is_null())
            .ok_or_else(|| {
                GithubError::NotFound(format!("pull request {repo}#{pr_number} not found"))
            })?;
        let pr: RawPullRequest = serde_json::from_value(pr_val.clone())
            .map_err(|err| GithubError::ParseFailed(format!("invalid PR payload: {err}")))?;
        if pr.number != pr_number {
            return Err(GithubError::ParseFailed(format!(
                "expected PR #{pr_number}, got #{}",
                pr.number
            )));
        }

        let mut commits = parse_commits_nodes(pr.commits.nodes)?;
        let mut commits_page = pr.commits.page_info;
        self.paginate_connection("commits", &mut commits_page, &mut commits, |cursor| {
            let cancel = cancel.clone();
            async move {
                let data = self
                    .run_graphql_query(
                        PR_COMMITS_PAGE_QUERY,
                        &[
                            GqlVar::Str("owner", repo.owner()),
                            GqlVar::Str("name", repo.repo()),
                            GqlVar::Int("number", pr_number),
                            GqlVar::Str("cursor", &cursor),
                        ],
                        cancel,
                    )
                    .await?;
                let conn: RawConnection<RawCommitNode> =
                    parse_pointer(&data, "/repository/pullRequest/commits")?;
                Ok((parse_commits_nodes(conn.nodes)?, conn.page_info))
            }
        })
        .await?;

        let mut reviews = parse_reviews(pr.reviews.nodes)?;
        let mut reviews_page = pr.reviews.page_info;
        self.paginate_connection("reviews", &mut reviews_page, &mut reviews, |cursor| {
            let cancel = cancel.clone();
            async move {
                let data = self
                    .run_graphql_query(
                        PR_REVIEWS_PAGE_QUERY,
                        &[
                            GqlVar::Str("owner", repo.owner()),
                            GqlVar::Str("name", repo.repo()),
                            GqlVar::Int("number", pr_number),
                            GqlVar::Str("cursor", &cursor),
                        ],
                        cancel,
                    )
                    .await?;
                let conn: RawConnection<RawReview> =
                    parse_pointer(&data, "/repository/pullRequest/reviews")?;
                Ok((parse_reviews(conn.nodes)?, conn.page_info))
            }
        })
        .await?;

        let mut raw_threads: Vec<RawReviewThread> =
            pr.review_threads.nodes.into_iter().flatten().collect();
        let mut threads_page = pr.review_threads.page_info;
        self.paginate_connection(
            "reviewThreads",
            &mut threads_page,
            &mut raw_threads,
            |cursor| {
                let cancel = cancel.clone();
                async move {
                    let data = self
                        .run_graphql_query(
                            PR_THREADS_PAGE_QUERY,
                            &[
                                GqlVar::Str("owner", repo.owner()),
                                GqlVar::Str("name", repo.repo()),
                                GqlVar::Int("number", pr_number),
                                GqlVar::Str("cursor", &cursor),
                            ],
                            cancel,
                        )
                        .await?;
                    let conn: RawConnection<RawReviewThread> =
                        parse_pointer(&data, "/repository/pullRequest/reviewThreads")?;
                    Ok((conn.nodes.into_iter().flatten().collect(), conn.page_info))
                }
            },
        )
        .await?;

        let mut review_threads = Vec::with_capacity(raw_threads.len());
        for raw_thread in raw_threads {
            let mut comments = parse_review_comments(raw_thread.comments.nodes)?;
            let mut comments_page = raw_thread.comments.page_info;
            let thread_id = raw_thread.id.clone();
            self.paginate_connection(
                "reviewThread.comments",
                &mut comments_page,
                &mut comments,
                |cursor| {
                    let cancel = cancel.clone();
                    let tid = thread_id.clone();
                    async move {
                        let data = self
                            .run_graphql_query(
                                PR_THREAD_COMMENTS_PAGE_QUERY,
                                &[
                                    GqlVar::Str("threadId", &tid),
                                    GqlVar::Str("cursor", &cursor),
                                ],
                                cancel,
                            )
                            .await?;
                        let conn: RawConnection<RawReviewComment> =
                            parse_pointer(&data, "/node/comments")?;
                        Ok((parse_review_comments(conn.nodes)?, conn.page_info))
                    }
                },
            )
            .await?;

            // Preserve line anchors for outdated threads by falling back to
            // `originalLine` / `originalStartLine` only when `line` is null.
            let (start_line, line) = if raw_thread.line.is_some() {
                (raw_thread.start_line, raw_thread.line)
            } else {
                (
                    raw_thread.start_line.or(raw_thread.original_start_line),
                    raw_thread.original_line,
                )
            };

            review_threads.push(FetchedReviewThread {
                id: raw_thread.id,
                path: raw_thread.path,
                diff_side: raw_thread.diff_side,
                start_line,
                line,
                is_resolved: raw_thread.is_resolved,
                is_outdated: raw_thread.is_outdated,
                comments,
            });
        }

        let mut issue_comments = parse_issue_comments(pr.comments.nodes)?;
        let mut issue_page = pr.comments.page_info;
        self.paginate_connection("comments", &mut issue_page, &mut issue_comments, |cursor| {
            let cancel = cancel.clone();
            async move {
                let data = self
                    .run_graphql_query(
                        PR_ISSUE_COMMENTS_PAGE_QUERY,
                        &[
                            GqlVar::Str("owner", repo.owner()),
                            GqlVar::Str("name", repo.repo()),
                            GqlVar::Int("number", pr_number),
                            GqlVar::Str("cursor", &cursor),
                        ],
                        cancel,
                    )
                    .await?;
                let conn: RawConnection<RawIssueComment> =
                    parse_pointer(&data, "/repository/pullRequest/comments")?;
                Ok((parse_issue_comments(conn.nodes)?, conn.page_info))
            }
        })
        .await?;

        let (mut checks, mut checks_page) =
            extract_checks_rollup(pr.status_check_rollup, !commits.is_empty())?;
        self.paginate_connection(
            "statusCheckRollup.contexts",
            &mut checks_page,
            &mut checks,
            |cursor| {
                let cancel = cancel.clone();
                async move {
                    let data = self
                        .run_graphql_query(
                            PR_CHECKS_PAGE_QUERY,
                            &[
                                GqlVar::Str("owner", repo.owner()),
                                GqlVar::Str("name", repo.repo()),
                                GqlVar::Int("number", pr_number),
                                GqlVar::Str("cursor", &cursor),
                            ],
                            cancel,
                        )
                        .await?;
                    let rollup: RawStatusRollupCommits =
                        parse_pointer(&data, "/repository/pullRequest/statusCheckRollup")?;
                    extract_checks_rollup(rollup, true)
                }
            },
        )
        .await?;

        let raw_diff = match cached {
            Some(diff) if diff.head_sha == pr.head_ref_oid && diff.base_sha == pr.base_ref_oid => {
                diff.raw_diff
            }
            _ => self.fetch_pr_diff(repo, pr_number, cancel.clone()).await?,
        };

        // Re-verify baseRefOid and headRefOid after fetching paginated pages and
        // unified diff so a concurrent push cannot mix snapshots under the old SHA.
        let snapshot_data = self
            .run_graphql_query(
                PR_SNAPSHOT_QUERY,
                &[
                    GqlVar::Str("owner", repo.owner()),
                    GqlVar::Str("name", repo.repo()),
                    GqlVar::Int("number", pr_number),
                ],
                cancel,
            )
            .await?;
        let snapshot: RawPrSnapshot = parse_pointer(&snapshot_data, "/repository/pullRequest")?;
        if snapshot.base_ref_oid != pr.base_ref_oid || snapshot.head_ref_oid != pr.head_ref_oid {
            return Err(GithubError::SnapshotMismatch(Box::new(
                SnapshotMismatchDetails {
                    repo: repo.full_name(),
                    number: pr_number,
                    expected_base: pr.base_ref_oid,
                    expected_head: pr.head_ref_oid,
                    actual_base: snapshot.base_ref_oid,
                    actual_head: snapshot.head_ref_oid,
                },
            )));
        }

        let ci_summary = summarize_checks(&checks);
        let approval_count = compute_approval_count(&reviews);
        let (labels, label_colors) = parse_labels(pr.labels);
        let review_requests = parse_review_requests(pr.review_requests);
        let review_decision = pr
            .review_decision
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let (author_login, author_name) = match pr.author {
            Some(a) => (a.login.unwrap_or_else(|| "ghost".to_owned()), a.name),
            None => ("ghost".to_owned(), None),
        };

        Ok(FetchedPullRequest {
            repo: repo.clone(),
            number: pr.number,
            title: pr.title,
            body: pr.body,
            state: pr.state,
            is_draft: pr.is_draft,
            author_login,
            author_name,
            base_ref: pr.base_ref_name,
            base_sha: pr.base_ref_oid,
            head_ref: pr.head_ref_name,
            head_sha: pr.head_ref_oid,
            mergeable: pr.mergeable,
            review_decision,
            additions: pr.additions,
            deletions: pr.deletions,
            labels,
            label_colors,
            review_requests,
            approval_count,
            created_at: parse_rfc3339_unix_secs(&pr.created_at)?,
            updated_at: parse_rfc3339_unix_secs(&pr.updated_at)?,
            commits,
            raw_diff,
            reviews,
            review_threads,
            issue_comments,
            checks,
            ci_summary,
        })
    }

    /// Fetches the raw unified diff via strictly read-only `gh pr diff`.
    pub async fn fetch_pr_diff(
        &self,
        repo: &GithubRepoSlug,
        pr_number: u64,
        cancel: CancellationToken,
    ) -> Result<String, GithubError> {
        let spec = CliSpec::new(&self.config.bin)
            .args([
                "pr",
                "diff",
                &pr_number.to_string(),
                "-R",
                &repo.full_name(),
                "--color",
                "never",
            ])
            .env_remove("CLICOLOR_FORCE")
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);

        let output = self
            .runner
            .run_checked_with_cancel(&spec, cancel)
            .await
            .map_err(|error| {
                let error = GithubError::from(error);
                if let Some(budget) = &self.budget {
                    if matches!(error, GithubError::RateLimited(_)) {
                        budget.limited("");
                    }
                }
                error
            })?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    // REST and GraphQL share secondary rate-limit backoff. Only GraphQL
    // queries reserve points and update the reported GraphQL quota.
    async fn read_api(
        &self,
        mut spec: CliSpec,
        cancel: CancellationToken,
    ) -> Result<(Vec<u8>, String), GithubError> {
        if self.budget.is_some() {
            spec = spec.args(["--include"]);
        }
        let mut output = self
            .runner
            .run_checked_with_cancel(&spec, cancel)
            .await
            .map_err(|mut error| {
                let mut headers = String::new();
                if let (Some(_), coranto_cli::CliError::NonZeroExit { stdout, .. }) =
                    (&self.budget, &mut error)
                {
                    headers = strip_headers(stdout);
                }
                let error = GithubError::from(error);
                if let Some(budget) = &self.budget {
                    if matches!(error, GithubError::RateLimited(_))
                        || headers.contains(" 429 ")
                        || headers
                            .to_ascii_lowercase()
                            .contains("x-ratelimit-remaining: 0")
                        || headers.to_ascii_lowercase().contains("retry-after:")
                    {
                        budget.limited(&headers);
                    }
                }
                error
            })?;
        let headers = strip_headers(&mut output.stdout);
        Ok((output.stdout, headers))
    }

    async fn run_graphql_query(
        &self,
        query: &str,
        vars: &[GqlVar<'_>],
        cancel: CancellationToken,
    ) -> Result<Value, GithubError> {
        // Hard guard ensuring only read-only GraphQL queries are ever dispatched.
        if !query.trim_start().starts_with("query ")
            || query.to_ascii_lowercase().contains("mutation ")
        {
            return Err(GithubError::InvalidInput(
                "only read-only GraphQL queries are permitted".to_owned(),
            ));
        }

        let metered;
        let query = if let Some(budget) = &self.budget {
            budget.reserve()?;
            metered = query.replacen('{', "{ rateLimit { cost limit remaining resetAt } ", 1);
            metered.as_str()
        } else {
            query
        };
        let mut spec = CliSpec::new(&self.config.bin)
            .args(["api", "graphql", "-f", &format!("query={query}")])
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);

        // Use `-f` for all string variables so values like "123", "true", or
        // "null" are never coerced into non-string GraphQL scalars. Use `-F`
        // strictly for typed non-string variables such as `$number: Int!`.
        for var in vars {
            match *var {
                GqlVar::Str(key, value) => {
                    spec = spec.args(["-f", &format!("{key}={value}")]);
                }
                GqlVar::Int(key, value) => {
                    spec = spec.args(["-F", &format!("{key}={value}")]);
                }
            }
        }

        let (body, headers) = self.read_api(spec, cancel).await?;
        let resp: RawGraphQlResponse = serde_json::from_slice(&body)
            .map_err(|err| GithubError::ParseFailed(format!("invalid GraphQL JSON: {err}")))?;
        if let Some(first) = resp.errors.and_then(|errors| errors.into_iter().next()) {
            let error = classify_graphql_error(first.kind.as_deref(), &first.message);
            if let Some(budget) = &self.budget {
                if matches!(error, GithubError::RateLimited(_)) {
                    budget.limited(&headers);
                }
            }
            return Err(error);
        }
        if let (Some(budget), Some(data)) = (&self.budget, &resp.data) {
            budget.observe(&data["rateLimit"]);
        }
        resp.data
            .ok_or_else(|| GithubError::ParseFailed("GraphQL response missing `data`".to_owned()))
    }

    async fn paginate_connection<T, F, Fut>(
        &self,
        resource: &'static str,
        page_info: &mut PageInfo,
        items: &mut Vec<T>,
        mut fetch_next: F,
    ) -> Result<(), GithubError>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = Result<(Vec<T>, PageInfo), GithubError>>,
    {
        let mut pages_fetched = 1usize;
        let mut last_cursor: Option<String> = None;

        while page_info.has_next_page {
            if pages_fetched >= self.config.max_pages {
                return Err(GithubError::PaginationLimitExceeded {
                    resource,
                    max_pages: self.config.max_pages,
                });
            }
            let Some(cursor) = page_info.end_cursor.clone().filter(|c| !c.is_empty()) else {
                return Err(GithubError::ParseFailed(format!(
                    "missing endCursor for paginated `{resource}`"
                )));
            };
            if last_cursor.as_deref() == Some(cursor.as_str()) {
                return Err(GithubError::PaginationLimitExceeded {
                    resource,
                    max_pages: self.config.max_pages,
                });
            }
            last_cursor = Some(cursor.clone());
            let (more, next_page) = fetch_next(cursor).await?;
            items.extend(more);
            *page_info = next_page;
            pages_fetched += 1;
        }
        Ok(())
    }
}

fn parse_pr_list_output(bytes: &[u8]) -> Result<Vec<PullRequestSummary>, GithubError> {
    let raw_items: Vec<RawPrListItem> = serde_json::from_slice(bytes)?;
    raw_items.into_iter().map(pr_summary).collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOpenPr {
    created_at: String,
    head_ref_oid: String,
    base_ref_oid: String,
    head_ref_name: String,
    base_ref_name: String,
    mergeable: Option<String>,
    review_decision: Option<String>,
    additions: i64,
    deletions: i64,
    labels: RawOptionalNodes<RawLabel>,
    files: Option<RawConnection<RawPath>>,
    comments: Value,
    #[serde(default)]
    reviews: Value,
    #[serde(default)]
    review_threads: Value,
    commits: Value,
    #[serde(flatten)]
    item: RawPrListItem,
    review_requests: RawOptionalNodes<RawReviewRequest>,
}

#[derive(Debug, Deserialize)]
struct RawPath {
    path: String,
}

fn pr_summary(item: RawPrListItem) -> Result<PullRequestSummary, GithubError> {
    Ok(PullRequestSummary {
        number: item.number,
        title: item.title,
        state: item.state,
        is_draft: item.is_draft,
        author_login: item
            .author
            .and_then(|a| a.login)
            .unwrap_or_else(|| "ghost".to_owned()),
        updated_at: parse_rfc3339_unix_secs(&item.updated_at)?,
    })
}

fn normalize_label_color(color: Option<&str>) -> Option<String> {
    let hex = color?.trim().trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_owned())
}

fn parse_labels(
    conn: RawOptionalNodes<RawLabel>,
) -> (Vec<String>, std::collections::BTreeMap<String, String>) {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut colors = std::collections::BTreeMap::new();
    for node in conn.nodes.into_iter().flatten() {
        let name = node.name.trim();
        if !name.is_empty() && seen.insert(name.to_owned()) {
            if let Some(color) = normalize_label_color(node.color.as_deref()) {
                colors.insert(name.to_owned(), color);
            }
            out.push(name.to_owned());
        }
    }
    (out, colors)
}

fn parse_review_requests(conn: RawOptionalNodes<RawReviewRequest>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for node in conn.nodes.into_iter().flatten() {
        let Some(reviewer) = node.requested_reviewer else {
            continue;
        };
        let ident = reviewer
            .login
            .or(reviewer.slug)
            .or(reviewer.name)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(id) = ident {
            if seen.insert(id.to_ascii_lowercase()) {
                out.push(id);
            }
        }
    }
    out
}

fn query_specifies_state(query: &str) -> bool {
    query.split_whitespace().any(|tok| {
        let lower = tok.to_ascii_lowercase();
        let stripped = lower.trim_matches(|c| matches!(c, '(' | ')' | '"'));
        matches!(stripped, "is:closed" | "is:merged" | "is:open") || stripped.starts_with("state:")
    })
}

fn parse_pointer<T: for<'de> Deserialize<'de>>(
    data: &Value,
    pointer: &str,
) -> Result<T, GithubError> {
    let val = data
        .pointer(pointer)
        .ok_or_else(|| GithubError::ParseFailed(format!("missing GraphQL path `{pointer}`")))?;
    serde_json::from_value(val.clone())
        .map_err(|err| GithubError::ParseFailed(format!("invalid `{pointer}` payload: {err}")))
}

fn parse_commits_nodes(
    nodes: Vec<Option<RawCommitNode>>,
) -> Result<Vec<FetchedPrCommit>, GithubError> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes.into_iter().flatten() {
        let c = node.commit;
        let (author_name, author_email) = match c.author {
            Some(a) => (a.name.unwrap_or_default(), a.email),
            None => (String::new(), None),
        };
        out.push(FetchedPrCommit {
            oid: c.oid,
            headline: c.message_headline,
            body: c.message_body,
            author_name,
            author_email,
            committed_at: parse_rfc3339_unix_secs(&c.committed_date)?,
        });
    }
    Ok(out)
}

fn parse_reviews(nodes: Vec<Option<RawReview>>) -> Result<Vec<FetchedReview>, GithubError> {
    let mut out = Vec::new();
    for r in nodes.into_iter().flatten() {
        let state_upper = r.state.to_ascii_uppercase();
        let body_trimmed = r.body.trim();
        let keep = match state_upper.as_str() {
            "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED" => true,
            "COMMENTED" => !body_trimmed.is_empty(),
            _ => false,
        };
        if !keep {
            continue;
        }
        let submitted_at = match r.submitted_at {
            Some(ref s) if !s.trim().is_empty() => Some(parse_rfc3339_unix_secs(s)?),
            _ => None,
        };
        out.push(FetchedReview {
            id: r.id,
            database_id: r.database_id,
            author_login: r
                .author
                .and_then(|a| a.login)
                .unwrap_or_else(|| "ghost".to_owned()),
            body: r.body,
            state: state_upper,
            submitted_at,
            created_at: parse_rfc3339_unix_secs(&r.created_at)?,
            updated_at: parse_rfc3339_unix_secs(&r.updated_at)?,
            commit_oid: r.commit.map(|c| c.oid),
            url: r.url,
        });
    }
    Ok(out)
}

fn parse_review_comments(
    nodes: Vec<Option<RawReviewComment>>,
) -> Result<Vec<FetchedReviewComment>, GithubError> {
    let mut out = Vec::with_capacity(nodes.len());
    for c in nodes.into_iter().flatten() {
        out.push(FetchedReviewComment {
            id: c.id,
            comment_url: c.url,
            review_url: c.pull_request_review.as_ref().and_then(|r| r.url.clone()),
            review_id: c.pull_request_review.map(|r| r.id),
            diff_hunk: c.diff_hunk,
            reply_to_id: c.reply_to.map(|r| r.id),
            author_login: c
                .author
                .and_then(|a| a.login)
                .unwrap_or_else(|| "ghost".to_owned()),
            body: c.body,
            created_at: parse_rfc3339_unix_secs(&c.created_at)?,
            updated_at: parse_rfc3339_unix_secs(&c.updated_at)?,
        });
    }
    Ok(out)
}

fn parse_issue_comments(
    nodes: Vec<Option<RawIssueComment>>,
) -> Result<Vec<FetchedIssueComment>, GithubError> {
    let mut out = Vec::with_capacity(nodes.len());
    for c in nodes.into_iter().flatten() {
        out.push(FetchedIssueComment {
            id: c.id,
            author_login: c
                .author
                .and_then(|a| a.login)
                .unwrap_or_else(|| "ghost".to_owned()),
            body: c.body,
            created_at: parse_rfc3339_unix_secs(&c.created_at)?,
            updated_at: parse_rfc3339_unix_secs(&c.updated_at)?,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
enum GqlVar<'a> {
    Str(&'a str, &'a str),
    Int(&'a str, u64),
}

fn empty_page_info() -> PageInfo {
    PageInfo {
        has_next_page: false,
        end_cursor: None,
    }
}

fn extract_checks_rollup(
    rollup: RawStatusRollupCommits,
    expect_commit_node: bool,
) -> Result<(Vec<FetchedCheck>, PageInfo), GithubError> {
    let Some(node) = rollup.nodes.into_iter().flatten().next() else {
        if expect_commit_node {
            return Err(GithubError::ParseFailed(
                "missing commit node in `statusCheckRollup`".to_owned(),
            ));
        }
        return Ok((Vec::new(), empty_page_info()));
    };
    let Some(status_rollup) = node.commit.status_check_rollup else {
        return Ok((Vec::new(), empty_page_info()));
    };
    let page_info = status_rollup.contexts.page_info;
    let mut checks = Vec::with_capacity(status_rollup.contexts.nodes.len());
    for ctx in status_rollup.contexts.nodes.into_iter().flatten() {
        match ctx.typename.as_str() {
            "CheckRun" => {
                let name = ctx.name.unwrap_or_default();
                let id = ctx.id.unwrap_or_else(|| format!("checkrun:{name}"));
                let ts_raw = ctx.completed_at.or(ctx.started_at);
                let updated_at = match ts_raw {
                    Some(raw) => parse_rfc3339_unix_secs(&raw)?,
                    None => 0,
                };
                checks.push(FetchedCheck {
                    external_check_id: id,
                    name,
                    status: ctx.status.unwrap_or_default().to_ascii_lowercase(),
                    conclusion: ctx.conclusion.map(|c| c.to_ascii_lowercase()),
                    details_url: ctx.details_url,
                    updated_at,
                });
            }
            "StatusContext" => {
                let name = ctx.context.unwrap_or_default();
                let id = ctx.id.unwrap_or_else(|| format!("status:{name}"));
                let state = ctx.state.unwrap_or_default().to_ascii_lowercase();
                let (status, conclusion) = match state.as_str() {
                    "success" => ("completed".to_owned(), Some("success".to_owned())),
                    "failure" => ("completed".to_owned(), Some("failure".to_owned())),
                    "error" => ("completed".to_owned(), Some("error".to_owned())),
                    "pending" | "expected" => ("in_progress".to_owned(), None),
                    other => ("completed".to_owned(), Some(other.to_owned())),
                };
                let updated_at = match ctx.created_at {
                    Some(raw) => parse_rfc3339_unix_secs(&raw)?,
                    None => 0,
                };
                checks.push(FetchedCheck {
                    external_check_id: id,
                    name,
                    status,
                    conclusion,
                    details_url: ctx.target_url,
                    updated_at,
                });
            }
            _ => {}
        }
    }
    Ok((checks, page_info))
}

#[derive(Debug, Deserialize)]
struct RawGraphQlResponse {
    data: Option<Value>,
    errors: Option<Vec<RawGraphQlError>>,
}

#[derive(Debug, Deserialize)]
struct RawGraphQlError {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConnection<T> {
    page_info: PageInfo,
    nodes: Vec<Option<T>>,
}

impl<T> Default for RawConnection<T> {
    fn default() -> Self {
        Self {
            page_info: PageInfo::default(),
            nodes: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPrSnapshot {
    base_ref_oid: String,
    head_ref_oid: String,
}

#[derive(Debug, Deserialize)]
struct RawAuthor {
    login: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawCommitAuthor {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPrListItem {
    number: u64,
    title: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    author: Option<RawAuthor>,
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct RawOptionalNodes<T> {
    #[serde(default)]
    nodes: Vec<Option<T>>,
}

impl<T> Default for RawOptionalNodes<T> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawLabel {
    name: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReviewRequest {
    requested_reviewer: Option<RawRequestedReviewer>,
}

#[derive(Debug, Deserialize)]
struct RawRequestedReviewer {
    login: Option<String>,
    slug: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPullRequest {
    number: u64,
    title: String,
    #[serde(default)]
    body: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    base_ref_name: String,
    base_ref_oid: String,
    head_ref_name: String,
    head_ref_oid: String,
    mergeable: Option<String>,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    labels: RawOptionalNodes<RawLabel>,
    #[serde(default)]
    review_requests: RawOptionalNodes<RawReviewRequest>,
    created_at: String,
    updated_at: String,
    author: Option<RawAuthor>,
    commits: RawConnection<RawCommitNode>,
    #[serde(default)]
    reviews: RawConnection<RawReview>,
    review_threads: RawConnection<RawReviewThread>,
    comments: RawConnection<RawIssueComment>,
    status_check_rollup: RawStatusRollupCommits,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReview {
    id: String,
    database_id: Option<i64>,
    author: Option<RawAuthor>,
    #[serde(default)]
    body: String,
    state: String,
    submitted_at: Option<String>,
    created_at: String,
    updated_at: String,
    commit: Option<RawReviewCommit>,
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawReviewCommit {
    oid: String,
}

#[derive(Debug, Deserialize)]
struct RawCommitNode {
    commit: RawCommit,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommit {
    oid: String,
    #[serde(default)]
    message_headline: String,
    #[serde(default)]
    message_body: String,
    committed_date: String,
    author: Option<RawCommitAuthor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReviewThread {
    id: String,
    path: Option<String>,
    diff_side: Option<String>,
    start_line: Option<i64>,
    original_start_line: Option<i64>,
    line: Option<i64>,
    original_line: Option<i64>,
    #[serde(default)]
    is_resolved: bool,
    #[serde(default)]
    is_outdated: bool,
    comments: RawConnection<RawReviewComment>,
}

#[derive(Debug, Deserialize)]
struct RawReplyRef {
    url: Option<String>,
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReviewComment {
    url: Option<String>,
    id: String,
    #[serde(default)]
    body: String,
    created_at: String,
    updated_at: String,
    author: Option<RawAuthor>,
    reply_to: Option<RawReplyRef>,
    pull_request_review: Option<RawReplyRef>,
    diff_hunk: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssueComment {
    id: String,
    #[serde(default)]
    body: String,
    created_at: String,
    updated_at: String,
    author: Option<RawAuthor>,
}

#[derive(Debug, Deserialize)]
struct RawStatusRollupCommits {
    #[serde(default)]
    nodes: Vec<Option<RawStatusRollupCommitNode>>,
}

#[derive(Debug, Deserialize)]
struct RawStatusRollupCommitNode {
    commit: RawStatusRollupCommit,
}

#[derive(Debug)]
struct RawStatusRollupCommit {
    status_check_rollup: Option<RawStatusRollup>,
}

impl<'de> Deserialize<'de> for RawStatusRollupCommit {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct CommitVisitor;

        impl<'de> serde::de::Visitor<'de> for CommitVisitor {
            type Value = RawStatusRollupCommit;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a commit object containing `statusCheckRollup`")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut status_check_rollup = None;
                let mut saw_field = false;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "statusCheckRollup" {
                        if saw_field {
                            return Err(serde::de::Error::duplicate_field("statusCheckRollup"));
                        }
                        // Explicit JSON `null` deserializes as `None` (no checks);
                        // a missing key fails the `saw_field` check below.
                        status_check_rollup = map.next_value()?;
                        saw_field = true;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                if !saw_field {
                    return Err(serde::de::Error::missing_field("statusCheckRollup"));
                }
                Ok(RawStatusRollupCommit {
                    status_check_rollup,
                })
            }
        }

        deserializer.deserialize_map(CommitVisitor)
    }
}

#[derive(Debug, Deserialize)]
struct RawStatusRollup {
    contexts: RawConnection<RawCheckContext>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCheckContext {
    #[serde(rename = "__typename")]
    typename: String,
    id: Option<String>,
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    details_url: Option<String>,
    completed_at: Option<String>,
    started_at: Option<String>,
    context: Option<String>,
    state: Option<String>,
    target_url: Option<String>,
    created_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_declared_vars(query: &str) -> BTreeSet<String> {
        let start = query.find('(').expect("query must declare variable list");
        let end = query[start..].find(')').expect("closing paren") + start;
        let header = &query[start + 1..end];
        let mut vars = BTreeSet::new();
        for part in header.split(',') {
            let trimmed = part.trim();
            if let Some(after_dollar) = trimmed.strip_prefix('$') {
                let name: String = after_dollar
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                assert!(!name.is_empty(), "empty variable name in `{trimmed}`");
                assert!(
                    vars.insert(name.clone()),
                    "duplicate variable `${name}` in query"
                );
            }
        }
        vars
    }

    fn extract_used_vars(query: &str) -> BTreeSet<String> {
        let body_start = query.find('{').expect("query body");
        let body = &query[body_start..];
        let bytes = body.as_bytes();
        let mut vars = BTreeSet::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'$' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start {
                    vars.insert(body[start..end].to_owned());
                }
                i = end;
            } else {
                i += 1;
            }
        }
        vars
    }

    #[test]
    fn page_filters_are_scoped_and_quoted() {
        let repo = GithubRepoSlug::parse("acme/llvm").unwrap();
        let mut req = PrPageRequest::default();
        assert_eq!(search_expression(&repo, &req).unwrap(), None);
        req.labels = vec!["clang:frontend".into()];
        assert_eq!(search_expression(&repo, &req).unwrap(), None);
        req.labels.push("a b".into());
        req.sort = Some("oldest".into());
        assert_eq!(
            search_expression(&repo, &req).unwrap().unwrap(),
            r#"repo:acme/llvm is:pr is:open label:"clang:frontend" label:"a b" sort:created-asc"#
        );
        req.author = Some("user repo:elsewhere".into());
        assert!(search_expression(&repo, &req).is_err());
    }

    #[test]
    fn graphql_queries_use_exactly_their_declared_variables() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "CorantoOpenPrs",
                OPEN_PRS_QUERY,
                &["owner", "name", "cursor"],
            ),
            ("CorantoSearch", SEARCH_PRS_QUERY, &["search", "cursor"]),
            (
                "CorantoLookup",
                LOOKUP_PR_QUERY,
                &["owner", "name", "number"],
            ),
            ("CorantoLabels", LABELS_QUERY, &["owner", "name", "cursor"]),
            ("CorantoPrCore", PR_CORE_QUERY, &["owner", "name", "number"]),
            (
                "CorantoPrSnapshot",
                PR_SNAPSHOT_QUERY,
                &["owner", "name", "number"],
            ),
            (
                "CorantoPrCommits",
                PR_COMMITS_PAGE_QUERY,
                &["owner", "name", "number", "cursor"],
            ),
            (
                "CorantoPrReviews",
                PR_REVIEWS_PAGE_QUERY,
                &["owner", "name", "number", "cursor"],
            ),
            (
                "CorantoPrThreads",
                PR_THREADS_PAGE_QUERY,
                &["owner", "name", "number", "cursor"],
            ),
            (
                "CorantoPrThreadComments",
                PR_THREAD_COMMENTS_PAGE_QUERY,
                &["threadId", "cursor"],
            ),
            (
                "CorantoPrIssueComments",
                PR_ISSUE_COMMENTS_PAGE_QUERY,
                &["owner", "name", "number", "cursor"],
            ),
            (
                "CorantoPrChecks",
                PR_CHECKS_PAGE_QUERY,
                &["owner", "name", "number", "cursor"],
            ),
        ];

        for (label, query, expected) in cases {
            let expected_set: BTreeSet<String> = expected.iter().map(|s| (*s).to_owned()).collect();
            let declared = extract_declared_vars(query);
            let used = extract_used_vars(query);
            assert_eq!(declared, expected_set, "{label}: declared vars mismatch");
            assert_eq!(used, expected_set, "{label}: used vars mismatch");
            assert_eq!(declared, used, "{label}: declared vs used vars mismatch");
        }
    }

    #[test]
    fn detects_state_qualifiers_in_pr_search_query() {
        assert!(query_specifies_state("is:closed author:@me"));
        assert!(query_specifies_state("is:merged"));
        assert!(query_specifies_state("is:open label:bug"));
        assert!(query_specifies_state("state:closed"));
        assert!(!query_specifies_state("author:@me label:riscv"));
        assert!(!query_specifies_state("fix timer"));
    }
}
