//! Only a bundled Linux desktop can replace itself. The webview supplies a
//! version, never a key, URL, executable, install path or package contents.
use ring::signature::{UnparsedPublicKey, ED25519};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs,
    io::Write,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{ipc::Channel, Manager};
use tokio::sync::Mutex;

const KEY: &str = include_str!("../update-key.hex");
const LIMIT: usize = 256 * 1024 * 1024;
const RELEASES: &str = "https://github.com/MiaoForge/coranto/releases/download";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Portable(PathBuf),
    Image(PathBuf),
    Deb,
    Rpm,
}

impl Target {
    fn detect() -> Option<Self> {
        if !cfg!(all(target_arch = "x86_64", feature = "custom-protocol")) {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        if let (Some(image), Some(dir)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"))
        {
            let image = PathBuf::from(image);
            if exe.starts_with(dir) && image.is_absolute() && image.is_file() && !image.is_symlink()
            {
                return Some(Self::Image(image));
            }
        }
        if exe == Path::new("/usr/bin/coranto-desktop") && Path::new("/usr/bin/pkexec").is_file() {
            if Path::new("/usr/bin/apt").exists() {
                return Some(Self::Deb);
            }
            if Path::new("/usr/bin/dnf").exists() {
                return Some(Self::Rpm);
            }
        }
        let usr = exe.parent()?.parent()?;
        let opt = PathBuf::from(std::env::var_os("HOME")?).join(".local/opt");
        if usr.parent()?.parent()? == opt
            && usr.parent()?.file_name()?.to_str()?.starts_with("coranto-")
            && exe == usr.join("bin/coranto-desktop")
            && usr.join("lib/Coranto/dist/index.html").is_file()
        {
            return Some(Self::Portable(usr.into()));
        }
        None
    }
    fn suffix(&self) -> &'static str {
        match self {
            Self::Image(_) => "AppImage",
            Self::Portable(_) => "tar.gz",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
        }
    }
    fn name(&self, version: &str) -> Result<String> {
        let v = Version::parse(version).map_err(|_| "version")?;
        if !v.pre.is_empty()
            || !v.build.is_empty()
            || v <= Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| "version")?
        {
            return Err("version");
        }
        Ok(format!("coranto-v{v}-linux-x86_64.{}", self.suffix()))
    }
}

fn authenticated_hash(key: &str, sums: &[u8], signature: &[u8], name: &str) -> Result<[u8; 32]> {
    let key = hex::decode(key.trim()).map_err(|_| "signature")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(sums, signature)
        .map_err(|_| "signature")?;
    let mut entries = std::str::from_utf8(sums)
        .map_err(|_| "signature")?
        .lines()
        .filter_map(|l| l.split_once("  "))
        .filter(|(_, f)| *f == name);
    let (hash, _) = entries.next().ok_or("missing")?;
    if entries.next().is_some() {
        return Err("signature");
    }
    let mut bytes = [0; 32];
    hex::decode_to_slice(hash, &mut bytes).map_err(|_| "signature")?;
    Ok(bytes)
}

#[derive(Default)]
struct Package {
    name: String,
    hash: [u8; 32],
    data: Vec<u8>,
    ready: bool,
}

