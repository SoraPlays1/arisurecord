//! Updates the app from its GitHub releases.
//!
//! Looks for a newer release once, when the app opens. Nothing is downloaded until the user asks,
//! and the new file only takes the app's place after it matches the checksum in the release.
//!
//! This uses GitHub's download links and not its API, which refuses everyone who shares an internet
//! connection after 60 requests an hour.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Copies already in use look here, so this address and both file names must keep working.
const RELEASES: &str = "https://github.com/SoraPlays1/arisurecord/releases";
const FILE: &str = "Arisurecord.exe";
/// Describes the release it belongs to. `release.ps1` makes it.
const DETAILS: &str = "update.json";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Up to date, not checked yet, or GitHub could not be reached.
    #[default]
    Nothing,
    Available {
        version: String,
    },
    Downloading {
        percent: u8,
    },
    Failed(Failure),
    /// The new version is in place and runs the next time the app opens.
    Installed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    /// The app's own folder does not let it replace itself.
    Folder,
    Download,
}

pub struct Updater {
    shared: Arc<Shared>,
}

struct Shared {
    agent: Agent,
    exe: PathBuf,
    offer: Mutex<Option<Offer>>,
    status: Mutex<Status>,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// What `update.json` says about a release.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Offer {
    version: String,
    size: u64,
    sha256: String,
}

impl Updater {
    /// Looks for an update in the background. `exe` is the file to replace.
    pub fn start(exe: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            agent: agent(true),
            exe,
            offer: Mutex::default(),
            status: Mutex::default(),
            wake: Box::new(wake),
        });
        // Copies being worked on are not releases, so they are left alone.
        if !cfg!(debug_assertions) {
            let shared = shared.clone();
            thread::spawn(move || {
                remove_leftovers(&shared.exe);
                if let Ok(Some(offer)) = find(&shared.agent, RELEASES, VERSION) {
                    let version = offer.version.clone();
                    *shared.offer.lock().unwrap() = Some(offer);
                    shared.set(Status::Available { version });
                }
            });
        }
        Self { shared }
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// Downloads the update and puts it in place of this app.
    pub fn install(&self) {
        let Some(offer) = self.shared.offer.lock().unwrap().clone() else { return };
        self.shared.set(Status::Downloading { percent: 0 });
        let shared = self.shared.clone();
        thread::spawn(move || {
            let progress = |percent| shared.set(Status::Downloading { percent });
            let result = install(&shared.agent, RELEASES, &offer, &shared.exe, progress);
            shared.set(result.map_or_else(Status::Failed, |()| Status::Installed));
        });
    }

    /// Stops offering the update until the app is opened again.
    pub fn dismiss(&self) {
        self.shared.set(Status::Nothing);
    }
}

impl Shared {
    fn set(&self, status: Status) {
        *self.status.lock().unwrap() = status;
        (self.wake)();
    }
}

fn agent(https_only: bool) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .https_only(https_only)
        .tls_config(tls)
        .user_agent(concat!("Arisurecord/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

/// The latest release, if it is newer than `current`.
fn find(agent: &Agent, releases: &str, current: &str) -> Result<Option<Offer>, ureq::Error> {
    let url = format!("{releases}/latest/download/{DETAILS}");
    let offer: Offer = agent.get(url).call()?.body_mut().read_json()?;
    Ok(is_newer(&offer.version, current).then_some(offer))
}

fn is_newer(version: &str, current: &str) -> bool {
    matches!((parse(version), parse(current)), (Some(version), Some(current)) if version > current)
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|part| part.parse().ok()).collect();
    parts?.try_into().ok()
}

fn install(
    agent: &Agent,
    releases: &str,
    offer: &Offer,
    exe: &Path,
    progress: impl Fn(u8),
) -> Result<(), Failure> {
    let new = beside(exe, "new");
    let file = File::create(&new).map_err(|_| Failure::Folder)?;
    let result = download(agent, releases, offer, file, progress)
        .map_err(|_| Failure::Download)
        .and_then(|()| swap(exe, &new).map_err(|_| Failure::Folder));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

/// Saves the update to `file`, and fails unless it is exactly the file that the release describes.
fn download(
    agent: &Agent,
    releases: &str,
    offer: &Offer,
    mut file: File,
    progress: impl Fn(u8),
) -> io::Result<()> {
    let wrong = || io::Error::from(io::ErrorKind::InvalidData);
    let url = format!("{releases}/download/v{}/{FILE}", offer.version);
    let response = agent.get(url).call().map_err(io::Error::other)?;
    let mut body = response.into_body().into_reader();
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let (mut done, mut shown) = (0, 0);
    loop {
        let count = body.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        done += count as u64;
        if done > offer.size {
            return Err(wrong());
        }
        hash.update(&buffer[..count]);
        file.write_all(&buffer[..count])?;
        let percent = (done * 100 / offer.size) as u8;
        if percent != shown {
            shown = percent;
            progress(percent);
        }
    }
    let sha256: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if done != offer.size || !sha256.eq_ignore_ascii_case(&offer.sha256) {
        return Err(wrong());
    }
    file.sync_all()
}

/// Puts `new` in place of `exe`. Windows lets a running program be renamed, but not overwritten.
fn swap(exe: &Path, new: &Path) -> io::Result<()> {
    let old = beside(exe, "old");
    rename(exe, &old)?;
    rename(new, exe).inspect_err(|_| {
        let _ = rename(&old, exe);
    })
}

/// Virus scanners often hold a new file for a moment, so this tries for about two seconds.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..10 {
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
    }
    fs::rename(from, to)
}

