//! macOS GUI `PATH` resolution and `bd` CLI version preflight checks.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Minimum supported `bd` CLI version `(major, minor, patch)`.
pub const MIN_BD_VERSION: (u64, u64, u64) = (1, 4, 0);

#[cfg(windows)]
const BD_BINARY_NAME: &str = "bd.exe";
#[cfg(not(windows))]
const BD_BINARY_NAME: &str = "bd";

/// Parsed semantic version of the `bd` CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BdVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub raw: String,
}

impl BdVersion {
    pub fn as_tuple(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }

    pub fn is_at_least(&self, min: (u64, u64, u64)) -> bool {
        self.as_tuple() >= min
    }
}

impl std::fmt::Display for BdVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Result of probing for the `bd` binary and verifying its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BdPreflight {
    Ready {
        path: PathBuf,
        version: BdVersion,
    },
    TooOld {
        path: PathBuf,
        version: BdVersion,
        min_required: (u64, u64, u64),
    },
    NotFound {
        searched_paths: Vec<PathBuf>,
    },
}

/// Build the ordered, deduplicated list of candidate `bd` binary paths.
///
/// Order:
/// 1. Explicit `custom_bd_path` override (if provided).
/// 2. Current process `PATH`.
/// 3. Standard macOS/Linux install locations (`/opt/homebrew/bin/bd`, `/usr/local/bin/bd`,
///    `~/.local/bin/bd`, `~/go/bin/bd`, `~/.cargo/bin/bd`).
pub fn candidate_bd_paths(custom_bd_path: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |path: PathBuf| {
        if !path.as_os_str().is_empty() && seen.insert(path.clone()) {
            candidates.push(path);
        }
    };

    if let Some(custom) = custom_bd_path {
        push_unique(custom.to_path_buf());
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.as_os_str().is_empty() {
                push_unique(dir.join(BD_BINARY_NAME));
            }
        }
    }

    push_unique(PathBuf::from("/opt/homebrew/bin").join(BD_BINARY_NAME));
    push_unique(PathBuf::from("/usr/local/bin").join(BD_BINARY_NAME));

    if let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()) {
        push_unique(home.join(".local").join("bin").join(BD_BINARY_NAME));
        push_unique(home.join("go").join("bin").join(BD_BINARY_NAME));
        push_unique(home.join(".cargo").join("bin").join(BD_BINARY_NAME));
    }

    candidates
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolve the first executable `bd` binary across custom path, `PATH`, and
/// standard macOS/Linux locations.
pub fn resolve_bd_binary(custom_bd_path: Option<&Path>) -> Option<PathBuf> {
    candidate_bd_paths(custom_bd_path)
        .into_iter()
        .find(|p| is_executable_file(p))
}

/// Parse `bd --version` output into a [`BdVersion`].
///
/// Accepts strings such as `bd version 1.4.0 (Homebrew)`, `bd version 1.3.9`,
/// `bd version 2.0.1-dev`, and `v1.4.2+build.1`.
pub fn parse_bd_version(output: &str) -> Option<BdVersion> {
    let raw = output.trim();
    if raw.is_empty() {
        return None;
    }

    for token in raw.split_whitespace() {
        let clean = token.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';'));
        let stripped = clean
            .strip_prefix('v')
            .or_else(|| clean.strip_prefix('V'))
            .unwrap_or(clean);

        let core = stripped
            .split_once(['-', '+'])
            .map(|(head, _)| head)
            .unwrap_or(stripped);

        let mut parts = core.split('.');
        let (Some(maj), Some(min), Some(pat), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };

        if let (Ok(major), Ok(minor), Ok(patch)) =
            (maj.parse::<u64>(), min.parse::<u64>(), pat.parse::<u64>())
        {
            return Some(BdVersion {
                major,
                minor,
                patch,
                raw: raw.to_string(),
            });
        }
    }

    None
}

/// Asynchronously run [`check_bd_preflight`] on a blocking worker thread.
pub async fn check_bd_preflight_async(custom_bd_path: Option<PathBuf>) -> BdPreflight {
    smol::unblock(move || check_bd_preflight(custom_bd_path.as_deref())).await
}

