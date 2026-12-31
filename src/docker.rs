//! Docker storage size from the Docker daemon.
//!
//! On Linux only root can read `/var/lib/docker`, so the scanner cannot measure it. The
//! daemon can: `docker system df` reports the size of images, containers, volumes and the
//! build cache. That command can take many seconds, so it never runs inside a scan. It runs
//! in a background thread with a timeout, and writes its result to a cache file next to
//! `latest.json`. A scan only reads that file.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The Docker storage folder that the daemon measures for us.
pub const DOCKER_ROOT: &str = "/var/lib/docker";

/// How long `docker system df` may run before it is stopped.
pub const DF_TIMEOUT: Duration = Duration::from_secs(60);

/// A cached size older than this is measured again.
pub const MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// One `docker system df` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerUsage {
    /// Images + containers + local volumes + build cache, in bytes.
    pub bytes: u64,
    pub measured_at: DateTime<Local>,
    /// Size of each part, as `docker system df` names it ("Images", "Build Cache", ...).
    pub parts: Vec<(String, u64)>,
}

/// The cache file: the last good size, and the error of the last try if it failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DockerCache {
    pub usage: Option<DockerUsage>,
    pub error: Option<String>,
    pub checked_at: Option<DateTime<Local>>,
}

impl DockerCache {
    /// True if there is no try yet, or the last try is older than `max_age`.
    pub fn is_stale(&self, max_age: Duration) -> bool {
        match self.checked_at {
            None => true,
            Some(at) => (Local::now() - at).to_std().map_or(false, |age| age >= max_age),
        }
    }
}

pub fn cache_path() -> PathBuf {
    crate::scanner::latest_snapshot_path().with_file_name("docker.json")
}

pub fn read_cache() -> DockerCache {
    read_cache_from(&cache_path())
}

fn read_cache_from(path: &Path) -> DockerCache {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_cache(cache: &DockerCache) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

/// True if a scan of `path` needs the daemon: it is the Docker root and we cannot read it.
pub fn needs_daemon(path: &Path) -> bool {
    cfg!(target_os = "linux") && path == Path::new(DOCKER_ROOT) && fs::read_dir(path).is_err()
}

/// Run `docker system df` now (with [`DF_TIMEOUT`]), store the result, and return the cache.
/// A failed try keeps the last good size and records the error.
pub fn refresh_now() -> DockerCache {
    let mut cache = read_cache();
    match measure(DF_TIMEOUT) {
        Ok(usage) => {
            cache.usage = Some(usage);
            cache.error = None;
        }
        Err(err) => cache.error = Some(err),
    }
    cache.checked_at = Some(Local::now());
    write_cache(&cache);
    cache
}

static REFRESHING: AtomicBool = AtomicBool::new(false);

/// True while a background refresh started by this process runs.
pub fn is_refreshing() -> bool {
    REFRESHING.load(Ordering::Relaxed)
}

/// Start a background refresh if the cache is older than `max_age` and none runs. Calls
/// `on_done` with the new cache when the refresh finishes, also when it failed (the cache
/// then holds the error). Returns at once.
pub fn refresh_in_background(max_age: Duration, on_done: impl FnOnce(DockerCache) + Send + 'static) {
    if !read_cache().is_stale(max_age) || REFRESHING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("disk-monitor-docker".into())
        .spawn(move || {
            let cache = refresh_now();
            REFRESHING.store(false, Ordering::Release);
            on_done(cache);
        });
    if spawned.is_err() {
        REFRESHING.store(false, Ordering::Release);
    }
}

/// Run `docker system df --format '{{json .}}'` and add up the sizes.
pub fn measure(timeout: Duration) -> Result<DockerUsage, String> {
    let mut child = Command::new("docker")
        .args(["system", "df", "--format", "{{json .}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "The docker command is not installed, so Disk Monitor cannot ask the Docker \
                 daemon for the size."
                    .to_string()
            } else {
                format!("Cannot run docker: {err}")
            }
        })?;

    // Read both pipes in threads, so a full pipe never stops the child.
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "The Docker daemon did not answer in {} s.",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("Cannot wait for docker: {e}")),
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if !status.success() {
        return Err(explain_failure(&stderr));
    }
    parse_df(&stdout)
}

/// Turn the error text of the docker CLI into a short message that says what to do.
fn explain_failure(stderr: &str) -> String {
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("docker system df failed");
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied") {
        format!(
            "Your user cannot use the Docker daemon. Add it to the docker group \
             (sudo usermod -aG docker $USER), then log in again. ({first})"
        )
    } else if lower.contains("cannot connect")
        || lower.contains("failed to connect")
        || lower.contains("daemon is running")
        || lower.contains("is the docker daemon running")
    {
        format!("The Docker daemon does not run or cannot be reached. ({first})")
    } else {
        first.to_string()
    }
}

#[derive(Deserialize)]
struct DfRow {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Size")]
    size: String,
}

fn parse_df(stdout: &str) -> Result<DockerUsage, String> {
    let mut parts = Vec::new();
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let row: DfRow = serde_json::from_str(line)
            .map_err(|e| format!("Cannot read docker system df output: {e}"))?;
        let bytes = parse_size(&row.size)
            .ok_or_else(|| format!("Cannot read the size {:?} from docker system df", row.size))?;
        parts.push((row.kind, bytes));
    }
    if parts.is_empty() {
        return Err("docker system df gave no output".to_string());
    }
    Ok(DockerUsage {
        bytes: parts.iter().map(|(_, b)| b).sum(),
        measured_at: Local::now(),
        parts,
    })
}

/// Parse a size as the docker CLI prints it: decimal units, for example "16.78GB", "4.022MB",
/// "0B".
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let value: f64 = num.parse().ok()?;
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1e0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "pb" => 1e15,
        _ => return None,
    };
    Some((value * mult).round() as u64)
}

/// How long ago `at` was, in words: "40 s ago", "12 min ago", "3 h ago", "2 d ago".
pub fn age_text(at: DateTime<Local>) -> String {
    let secs = (Local::now() - at).num_seconds().max(0);
    match secs {
        0..=59 => format!("{secs} s ago"),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_system_df_output() {
        let out = r#"{"Active":"15","Reclaimable":"6.562GB (39%)","Size":"16.78GB","TotalCount":"27","Type":"Images"}
{"Active":"8","Reclaimable":"3.781MB (93%)","Size":"4.022MB","TotalCount":"30","Type":"Containers"}
{"Active":"19","Reclaimable":"3.201GB (8%)","Size":"35.82GB","TotalCount":"62","Type":"Local Volumes"}
{"Active":"0","Reclaimable":"7.865GB","Size":"15.01GB","TotalCount":"114","Type":"Build Cache"}
"#;
        let usage = parse_df(out).unwrap();
        assert_eq!(usage.parts.len(), 4);
        assert_eq!(usage.bytes, 16_780_000_000 + 4_022_000 + 35_820_000_000 + 15_010_000_000);
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("512kB"), Some(512_000));
        assert_eq!(parse_size("1.5TB"), Some(1_500_000_000_000));
        assert_eq!(parse_size("n/a"), None);
    }

    #[test]
    fn explains_common_failures() {
        assert!(
            explain_failure("permission denied while trying to connect to the Docker daemon socket")
                .contains("docker group")
        );
        assert!(
            explain_failure("Cannot connect to the Docker daemon at unix:///nope. Is the docker daemon running?")
                .contains("does not run")
        );
        assert!(
            explain_failure("failed to connect to the docker API at unix:///nope.sock; check if the path is correct and if the daemon is running")
                .contains("does not run")
        );
    }
}
