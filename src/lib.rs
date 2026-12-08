#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-update-notifier: pending-updates detection across distro
//! package managers, with notification and dedup state.
//!
//! Inspired by Debian's `update-notifier`/`apt-listchanges` and
//! `checkupdates(1)` from pacman-contrib: detects the system package
//! manager, lists upgradable packages, and notifies once per change.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

/// Detected package manager backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    /// pacman + checkupdates (Arch/SigmaOS).
    Pacman,
    /// apt/apt-get (Debian/Ubuntu/Mint).
    Apt,
    /// dnf (Fedora/RHEL).
    Dnf,
}

impl PackageManager {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Apt => "apt",
            Self::Dnf => "dnf",
        }
    }
}

/// An upgradable package row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgradable {
    /// Package name.
    pub name: String,
    /// Repository/component (e.g. `core`, `stable-updates`).
    pub repo: String,
    /// Installed version.
    pub current: String,
    /// Candidate version.
    pub candidate: String,
}

fn have(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// Detect the system package manager. `$SIGMAOS_PKG_MGR` forces one of
/// `pacman|apt|dnf`; otherwise probes for checkupdates/apt/dnf on PATH.
pub fn detect_manager() -> Option<PackageManager> {
    if let Ok(m) = std::env::var("SIGMAOS_PKG_MGR") {
        return match m.as_str() {
            "pacman" => Some(PackageManager::Pacman),
            "apt" => Some(PackageManager::Apt),
            "dnf" => Some(PackageManager::Dnf),
            _ => None,
        };
    }
    // Prefer checkupdates (pacman-contrib) since `pacman -Qu` is slow and
    // requires a synced db anyway.
    if have("checkupdates") {
        return Some(PackageManager::Pacman);
    }
    if have("apt-get") {
        return Some(PackageManager::Apt);
    }
    if have("dnf") {
        return Some(PackageManager::Dnf);
    }
    None
}

fn run_stdout(bin: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {bin}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!(
            "{bin} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Parse `checkupdates`/`pacman -Qu` output:
/// `pkg 1.0-1 -> 1.1-1` (checkupdates) or `pkg 1.0-1 [installed] -> 1.1-1`.
pub fn parse_pacman_updates(text: &str) -> Vec<Upgradable> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((left, right)) = line.split_once(" -> ") else {
            continue;
        };
        // left may be "name ver [installed]" or "name ver"
        let toks: Vec<&str> = left.split_whitespace().collect();
        if toks.len() < 2 {
            continue;
        }
        out.push(Upgradable {
            name: toks[0].to_string(),
            repo: "-".into(),
            current: toks[1].to_string(),
            candidate: right.trim().to_string(),
        });
    }
    out
}

/// Parse `apt list --upgradable` output:
/// `pkg/stable-updates 1.0-1 1.1-1 all [upgradable from: 1.0-1]`
pub fn parse_apt_updates(text: &str) -> Vec<Upgradable> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("Listing") || line.starts_with('#') {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        // name/repo current candidate arch [...]
        if toks.len() < 4 || !toks[0].contains('/') {
            continue;
        }
        let (name, repo) = toks[0].split_once('/').unwrap_or((toks[0], "-"));
        out.push(Upgradable {
            name: name.to_string(),
            repo: repo.to_string(),
            current: toks[1].to_string(),
            candidate: toks[2].to_string(),
        });
    }
    out
}

/// Parse `dnf check-update -q` output lines: `name.arch repo ver`.
pub fn parse_dnf_updates(text: &str) -> Vec<Upgradable> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 3 {
            continue;
        }
        out.push(Upgradable {
            name: toks[0].to_string(),
            repo: toks[1].to_string(),
            current: "-".into(),
            candidate: toks[2..].join(" "),
        });
    }
    out
}