/// Locate `bd`, execute `bd --version`, and verify it meets [`MIN_BD_VERSION`].
pub fn check_bd_preflight(custom_bd_path: Option<&Path>) -> BdPreflight {
    let searched_paths = candidate_bd_paths(custom_bd_path);

    for path in &searched_paths {
        if !is_executable_file(path) {
            continue;
        }

        let output = match Command::new(path).arg("--version").output() {
            Ok(out) => out,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "failed to invoke bd --version");
                continue;
            }
        };

        if !output.status.success() {
            tracing::warn!(
                path = %path.display(),
                status = %output.status,
                "bd --version exited with non-zero status"
            );
            continue;
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let text = if stdout.trim().is_empty() {
            String::from_utf8_lossy(&output.stderr)
        } else {
            stdout
        };

        let Some(version) = parse_bd_version(&text) else {
            tracing::warn!(
                path = %path.display(),
                output = %text.trim(),
                "could not parse bd --version output"
            );
            continue;
        };

        return classify_bd_preflight(path.clone(), version);
    }

    BdPreflight::NotFound { searched_paths }
}

fn classify_bd_preflight(path: PathBuf, version: BdVersion) -> BdPreflight {
    if version.is_at_least(MIN_BD_VERSION) {
        BdPreflight::Ready { path, version }
    } else {
        BdPreflight::TooOld {
            path,
            version,
            min_required: MIN_BD_VERSION,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_bd_version_strings() {
        let v1 = parse_bd_version("bd version 1.4.0 (Homebrew)\n").unwrap();
        assert_eq!(v1.major, 1);
        assert_eq!(v1.minor, 4);
        assert_eq!(v1.patch, 0);
        assert_eq!(v1.raw, "bd version 1.4.0 (Homebrew)");
        assert!(v1.is_at_least(MIN_BD_VERSION));

        let v2 = parse_bd_version("bd version 1.3.9").unwrap();
        assert_eq!(v2.as_tuple(), (1, 3, 9));
        assert!(!v2.is_at_least(MIN_BD_VERSION));

        let v3 = parse_bd_version("bd version 2.0.1-dev").unwrap();
        assert_eq!(v3.as_tuple(), (2, 0, 1));
        assert!(v3.is_at_least(MIN_BD_VERSION));

        let v4 = parse_bd_version("v1.4.12+abc123").unwrap();
        assert_eq!(v4.as_tuple(), (1, 4, 12));
        assert_eq!(v4.to_string(), "1.4.12");

        assert!(parse_bd_version("bd version unknown").is_none());
        assert!(parse_bd_version("bd 1.4").is_none());
        assert!(parse_bd_version("").is_none());
    }

    #[test]
    fn classifies_ready_and_too_old() {
        let path = PathBuf::from("/opt/homebrew/bin/bd");

        let ready =
            classify_bd_preflight(path.clone(), parse_bd_version("bd version 1.4.0").unwrap());
        assert!(matches!(ready, BdPreflight::Ready { .. }));

        let old = classify_bd_preflight(path, parse_bd_version("bd version 1.3.9").unwrap());
        assert!(matches!(
            old,
            BdPreflight::TooOld {
                min_required: (1, 4, 0),
                ..
            }
        ));
    }

    #[test]
    fn candidate_paths_prioritizes_custom_override_and_deduplicates() {
        let custom = PathBuf::from("/custom/bin/bd");
        let candidates = candidate_bd_paths(Some(&custom));
        assert_eq!(candidates.first(), Some(&custom));
        assert!(candidates.contains(&PathBuf::from("/opt/homebrew/bin/bd")));
        assert!(candidates.contains(&PathBuf::from("/usr/local/bin/bd")));

        let unique_len = candidates.iter().collect::<HashSet<_>>().len();
        assert_eq!(candidates.len(), unique_len);
    }

    #[cfg(unix)]
    #[test]
    fn preflight_runs_custom_executable_script() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "beadboard-bd-path-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let fake_ready = dir.join("bd-ready");
        fs::write(&fake_ready, "#!/bin/sh\necho 'bd version 1.5.2 (test)'\n").unwrap();
        fs::set_permissions(&fake_ready, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            resolve_bd_binary(Some(&fake_ready)),
            Some(fake_ready.clone())
        );
        assert_eq!(
            check_bd_preflight(Some(&fake_ready)),
            BdPreflight::Ready {
                path: fake_ready,
                version: BdVersion {
                    major: 1,
                    minor: 5,
                    patch: 2,
                    raw: "bd version 1.5.2 (test)".into(),
                },
            }
        );

        let fake_old = dir.join("bd-old");
        fs::write(&fake_old, "#!/bin/sh\necho 'bd version 1.3.4'\n").unwrap();
        fs::set_permissions(&fake_old, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            check_bd_preflight(Some(&fake_old)),
            BdPreflight::TooOld {
                path: fake_old,
                version: BdVersion {
                    major: 1,
                    minor: 3,
                    patch: 4,
                    raw: "bd version 1.3.4".into(),
                },
                min_required: (1, 4, 0),
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