/// Removes what an earlier update left. The previous version may still be closing.
fn remove_leftovers(exe: &Path) {
    let _ = fs::remove_file(beside(exe, "new"));
    let old = beside(exe, "old");
    for _ in 0..20 {
        if !old.exists() || fs::remove_file(&old).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// `Arisurecord.exe` becomes `Arisurecord.exe.old`, in the same folder.
fn beside(exe: &Path, ending: &str) -> PathBuf {
    let mut path = exe.as_os_str().to_owned();
    path.push(".");
    path.push(ending);
    path.into()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::*;

    const NEW: &[u8] = b"the new version";

    /// Answers one request with `body`, while promising `length` bytes.
    fn serve(body: Vec<u8>, length: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = BufReader::new(stream.try_clone().unwrap()).lines();
            request.map_while(Result::ok).take_while(|line| !line.is_empty()).for_each(drop);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            let _ = stream.write_all(&[head.as_bytes(), &body].concat());
        });
        url
    }

    /// A folder of its own for each test, holding an installed app.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir()
                .join(format!("arisurecord-test-{}-{name}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(FILE), b"the old version").unwrap();
            Self(folder)
        }

        fn exe(&self) -> PathBuf {
            self.0.join(FILE)
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn offer() -> Offer {
        let sha256 = Sha256::digest(NEW).iter().map(|byte| format!("{byte:02X}")).collect();
        Offer { version: "9.0.0".into(), size: NEW.len() as u64, sha256 }
    }

    #[test]
    fn only_newer_versions_are_offered() {
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("1.0.0-beta", "0.2.0"));
        assert!(!is_newer("../9.0.0", "0.2.0"));
    }

    #[test]
    fn reads_the_details_of_a_release() {
        let body = br#"{"version": "9.0.0", "size": 15, "sha256": "ab", "added later": 1}"#;
        let url = serve(body.to_vec(), body.len());
        let found = find(&agent(false), &url, "0.2.0").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.size), ("9.0.0", 15));
    }

    #[test]
    fn update_takes_the_place_of_the_app() {
        let folder = Folder::new("good");
        let url = serve(NEW.to_vec(), NEW.len());
        let percent = AtomicU8::new(0);
        let progress = |value| percent.store(value, Ordering::Relaxed);
        install(&agent(false), &url, &offer(), &folder.exe(), progress).unwrap();
        assert_eq!(fs::read(folder.exe()).unwrap(), NEW);
        assert_eq!(percent.into_inner(), 100);

        remove_leftovers(&folder.exe());
        assert_eq!(folder.files(), [FILE]);
    }

    #[test]
    fn bad_downloads_leave_the_app_alone() {
        let changed = b"the bad version".to_vec();
        let long = [NEW, b"!"].concat();
        let servers = [
            ("changed", serve(changed, NEW.len())),
            ("cut off", serve(NEW[..5].to_vec(), NEW.len())),
            ("too short", serve(NEW[..5].to_vec(), 5)),
            ("too long", serve(long.clone(), long.len())),
            ("nobody there", "http://127.0.0.1:9".into()),
        ];
        for (name, url) in servers {
            let folder = Folder::new(name);
            let result = install(&agent(false), &url, &offer(), &folder.exe(), |_| ());
            assert_eq!(result, Err(Failure::Download), "{name}");
            assert_eq!(fs::read(folder.exe()).unwrap(), b"the old version", "{name}");
            assert_eq!(folder.files(), [FILE], "{name}");
        }
    }

    #[test]
    fn plain_http_is_refused() {
        let url = serve(NEW.to_vec(), NEW.len());
        assert!(agent(true).get(&url).call().is_err());
    }
}