impl Package {
    fn verify(&self) -> Result<()> {
        if self.data.is_empty() || self.hash != <[u8; 32]>::from(Sha256::digest(&self.data)) {
            return Err("signature");
        }
        Ok(())
    }
    fn install(&self, target: &Target, version: &str) -> Result<PathBuf> {
        if !self.ready || self.name != target.name(version)? {
            return Err("version");
        }
        self.verify()?;
        match target {
            Target::Portable(usr) => {
                let parent = usr.parent().ok_or("layout")?;
                let stage = tempfile::Builder::new()
                    .prefix(".coranto-previous-")
                    .tempdir_in(parent)
                    .map_err(|_| "write")?;
                let mut archive =
                    tar::Archive::new(flate2::read::GzDecoder::new(self.data.as_slice()));
                for item in archive.entries().map_err(|_| "layout")? {
                    let mut item = item.map_err(|_| "layout")?;
                    let kind = item.header().entry_type();
                    if !(kind.is_dir() || kind.is_file())
                        || !item.path().map_err(|_| "layout")?.starts_with("usr")
                        || !item.unpack_in(stage.path()).map_err(|_| "write")?
                    {
                        return Err("layout");
                    }
                }
                let new = stage.path().join("usr");
                for bin in [
                    "coranto-desktop",
                    "corantod",
                    "coranto-mcp-stdio",
                    "coranto-landlock-exec",
                ] {
                    let path = new.join("bin").join(bin);
                    if !path.is_file()
                        || fs::metadata(path)
                            .map_err(|_| "layout")?
                            .permissions()
                            .mode()
                            & 0o111
                            == 0
                    {
                        return Err("layout");
                    }
                }
                if !new.join("lib/Coranto/dist/index.html").is_file() {
                    return Err("layout");
                }
                exchange(&new, usr)?;
                let _ = stage.keep();
                Ok(usr.join("bin/coranto-desktop"))
            }
            Target::Image(path) => {
                let mut file = tempfile::Builder::new()
                    .prefix(".coranto-previous-")
                    .tempfile_in(path.parent().ok_or("layout")?)
                    .map_err(|_| "write")?;
                file.write_all(&self.data).map_err(|_| "write")?;
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o755))
                    .map_err(|_| "write")?;
                file.as_file().sync_all().map_err(|_| "write")?;
                exchange(file.path(), path)?;
                let _ = file.keep();
                Ok(path.clone())
            }
            Target::Deb | Target::Rpm => {
                let stage = tempfile::tempdir().map_err(|_| "write")?;
                let file = stage.path().join(&self.name);
                fs::write(&file, &self.data).map_err(|_| "write")?;
                let manager = if *target == Target::Deb {
                    "/usr/bin/apt"
                } else {
                    "/usr/bin/dnf"
                };
                // Apply the deadline inside the authorized process so it
                // can terminate its package-manager process group.
                let result = std::process::Command::new("/usr/bin/pkexec")
                    .args([
                        "/usr/bin/timeout",
                        "--kill-after=30s",
                        "15m",
                        manager,
                        "install",
                        "-y",
                    ])
                    .arg(file)
                    .status()
                    .map_err(|_| "package")?;
                if !result.success() {
                    return Err("package");
                }
                Ok("/usr/bin/coranto-desktop".into())
            }
        }
    }
}

fn exchange(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes()).map_err(|_| "layout")?;
    let b = CString::new(b.as_os_str().as_bytes()).map_err(|_| "layout")?;
    // SAFETY: both C strings are live for this syscall. Either both paths
    // change or neither does, including on unsupported filesystems.
    let code = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if code == 0 {
        Ok(())
    } else {
        Err("write")
    }
}

#[derive(Default)]
pub struct Updater {
    package: std::sync::Arc<Mutex<Package>>,
    cancel: tokio::sync::Notify,
}

