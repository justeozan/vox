//! In-place self-update: download the release's `Vox.app.zip`, verify it, swap
//! the running bundle and relaunch.
//!
//! Trust comes from macOS code signing, not from a separate updater key: the
//! new bundle must pass `codesign --verify --strict`, be accepted by Gatekeeper
//! (notarised Developer ID), carry our bundle id, and — when the running app is
//! a real release — be signed by the SAME team. The zip's SHA-256 must also
//! match the digest GitHub reports for the asset.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const LATEST_API: &str = "https://api.github.com/repos/justeozan/vox/releases/latest";
const ASSET_NAME: &str = "Vox.app.zip";
const BUNDLE_ID: &str = "app.vox.bar";
/// Marker written just before an update relaunch; the next start reads it to
/// skip the spoken startup recap (the user didn't open Vox, it reopened itself).
const RELAUNCH_MARKER: &str = ".vox/.just-updated";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub zip_url: String,
    /// Hex SHA-256 from GitHub's asset `digest`, when present.
    pub sha256: Option<String>,
}

/// Latest published release, or None when offline / no release / no zip asset.
pub fn latest_release() -> Option<Release> {
    let v: Value = ureq::get(LATEST_API)
        .set("User-Agent", "vox-updater")
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(8))
        .call()
        .ok()?
        .into_json()
        .ok()?;
    let version = v.get("tag_name")?.as_str()?.trim_start_matches('v').to_string();
    let asset = v
        .get("assets")?
        .as_array()?
        .iter()
        .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(ASSET_NAME))?;
    let zip_url = asset.get("browser_download_url")?.as_str()?.to_string();
    let sha256 = asset
        .get("digest")
        .and_then(|d| d.as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|s| s.to_ascii_lowercase());
    Some(Release { version, zip_url, sha256 })
}

/// The `.app` this process runs from, or None for a bare binary (`tauri dev`).
pub fn current_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    // …/Vox.app/Contents/MacOS/vox
    let bundle = exe.parent()?.parent()?.parent()?.to_path_buf();
    (bundle.extension().and_then(|e| e.to_str()) == Some("app")).then_some(bundle)
}

/// Developer ID team of a signed bundle; None for ad-hoc / unsigned.
fn team_id(bundle: &Path) -> Option<String> {
    let out = Command::new("codesign").args(["-dv", "--verbose=2"]).arg(bundle).output().ok()?;
    // codesign prints its details on stderr.
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && t != "not set")
}

/// True when the running app is a signed release build — the only kind the
/// background updater touches (a local dev bundle is left alone).
pub fn is_release_build() -> bool {
    current_bundle().and_then(|b| team_id(&b)).is_some()
}

fn plist_value(bundle: &Path, key: &str) -> Option<String> {
    let out = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", &format!("Print :{key}")])
        .arg(bundle.join("Contents/Info.plist"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn run_ok(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{:?} failed: {}",
            cmd.get_program(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn sha256_hex(file: &Path) -> Result<String, String> {
    let out = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(file)
        .output()
        .map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| "shasum gave no output".into())
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    let resp = ureq::get(url)
        .set("User-Agent", "vox-updater")
        .timeout(Duration::from_secs(300))
        .call()
        .map_err(|e| format!("download: {e}"))?;
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    std::io::copy(&mut resp.into_reader(), &mut file).map_err(|e| format!("download: {e}"))?;
    Ok(())
}

/// Check that `new_app` is a genuine Vox `version`, signed like `current`.
fn verify(new_app: &Path, current: &Path, version: &str) -> Result<(), String> {
    run_ok(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(new_app))?;
    run_ok(Command::new("spctl").args(["--assess", "--type", "execute"]).arg(new_app))
        .map_err(|e| format!("Gatekeeper rejected the update: {e}"))?;
    if plist_value(new_app, "CFBundleIdentifier").as_deref() != Some(BUNDLE_ID) {
        return Err("update has the wrong bundle identifier".into());
    }
    if plist_value(new_app, "CFBundleShortVersionString").as_deref() != Some(version) {
        return Err(format!("update is not version {version}"));
    }
    if let Some(team) = team_id(current) {
        if team_id(new_app).as_deref() != Some(team.as_str()) {
            return Err("update is signed by a different developer".into());
        }
    }
    Ok(())
}

/// Download, verify and swap the bundle in place. Returns the bundle path to
/// relaunch. The running process keeps working off the old (unlinked) files.
pub fn install(rel: &Release) -> Result<PathBuf, String> {
    let bundle = current_bundle().ok_or("Vox isn't running from an app bundle")?;
    let parent = bundle.parent().ok_or("bundle has no parent folder")?.to_path_buf();

    let work = std::env::temp_dir().join(format!("vox-update-{}", rel.version));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let zip = work.join(ASSET_NAME);
        download(&rel.zip_url, &zip)?;
        if let Some(expected) = &rel.sha256 {
            if &sha256_hex(&zip)? != expected {
                return Err("downloaded update is corrupted (checksum mismatch)".to_string());
            }
        }
        let unpacked = work.join("unpacked");
        run_ok(Command::new("ditto").args(["-x", "-k"]).arg(&zip).arg(&unpacked))?;
        let new_app = unpacked.join("Vox.app");
        verify(&new_app, &bundle, &rel.version)?;

        // Stage next to the bundle (same volume) so the swap is two renames.
        let staged = parent.join(".Vox-update.app");
        let old = parent.join(".Vox-old.app");
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_dir_all(&old);
        run_ok(Command::new("ditto").arg(&new_app).arg(&staged))
            .map_err(|e| format!("can't write to {}: {e}", parent.display()))?;
        std::fs::rename(&bundle, &old).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staged);
            format!("can't replace {}: {e}", bundle.display())
        })?;
        if let Err(e) = std::fs::rename(&staged, &bundle) {
            let _ = std::fs::rename(&old, &bundle);
            let _ = std::fs::remove_dir_all(&staged);
            return Err(format!("can't move the update into place: {e}"));
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(bundle.clone())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// Reopen `bundle` once this process has exited, then quit. Launching through
/// LaunchServices (`open`) keeps the app its own responsible process, so the
/// microphone / accessibility grants apply to it like a normal launch.
pub fn relaunch(app: &tauri::AppHandle, bundle: &Path) {
    use std::os::unix::process::CommandExt;
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::write(PathBuf::from(home).join(RELAUNCH_MARKER), crate::now_unix().to_string());
    }
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; open "$1""#)
        .arg(std::process::id().to_string())
        .arg(bundle)
        .process_group(0)
        .spawn();
    match spawned {
        Ok(_) => app.exit(0),
        Err(e) => eprintln!("[vox] update relaunch failed: {e}"),
    }
}

/// True (once) when this launch is the relaunch that follows an update.
pub fn take_relaunch_marker() -> bool {
    let Some(home) = std::env::var_os("HOME") else { return false };
    let path = PathBuf::from(home).join(RELAUNCH_MARKER);
    let Ok(s) = std::fs::read_to_string(&path) else { return false };
    let _ = std::fs::remove_file(&path);
    let at: u64 = s.trim().parse().unwrap_or(0);
    crate::now_unix().saturating_sub(at) < 120
}
