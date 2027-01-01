//! Authenticated repository icons. Only the daemon contacts GitHub, using a
//! validated owner from a connected repository, never a client-supplied URL.
use std::{
    collections::HashMap,
    future::Future,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use crate::{
    error::HttpError,
    handlers::{load_repo, require_mutation_auth, require_session},
    server::AppState,
};
use axum::{
    body::Bytes,
    extract::{Path as Param, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use coranto_core::ProtocolKind;
use coranto_github::GithubRepoSlug;
use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use tokio::{fs, sync::Mutex, time::Instant};

const TTL: Duration = Duration::from_secs(7 * 86400);
const RETRY: Duration = Duration::from_secs(60);
const MAX_BYTES: usize = 2 * 1024 * 1024;

type Gate = Arc<Mutex<Option<Instant>>>;
#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<Mutex<HashMap<String, Gate>>>);

fn home(state: &AppState) -> Result<&Path, HttpError> {
    state.sandbox_config.coranto_home.as_deref().ok_or_else(|| {
        HttpError::service_unavailable("no_state_dir", "No persistent state directory")
    })
}

fn custom(home: &Path, id: &str) -> PathBuf {
    home.join("icons/repositories")
        .join(format!("{:x}.png", Sha256::digest(id.as_bytes())))
}

fn github_owner(protocol: ProtocolKind, slug: &str) -> Option<String> {
    if protocol != ProtocolKind::GithubPr {
        return None;
    }
    let repo = GithubRepoSlug::parse(slug).ok()?;
    let login = repo.owner();
    (login.len() <= 39
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then(|| login.to_ascii_lowercase())
}

// Never serve untrusted originals, active content or metadata from our origin.
fn png(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(128, 128).to_rgba8();
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

async fn store(path: PathBuf, data: Vec<u8>) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&data)?;
        tmp.persist(path)?;
        Ok(())
    })
    .await?
}

// The avatars CDN accepts a login as a path but can return a generic
// Octocat with HTTP 200. GitHub resolves the login to a numeric avatar URL.
fn avatar_target(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("avatars.githubusercontent.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .path()
            .strip_prefix("/u/")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

async fn download(owner: &str) -> Option<Vec<u8>> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() == 1 && avatar_target(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .referer(false)
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let mut res = client
        .get(format!("https://github.com/{owner}.png?size=128"))
        .send()
        .await
        .ok()?;
    if !res.status().is_success() || !avatar_target(res.url()) {
        return None;
    }
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if data.len() + chunk.len() > MAX_BYTES {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || png(&data)).await.ok()?
}

async fn read(path: &Path) -> Option<(Vec<u8>, bool)> {
    let meta = fs::metadata(path).await.ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let data = fs::read(path).await.ok()?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") || !data.ends_with(b"IEND\xaeB\x60\x82") {
        return None;
    }
    let fresh = meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < TTL);
    Some((data, fresh))
}

impl Cache {
    async fn resolve(
        &self,
        home: &Path,
        owner: &str,
        fetch: impl Future<Output = Option<Vec<u8>>> + Send + 'static,
    ) -> (Option<Vec<u8>>, bool) {
        let path = home
            .join("cache/avatars")
            .join(format!("github-{owner}.png"));
        let cached = read(&path).await;
        if let Some((bytes, true)) = cached {
            return (Some(bytes), false);
        }
        let gate = self
            .0
            .lock()
            .await
            .entry(owner.to_owned())
            .or_default()
            .clone();
        // Stale reads never wait behind a download. Cold readers join the
        // current request by waiting for its atomic write.
        let mut guard = if cached.is_some() {
            match gate.try_lock_owned() {
                Ok(guard) => guard,
                Err(_) => return (cached.map(|c| c.0), true),
            }
        } else {
            gate.lock_owned().await
        };
        if guard.is_some_and(|t| t.elapsed() < RETRY) {
            return (read(&path).await.map(|c| c.0), false);
        }
        let refresh = async move {
            // Navigation can cancel a cold GET. Only a completed attempt
            // should suppress subsequent requests for this owner.
            let result = fetch.await;
            *guard = Some(Instant::now());
            let bytes = result?;
            if let Err(e) = store(path, bytes.clone()).await {
                tracing::warn!(error=%e,"Could not cache repository icon");
            }
            drop(guard);
            Some(bytes)
        };
        if let Some((bytes, _)) = cached {
            tokio::spawn(refresh);
            (Some(bytes), true)
        } else {
            (refresh.await, false)
        }
    }
}

pub(crate) async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Param(id): Param<String>,
) -> Result<Response, HttpError> {
    require_session(&state, &headers)?;
    let repo = load_repo(&state, &id).await?;
    let home = home(&state)?;
    let (data, source) = if let Some((bytes, _)) = read(&custom(home, &id)).await {
        (bytes, "custom")
    } else if let Some(owner) = github_owner(repo.protocol, &repo.slug) {
        let login = owner.clone();
        let shutdown = state.shutdown.clone();
        let (bytes, refreshing) = state
            .icons
            .resolve(home, &owner, async move {
                tokio::select! {
                    _ = shutdown.cancelled() => None,
                    bytes = download(&login) => bytes,
                }
            })
            .await;
        let Some(bytes) = bytes else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        (bytes, if refreshing { "stale" } else { "github" })
    } else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok((
        [
            ("content-type", "image/png"),
            ("cache-control", "private, no-store"),
            ("x-content-type-options", "nosniff"),
            ("x-coranto-icon", source),
        ],
        data,
    )
        .into_response())
}