async fn small(client: &reqwest::Client, url: String) -> Result<Vec<u8>> {
    let mut res = client
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| "network")?
        .error_for_status()
        .map_err(|_| "missing")?;
    let mut data = vec![];
    while let Some(bytes) = res.chunk().await.map_err(|_| "network")? {
        if data.len() + bytes.len() > 65536 {
            return Err("signature");
        }
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

impl Updater {
    async fn fetch(
        &self,
        client: &reqwest::Client,
        base: &str,
        key: &str,
        name: String,
        progress: impl Fn(u8),
    ) -> Result<()> {
        let mut package = self.package.try_lock().map_err(|_| "busy")?;
        // Dropping the request also cancels a stalled connection. Keep any
        // downloaded bytes for the next Range request, never a pending cancel.
        tokio::select! {
            _ = self.cancel.notified() => Err("cancelled"),
            result = Self::transfer(&mut package,client,base,key,name,progress) => result,
        }
    }

    async fn transfer(
        package: &mut Package,
        client: &reqwest::Client,
        base: &str,
        key: &str,
        name: String,
        progress: impl Fn(u8),
    ) -> Result<()> {
        let (sums, sig) = tokio::try_join!(
            small(client, format!("{base}/SHA256SUMS")),
            small(client, format!("{base}/SHA256SUMS.sig"))
        )?;
        let hash = authenticated_hash(key, &sums, &sig, &name)?;
        if package.hash != hash || package.name != name {
            *package = Package {
                name,
                hash,
                ..Default::default()
            };
        }
        if package.ready {
            return package.verify();
        }
        let start = package.data.len();
        let mut request = client.get(format!("{base}/{}", package.name));
        if start > 0 {
            request = request.header("Range", format!("bytes={start}-"));
        }
        let mut res = request.send().await.map_err(|_| "network")?;
        match res.status().as_u16() {
            200 => package.data.clear(),
            206 if res
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.starts_with(&format!("bytes {start}-"))) => {}
            _ => {
                package.data.clear();
                return Err("network");
            }
        }
        let total = package.data.len()
            + usize::try_from(res.content_length().unwrap_or(0))
                .unwrap_or(0)
                .min(LIMIT + 1);
        if total > LIMIT {
            return Err("size");
        }
        let mut last = 0;
        while let Some(chunk) = res.chunk().await.map_err(|_| "network")? {
            if package.data.len() + chunk.len() > LIMIT {
                return Err("size");
            }
            package.data.extend_from_slice(&chunk);
            let pct = (package.data.len() * 100 / total.max(1)).min(99) as u8;
            if pct != last {
                progress(pct);
                last = pct;
            }
        }
        progress(100);
        if let Err(error) = package.verify() {
            *package = Package::default();
            return Err(error);
        }
        package.ready = true;
        Ok(())
    }
}

#[tauri::command]
pub fn update_supported() -> bool {
    Target::detect().is_some()
}
#[tauri::command]
pub fn cancel_update(state: tauri::State<'_, Updater>) {
    state.cancel.notify_waiters();
}
#[tauri::command]
pub async fn download_update(
    version: String,
    state: tauri::State<'_, Updater>,
    progress: Channel<u8>,
) -> Result<()> {
    let name = Target::detect().ok_or("layout")?.name(&version)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("Coranto Desktop")
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "network")?;
    state
        .fetch(
            &client,
            &format!("{RELEASES}/v{version}"),
            KEY,
            name,
            |pct| {
                let _ = progress.send(pct);
            },
        )
        .await
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, version: String) -> Result<()> {
    let state = app.state::<Updater>();
    let package = state.package.clone().try_lock_owned().map_err(|_| "busy")?;
    let target = Target::detect().ok_or("layout")?;
    // Retain the guard through shutdown so a duplicate click cannot race
    // the first installation or exchange the previous version back in.
    let (path, _guard) = tauri::async_runtime::spawn_blocking(move || {
        package
            .install(&target, &version)
            .map(|path| (path, package))
    })
    .await
    .map_err(|_| "write")??;
    app.state::<super::ManagedDaemon>().stop();
    let mut command = std::process::Command::new(path);
    if std::env::var_os("APPIMAGE").is_some() {
        // The new AppImage must mount itself instead of inheriting the old mount.
        for key in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
            command.env_remove(key);
        }
    }
    command.spawn().map_err(|_| "restart")?;
    app.exit(0);
    Ok(())
}