/// List upgradable packages using the detected (or forced) backend.
pub fn upgradable() -> Result<(PackageManager, Vec<Upgradable>), String> {
    let mgr = detect_manager()
        .ok_or_else(|| "no supported package manager found (pacman/apt/dnf)".to_string())?;
    let text = match mgr {
        PackageManager::Pacman => {
            // checkupdates is the fast path; fall back to pacman -Qu.
            if have("checkupdates") {
                run_stdout("checkupdates", &[]).unwrap_or_default()
            } else {
                run_stdout("pacman", &["-Qu"]).unwrap_or_default()
            }
        }
        PackageManager::Apt => run_stdout("apt", &["list", "--upgradable"]).unwrap_or_default(),
        PackageManager::Dnf => run_stdout("dnf", &["check-update", "-q"]).unwrap_or_default(),
    };
    let pkgs = match mgr {
        PackageManager::Pacman => parse_pacman_updates(&text),
        PackageManager::Apt => parse_apt_updates(&text),
        PackageManager::Dnf => parse_dnf_updates(&text),
    };
    Ok((mgr, pkgs))
}

/// State file for dedup (`$SIGMAOS_UPDATE_STATE` or XDG state).
pub fn state_path() -> PathBuf {
    std::env::var("SIGMAOS_UPDATE_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let base = std::env::var("XDG_STATE_HOME")
                .map(PathBuf::from)
                .ok()
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .map(|h| PathBuf::from(h).join(".local/state"))
                })
                .unwrap_or_else(|| PathBuf::from(".local/state"));
            base.join("sigmaos/update-notifier")
        })
}

/// Fingerprint of the current upgradable set (count + names hash).
pub fn fingerprint(pkgs: &[Upgradable]) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    pkgs.len().hash(&mut h);
    for p in pkgs {
        p.name.hash(&mut h);
        p.candidate.hash(&mut h);
    }
    format!("{:x}", h.finish())
}

/// Should we notify? True when the fingerprint differs from the stored one
/// (or `force`).
pub fn should_notify(pkgs: &[Upgradable], force: bool) -> Result<bool, String> {
    if force {
        return Ok(true);
    }
    let fp = fingerprint(pkgs);
    let path = state_path();
    match fs::read_to_string(&path) {
        Ok(prev) => Ok(prev.trim() != fp),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

/// Record the fingerprint after a successful notify/check.
pub fn mark_notified(pkgs: &[Upgradable]) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, fingerprint(pkgs)).map_err(|e| e.to_string())
}

/// `notify-send` wrapper (no-op Ok when binary missing).
pub fn notify(title: &str, body: &str) -> Result<(), String> {
    if !have("notify-send") {
        return Ok(());
    }
    run_stdout("notify-send", &[title, body]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pacman() {
        let text = "linux 6.1-1 -> 6.2-1\nfoo 1.0 [installed] -> 1.1\n";
        let pkgs = parse_pacman_updates(text);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "linux");
        assert_eq!(pkgs[0].candidate, "6.2-1");
        assert_eq!(pkgs[1].current, "1.0");
    }

    #[test]
    fn parse_apt() {
        let text = "Listing... Done\n\
                    vim/stable-updates 2:9.0-1 2:9.1-1 amd64 [upgradable from: 2:9.0-1]\n\
                    bash/stable 5.2-1 5.2-2 amd64 [upgradable from: 5.2-1]\n";
        let pkgs = parse_apt_updates(text);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "vim");
        assert_eq!(pkgs[0].repo, "stable-updates");
        assert_eq!(pkgs[0].candidate, "2:9.1-1");
    }

    #[test]
    fn dedup_state() {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sun-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::env::set_var("SIGMAOS_UPDATE_STATE", dir.join("state"));
        let pkgs = vec![Upgradable {
            name: "a".into(),
            repo: "-".into(),
            current: "1".into(),
            candidate: "2".into(),
        }];
        assert!(should_notify(&pkgs, false).unwrap());
        mark_notified(&pkgs).unwrap();
        assert!(!should_notify(&pkgs, false).unwrap());
        assert!(should_notify(&pkgs, true).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