pub(crate) async fn upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Param(id): Param<String>,
    body: Bytes,
) -> Result<StatusCode, HttpError> {
    require_mutation_auth(&state, &headers)?;
    load_repo(&state, &id).await?;
    let bytes = tokio::task::spawn_blocking(move || png(&body))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| {
            HttpError::bad_request(
                "invalid_icon",
                "Expected PNG or JPEG up to 2 MiB and 2048 × 2048",
            )
        })?;
    store(custom(home(&state)?, &id), bytes)
        .await
        .map_err(|_| HttpError::internal("icon_write", "Could not save repository icon"))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Param(id): Param<String>,
) -> Result<StatusCode, HttpError> {
    require_mutation_auth(&state, &headers)?;
    load_repo(&state, &id).await?;
    match fs::remove_file(custom(home(&state)?, &id)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(HttpError::internal(
            "icon_delete",
            "Could not reset repository icon",
        )),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;
    use std::time::SystemTime;

    fn sample(value: u8) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbaImage::from_pixel(3, 3, image::Rgba([value, 0, 0, 255]))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        png(bytes.get_ref()).unwrap()
    }

    #[test]
    fn only_follows_numeric_github_avatars() {
        for (target, allowed) in [
            (
                "https://avatars.githubusercontent.com/u/123?s=128&v=4",
                true,
            ),
            ("https://avatars.githubusercontent.com/llvm?s=128", false),
            (
                "https://avatars.githubusercontent.com.evil.invalid/u/123",
                false,
            ),
            ("http://avatars.githubusercontent.com/u/123", false),
            ("https://avatars.githubusercontent.com:444/u/123", false),
            ("https://avatars.githubusercontent.com/u/", false),
        ] {
            assert_eq!(avatar_target(&url::Url::parse(target).unwrap()), allowed);
        }
    }

    #[test]
    fn validates_sources_and_constrains_uploads() {
        assert_eq!(
            github_owner(ProtocolKind::GithubPr, "LLVM/llvm-project").as_deref(),
            Some("llvm")
        );
        for slug in [
            "../foo",
            "host/repo/foo",
            "local",
            "john@example.org/foo",
            "foo.bar/x",
        ] {
            assert!(github_owner(ProtocolKind::GithubPr, slug).is_none());
        }
        assert!(github_owner(ProtocolKind::MailingList, "someone/repo").is_none());
        assert!(png(b"<svg/>").is_none());
        assert!(png(&vec![0; MAX_BYTES + 1]).is_none());
        assert_ne!(
            custom(Path::new("root"), "../x"),
            custom(Path::new("root"), "x")
        );
    }

    #[tokio::test]
    async fn cold_readers_share_download_and_new_process_uses_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::default();
        let (a, b) = tokio::join!(
            biased;
            cache.resolve(tmp.path(),"llvm",async {Some(sample(1))}),
            cache.resolve(tmp.path(),"llvm",async {panic!("duplicate request")}),
        );
        assert_eq!(a, (Some(sample(1)), false));
        assert_eq!(a, b);
        assert_eq!(
            Cache::default()
                .resolve(tmp.path(), "llvm", async { panic!("fresh entry") })
                .await,
            a
        );
    }

    #[tokio::test]
    async fn cancelled_cold_request_does_not_start_failure_cooldown() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::default();
        let (started, wait) = tokio::sync::oneshot::channel();
        {
            let request = cache.resolve(tmp.path(), "llvm", async move {
                started.send(()).unwrap();
                std::future::pending().await
            });
            tokio::select! {
                _ = wait => {},
                _ = request => panic!("request should still be pending"),
            }
        }
        let result = cache
            .resolve(tmp.path(), "llvm", async { Some(sample(1)) })
            .await;
        assert_eq!(result, (Some(sample(1)), false));
    }

    #[tokio::test]
    async fn stale_reads_do_not_wait_and_network_errors_preserve_last_image() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache/avatars/github-llvm.png");
        store(path.clone(), sample(1)).await.unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - TTL - Duration::from_secs(5))
            .unwrap();
        for next in [None, Some(sample(2))] {
            let cache = Cache::default();
            let (send, wait) = tokio::sync::oneshot::channel();
            let old = cache
                .resolve(tmp.path(), "llvm", async move { wait.await.unwrap() })
                .await;
            assert_eq!(old, (Some(sample(1)), true));
            assert_eq!(
                cache
                    .resolve(tmp.path(), "llvm", async { panic!("duplicate refresh") })
                    .await,
                old
            );
            let expected = next.clone().unwrap_or_else(|| sample(1));
            send.send(next).unwrap();
            let gate = cache.0.lock().await["llvm"].clone();
            drop(gate.lock().await);
            assert_eq!(
                cache
                    .resolve(tmp.path(), "llvm", async { panic!("no retry in cooldown") })
                    .await,
                (Some(expected), false)
            );
        }
    }
}