// WebKit storage is scoped to the random loopback port, so persist the two
// desktop preferences outside the webview.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Preferences {
    auto: bool,
    skipped: String,
}
#[tauri::command]
pub fn update_preferences(
    app: tauri::AppHandle,
    prefs: Option<Preferences>,
) -> Result<Preferences> {
    let dir = app.path().app_config_dir().map_err(|_| "write")?;
    let path = dir.join("updates.json");
    if let Some(value) = prefs {
        if !value.skipped.is_empty() && Version::parse(&value.skipped).is_err() {
            return Err("version");
        }
        fs::create_dir_all(&dir).map_err(|_| "write")?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| "write")?;
        serde_json::to_writer(&mut file, &value).map_err(|_| "write")?;
        file.persist(path).map_err(|_| "write")?;
        Ok(value)
    } else {
        Ok(fs::read(path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or(Preferences {
                auto: true,
                skipped: String::new(),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        process::Command,
    };

    const NEXT: &str = "999.0.0";

    #[test]
    fn release_name_and_signature_bind_version_format_and_checksum() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let public = hex::encode(key.public_key().as_ref());
        assert_eq!(hex::decode(KEY.trim()).unwrap().len(), 32);
        for invalid in [
            "0.0.1",
            env!("CARGO_PKG_VERSION"),
            "999.0.0-rc",
            "999.0.0+build",
            "../999",
        ] {
            assert!(Target::Rpm.name(invalid).is_err());
        }
        let name = Target::Deb.name(NEXT).unwrap();
        let sums = format!("{}  {name}\n", "aa".repeat(32));
        let sig = key.sign(sums.as_bytes());
        assert_eq!(
            authenticated_hash(&public, sums.as_bytes(), sig.as_ref(), &name),
            Ok([0xaa; 32])
        );
        assert_eq!(
            authenticated_hash(
                &public,
                sums.as_bytes(),
                sig.as_ref(),
                &Target::Rpm.name(NEXT).unwrap()
            ),
            Err("missing")
        );
        for bad in [&[][..], &[0; 64][..]] {
            assert_eq!(
                authenticated_hash(&public, sums.as_bytes(), bad, &name),
                Err("signature")
            );
        }
        assert_eq!(
            authenticated_hash(&public, b"changed", sig.as_ref(), &name),
            Err("signature")
        );
        assert_eq!(
            authenticated_hash(KEY, sums.as_bytes(), sig.as_ref(), &name),
            Err("signature")
        );
    }

    #[tokio::test]
    async fn cancellation_interrupts_pending_manifest_requests_and_releases_lock() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let updater = Updater::default();
        // Poll the request first. The listener deliberately never responds.
        let (result, ()) = tokio::join!(
            biased;
            updater.fetch(&client, &base, KEY, Target::Deb.name(NEXT).unwrap(), |_| {}),
            async { updater.cancel.notify_waiters() },
        );
        assert_eq!(result, Err("cancelled"));
        assert!(!updater.package.try_lock().unwrap().ready);
    }

    #[tokio::test]
    async fn signed_portable_download_verifies_swaps_and_preserves_previous_files() {
        let temp = tempfile::tempdir().unwrap();
        let usr = temp.path().join("usr");
        fs::create_dir(&usr).unwrap();
        fs::write(usr.join("previous"), "old").unwrap();
        let target = Target::Portable(usr.clone());
        let name = target.name(NEXT).unwrap();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let bytes = b"#!/bin/sh\necho updated\n";
        for file in [
            "usr/bin/coranto-desktop",
            "usr/bin/corantod",
            "usr/bin/coranto-landlock-exec",
            "usr/bin/coranto-mcp-stdio",
            "usr/lib/Coranto/dist/index.html",
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, file, bytes.as_slice())
                .unwrap();
        }
        let data = tar.into_inner().unwrap().finish().unwrap();
        let sums = format!("{}  {name}\n", hex::encode(Sha256::digest(&data)));
        let key = Ed25519KeyPair::from_seed_unchecked(&[2; 32]).unwrap();
        let public = hex::encode(key.public_key().as_ref());
        let sig = key.sign(sums.as_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let body = match request.split_whitespace().nth(1).unwrap() {
                    "/SHA256SUMS" => sums.as_bytes(),
                    "/SHA256SUMS.sig" => sig.as_ref(),
                    _ => data.as_slice(),
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let updater = Updater::default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        updater
            .fetch(&client, &base, &public, name, |_| {})
            .await
            .unwrap();
        server.join().unwrap();
        let mut package = updater.package.lock().await;
        package.data[0] ^= 1;
        assert_eq!(package.install(&target, NEXT), Err("signature"));
        assert!(usr.join("previous").exists());
        package.data[0] ^= 1;
        assert_eq!(package.install(&target, "998.0.0"), Err("version"));
        let path = package.install(&target, NEXT).unwrap();
        assert_eq!(Command::new(path).output().unwrap().stdout, b"updated\n");
        assert!(!usr.join("previous").exists());
        assert!(temp.path().read_dir().unwrap().any(|e| e
            .unwrap()
            .path()
            .join("usr/previous")
            .is_file()));
    }
}
