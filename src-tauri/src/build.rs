//! Build integration without secrets: read-only `git` state for the config
//! repo, the user's own `gh` CLI (their auth, our allow-list of subcommands),
//! artifact download into the repo, and an explicit UF2 flash step.
//!
//! Build commits and pushes only the files the app edits (keymap, combos,
//! pointing), only when the user clicks Build, with the user's own git
//! credentials. Firmware is stored per commit in `<repo>/firmware/<sha>/` so a
//! flash can only ever use the build of the config that is on screen.
//! No tokens are stored.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::platform::ToolFamily;

/// A question `git` answers from the local repository (status, diff, rev-parse).
const LOCAL: Duration = Duration::from_secs(30);
/// A small question for GitHub (`gh run list`, `gh auth status`).
const QUERY: Duration = Duration::from_secs(60);
/// Anything that moves data to or from GitHub. Slow links and a sign-in window are normal;
/// a wait with no end is not.
const TRANSFER: Duration = Duration::from_secs(600);
/// How long a tool that has ended may keep its output open. Something it started can hold it
/// (a helper left running); what the tool itself wrote has been read by then.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);
/// How often a running tool is looked at, to notice one that ended while its output is held open.
const RUNNING_CHECK: Duration = Duration::from_millis(250);
/// The same once its output is closed and it is about to end.
const ENDING_CHECK: Duration = Duration::from_millis(10);

/// Keep a console window from flashing up for every `git`/`gh`/`curl` call
/// from the GUI app on Windows (CREATE_NO_WINDOW). No-op elsewhere.
pub(crate) fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Places a Windows installer puts `tool`, given an environment lookup:
/// `(variable, path below it)` pairs, in the order they are tried.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_install_paths(env: &dyn Fn(&str) -> Option<OsString>, tool: &str) -> Vec<PathBuf> {
    let spots: &[(&str, &str)] = match tool {
        "gh" => &[
            ("ProgramFiles", "GitHub CLI\\gh.exe"),
            ("ProgramFiles(x86)", "GitHub CLI\\gh.exe"),
            ("LOCALAPPDATA", "Programs\\GitHub CLI\\gh.exe"),
            ("USERPROFILE", "scoop\\shims\\gh.exe"),
        ],
        _ => &[
            ("ProgramFiles", "Git\\cmd\\git.exe"),
            ("ProgramFiles(x86)", "Git\\cmd\\git.exe"),
            ("LOCALAPPDATA", "Programs\\Git\\cmd\\git.exe"),
            ("USERPROFILE", "scoop\\shims\\git.exe"),
        ],
    };
    spots.iter().filter_map(|(var, rel)| env(var).map(|base| PathBuf::from(base).join(rel))).collect()
}

/// First `<dir>/<exe>` that exists, over the directories of a PATH value.
#[cfg_attr(not(windows), allow(dead_code))]
fn find_in_path(exe: &str, path_var: Option<OsString>) -> Option<PathBuf> {
    std::env::split_paths(&path_var?).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// `gh` or `git`: the fixed Homebrew/system locations on macOS; on Windows the
/// PATH, then the installer and scoop locations.
fn find_tool(tool: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        let exe = format!("{tool}.exe");
        find_in_path(&exe, std::env::var_os("PATH"))
            .or_else(|| windows_install_paths(&|k| std::env::var_os(k), tool).into_iter().find(|p| p.is_file()))
    } else {
        [format!("/opt/homebrew/bin/{tool}"), format!("/usr/local/bin/{tool}"), format!("/usr/bin/{tool}")]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
    }
}

pub(crate) fn git() -> PathBuf {
    if cfg!(windows) {
        find_tool("git").unwrap_or_else(|| PathBuf::from("git.exe"))
    } else {
        PathBuf::from("/usr/bin/git")
    }
}

pub(crate) fn find_gh() -> Option<PathBuf> {
    find_tool("gh")
}

/// A repo-relative path as git wants it: `/` separators on every OS.
fn git_path(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// What a finished tool left behind.
struct ToolOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// What a reader thread has collected from one pipe so far.
type Collected = Arc<Mutex<Vec<u8>>>;

/// Read a child's pipe to its end on a thread of its own, into `into`, then say so on `done`.
fn drain(pipe: Option<impl Read + Send + 'static>, into: &Collected, done: &mpsc::Sender<()>) -> std::io::Result<()> {
    let (into, done) = (into.clone(), done.clone());
    std::thread::Builder::new().name("tool-output".into()).spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => into.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        let _ = done.send(());
    })?;
    Ok(())
}

/// Run a tool to its end, or stop it after `limit`. Without a limit, a `git push` or a
/// `gh run download` on a dead connection kept its process and the thread waiting on it for as
/// long as the app ran, and the Build panel stayed busy for good.
fn run_tool(bin: &Path, args: &[&str], cwd: Option<&Path>, limit: Duration) -> Result<ToolOutput, String> {
    let mut cmd = Command::new(bin);
    hide_console(&mut cmd);
    ToolFamily::prepare(&mut cmd);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
    // Stopping only the process started here would leave what it started in turn running
    // (`git-remote-https`, `ssh`, the real git behind the Windows launcher), with the output
    // pipes and the threads reading them held open.
    let family = ToolFamily::of(&child);
    let deadline = Instant::now() + limit;
    let late = || {
        let tool = bin.file_stem().unwrap_or(bin.as_os_str()).to_string_lossy().to_string();
        format!("{tool} did not finish within {} seconds and was stopped. Check the connection, then try again.", limit.as_secs())
    };
    // Both pipes are read while the tool runs (a full pipe would block it).
    let (done, closed) = mpsc::channel();
    let collected: [Collected; 2] = Default::default();
    let readers = drain(child.stdout.take(), &collected[0], &done).and_then(|()| drain(child.stderr.take(), &collected[1], &done));
    drop(done);
    if let Err(e) = readers {
        family.stop(&mut child);
        return Err(format!("{}: {e}", bin.display()));
    }
    let mut open_pipes = 2;
    let mut ended: Option<(std::process::ExitStatus, Instant)> = None;
    let status = loop {
        if ended.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => ended = Some((status, Instant::now())),
                Ok(None) => {}
                Err(e) => {
                    family.stop(&mut child);
                    return Err(format!("{}: {e}", bin.display()));
                }
            }
        }
        let now = Instant::now();
        let wait = match ended {
            Some((status, _)) if open_pipes == 0 => break status,
            // The tool has ended but its output is still open: something it started holds it
            // (a helper left running). What the tool itself wrote is read after a moment.
            Some((status, at)) => match (at + OUTPUT_GRACE).checked_duration_since(now) {
                Some(left) if !left.is_zero() => left,
                _ => break status,
            },
            None if now >= deadline => {
                family.stop(&mut child);
                return Err(late());
            }
            // Its output is closed, so the tool is ending: this runs once or twice.
            None if open_pipes == 0 => ENDING_CHECK.min(deadline - now),
            None => RUNNING_CHECK.min(deadline - now),
        };
        if open_pipes == 0 {
            std::thread::sleep(wait);
        } else {
            match closed.recv_timeout(wait) {
                Ok(()) => open_pipes -= 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => open_pipes = 0,
            }
        }
    };
    let [stdout, stderr] = collected.map(|c| std::mem::take(&mut *c.lock().unwrap_or_else(|e| e.into_inner())));
    Ok(ToolOutput { success: status.success(), stdout, stderr })
}


fn run_within(bin: &Path, args: &[&str], cwd: Option<&Path>, limit: Duration) -> Result<String, String> {
    let out = run_tool(bin, args, cwd, limit)?;
    if out.success {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Run a tool and return its stdout, or its stderr as the error. Bounded by the longest limit;
/// callers that know their tool answers quickly use [`run_within`].
pub(crate) fn run(bin: &Path, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    run_within(bin, args, cwd, TRANSFER)
}

/// A scratch folder that is removed again however its owner returns.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("{prefix}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn check_repo(repo: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(repo);
    if !p.is_dir() || !p.join(".git").exists() {
        return Err("not a git repository".into());
    }
    Ok(p)
}

#[derive(serde::Serialize)]
pub struct RepoStatus {
    branch: String,
    ahead: u32,
    behind: u32,
    /// `git status --porcelain` lines
    changes: Vec<String>,
    /// origin URL, if any
    remote: Option<String>,
    /// owner/name when the remote is on github.com
    github: Option<String>,
    /// full sha of HEAD
    head: String,
}

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Turn an absolute (or repo-relative) path into a repo-relative one, refusing
/// anything outside the repository.
fn repo_rel(repo: &Path, path: &str) -> Result<String, String> {
    let outside = || format!("{path} is outside the repository");
    let pb = Path::new(path);
    let rel = if pb.is_absolute() { pb.strip_prefix(repo).map_err(|_| outside())? } else { pb };
    // Only plain names may remain. On Windows a path can be rooted without being absolute
    // (`\x`, `/x`, `C:x`); those used to pass as paths inside the repository.
    let mut clean = PathBuf::new();
    for part in rel.components() {
        match part {
            std::path::Component::Normal(name) => clean.push(name),
            std::path::Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    // Nothing left means the repository itself, which is not a file to commit.
    if clean.as_os_str().is_empty() {
        return Err(outside());
    }
    Ok(git_path(&clean))
}

#[tauri::command(async)]
pub fn git_repo_status(repo: String) -> Result<RepoStatus, String> {
    let p = check_repo(&repo)?;
    let run = |bin: &Path, args: &[&str], cwd: Option<&Path>| run_within(bin, args, cwd, LOCAL);
    let branch = run(&git(), &["rev-parse", "--abbrev-ref", "HEAD"], Some(&p))?.trim().to_string();
    let (mut ahead, mut behind) = (0u32, 0u32);
    if let Ok(counts) = run(&git(), &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"], Some(&p)) {
        let mut it = counts.split_whitespace();
        ahead = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        behind = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    }
    let changes = run(&git(), &["status", "--porcelain"], Some(&p))?
        .lines()
        .map(|l| l.to_string())
        .collect();
    let remote = run(&git(), &["remote", "get-url", "origin"], Some(&p)).ok().map(|s| s.trim().to_string());
    let github = remote.as_ref().and_then(|r| {
        let r = r.trim_end_matches(".git");
        r.split("github.com").nth(1).map(|rest| rest.trim_start_matches([':', '/']).to_string())
    });
    let head = run(&git(), &["rev-parse", "HEAD"], Some(&p))?.trim().to_string();
    Ok(RepoStatus { branch, ahead, behind, changes, remote, github, head })
}

/// Commit the named files (when they changed) and push the current branch when
/// it is ahead of its upstream. Other uncommitted files are left alone.
/// Returns the sha of HEAD afterwards: the commit GitHub Actions will build.
#[tauri::command(async)]
pub fn git_commit_push(repo: String, paths: Vec<String>, message: String) -> Result<String, String> {
    let p = check_repo(&repo)?;
    let mut rels = Vec::new();
    for path in &paths {
        let rel = repo_rel(&p, path)?;
        if p.join(&rel).exists() {
            rels.push(rel);
        }
    }
    if !rels.is_empty() {
        let mut add = vec!["add", "--"];
        add.extend(rels.iter().map(|s| s.as_str()));
        run(&git(), &add, Some(&p))?;
        let mut diff = vec!["diff", "--cached", "--quiet", "--"];
        diff.extend(rels.iter().map(|s| s.as_str()));
        if run(&git(), &diff, Some(&p)).is_err() {
            let msg = if message.trim().is_empty() { "Update keymap" } else { message.trim() };
            let mut commit = vec!["commit", "-m", msg, "--"];
            commit.extend(rels.iter().map(|s| s.as_str()));
            run(&git(), &commit, Some(&p))?;
        }
    }
    let ahead = run(&git(), &["rev-list", "--count", "@{upstream}..HEAD"], Some(&p))
        .map(|s| s.trim().parse::<u32>().unwrap_or(0))
        .map_err(|e| format!("branch has no upstream to push to: {e}"))?;
    if ahead > 0 {
        run(&git(), &["push"], Some(&p)).map_err(|e| format!("push failed: {e}"))?;
    }
    Ok(run(&git(), &["rev-parse", "HEAD"], Some(&p))?.trim().to_string())
}

/// Unified diff of one file inside the repo (working tree vs HEAD).
#[tauri::command(async)]
pub fn git_diff_file(repo: String, path: String) -> Result<String, String> {
    let p = check_repo(&repo)?;
    let rel = git_path(Path::new(&path).strip_prefix(&p).map_err(|_| "file is outside the repository".to_string())?);
    run_within(&git(), &["diff", "--no-color", "--", &rel], Some(&p), LOCAL)
}

#[derive(serde::Serialize)]
pub struct GhInfo {
    available: bool,
    logged_in: bool,
    detail: String,
}

#[tauri::command(async)]
pub fn gh_info() -> GhInfo {
    let Some(gh) = find_gh() else {
        return GhInfo { available: false, logged_in: false, detail: "gh CLI not found (macOS: brew install gh; Windows: winget install GitHub.cli)".into() };
    };
    match run_tool(&gh, &["auth", "status"], None, QUERY) {
        Ok(o) => {
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            GhInfo { available: true, logged_in: o.success, detail: text.lines().take(3).collect::<Vec<_>>().join(" ") }
        }
        Err(e) => GhInfo { available: true, logged_in: false, detail: e },
    }
}

/// Recent workflow runs for a branch (JSON from `gh run list`).
#[tauri::command(async)]
pub fn gh_run_list(repo: String, branch: String, limit: u32, commit: Option<String>) -> Result<String, String> {
    let gh = find_gh().ok_or("gh CLI not found")?;
    let lim = limit.clamp(1, 20).to_string();
    if !branch.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) {
        return Err("invalid branch name".into());
    }
    let p = check_repo(&repo)?;
    let mut args = vec!["run", "list", "--branch", &branch, "--limit", &lim, "--json", "databaseId,status,conclusion,displayTitle,createdAt,updatedAt,headSha,url"];
    if let Some(c) = commit.as_deref() {
        if !is_sha(c) {
            return Err("invalid commit sha".into());
        }
        args.extend(["--commit", c]);
    }
    run_within(&gh, &args, Some(&p), QUERY)
}

/// Download every artifact of a run into `<repo>/firmware/<sha>/` and list the uf2 files found.
#[tauri::command(async)]
pub fn gh_run_download(repo: String, run_id: u64, sha: String) -> Result<Vec<String>, String> {
    let gh = find_gh().ok_or("gh CLI not found")?;
    let p = check_repo(&repo)?;
    if !is_sha(&sha) {
        return Err("invalid commit sha".into());
    }
    let dest = p.join("firmware").join(&sha);
    // Removed again on every way out: a failed download used to leave its files in the
    // system's temporary folder.
    let tmp = ScratchDir::new(&format!("uk-artifacts-{run_id}"));
    let tmp_arg = tmp.0.to_str().ok_or("the temporary folder's path is not valid text")?;
    run(&gh, &["run", "download", &run_id.to_string(), "-D", tmp_arg], Some(&p))?;
    // Only now replace what an earlier download left: a failed one keeps the firmware it had.
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let mut found = Vec::new();
    fn walk(dir: &Path, dest: &Path, found: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    walk(&path, dest, found);
                } else if path.extension().map(|x| x == "uf2").unwrap_or(false) {
                    let target = dest.join(path.file_name().unwrap());
                    if std::fs::copy(&path, &target).is_ok() {
                        found.push(target.to_string_lossy().to_string());
                    }
                }
            }
        }
    }
    walk(&tmp.0, &dest, &mut found);
    found.sort();
    Ok(found)
}

/// List the uf2 files built from commit `sha` (`<repo>/firmware/<sha>/`).
/// Loose files elsewhere in `firmware/` are never offered: nothing ties them
/// to the config on screen.
#[tauri::command(async)]
pub fn list_firmware(repo: String, sha: String) -> Result<Vec<String>, String> {
    let p = check_repo(&repo)?;
    if !is_sha(&sha) {
        return Err("invalid commit sha".into());
    }
    let dir = p.join("firmware").join(&sha);
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let path = e.path();
            if path.extension().map(|x| x == "uf2").unwrap_or(false) {
                out.push(path.to_string_lossy().to_string());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Wait (up to `timeout_secs`) for a UF2 bootloader volume to mount, copy the
/// file onto it, and report. The user triggers this explicitly per half.
#[tauri::command(async)]
pub fn flash_uf2(path: String, timeout_secs: u64) -> Result<String, String> {
    let src = PathBuf::from(&path);
    if !src.is_file() || src.extension().map(|x| x != "uf2").unwrap_or(true) {
        return Err("not a .uf2 file".into());
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.clamp(5, 300));
    let volume = loop {
        if let Some(v) = find_uf2_volume() {
            break v;
        }
        if Instant::now() > deadline {
            return Err("no UF2 bootloader volume appeared (double-tap reset on the keyboard, or on the half you want to flash)".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let target = volume.join(src.file_name().unwrap());
    // The board reboots as soon as the file lands, which makes the copy report
    // "Device not configured" on macOS even though the write completed.
    // On Windows the same reboot cuts the drive mid-copy with a different
    // error each time (not ready, I/O device error, ...): if the drive is gone
    // by the time the copy reports, the board took the file and restarted.
    match std::fs::copy(&src, &target) {
        Ok(_) => {}
        Err(e) if cfg!(unix) && e.raw_os_error() == Some(6) => {}
        Err(_) if cfg!(windows) && !volume.exists() => {}
        Err(e) => return Err(format!("copy failed: {e}")),
    }
    // Wait for the volume to disappear = the board rebooted into the new firmware.
    let gone_deadline = Instant::now() + Duration::from_secs(15);
    while volume.exists() && Instant::now() < gone_deadline {
        std::thread::sleep(Duration::from_millis(300));
    }
    Ok(format!("{} → {}{}", src.file_name().unwrap().to_string_lossy(), volume.display(), if volume.exists() { " (volume still mounted)" } else { " (board rebooted)" }))
}

/// Every UF2 bootloader exposes `INFO_UF2.TXT` at the root of its volume.
const UF2_MARKER: &str = "INFO_UF2.TXT";

/// Drive roots a UF2 bootloader can mount on Windows: `D:\` to `Z:\`. A: and B:
/// are legacy floppies and C: is the system drive.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_drive_roots() -> Vec<PathBuf> {
    ('D'..='Z').map(|letter| PathBuf::from(format!("{letter}:\\"))).collect()
}

/// The first of `roots` whose top level holds the UF2 marker, judged by `exists`.
#[cfg_attr(not(windows), allow(dead_code))]
fn find_uf2_drive(roots: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    roots.iter().find(|root| exists(&root.join(UF2_MARKER))).cloned()
}

fn find_uf2_volume() -> Option<PathBuf> {
    if cfg!(windows) {
        return find_uf2_drive(&windows_drive_roots(), |p| p.exists());
    }
    let vols = std::fs::read_dir("/Volumes").ok()?;
    for e in vols.flatten() {
        let p = e.path();
        if p.join(UF2_MARKER).exists() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_rel_rejects_outside_paths() {
        // A folder that is absolute on the system the test runs on.
        let repo = if cfg!(windows) { Path::new(r"C:\r\cfg") } else { Path::new("/r/cfg") };
        let inside = repo.join("config").join("a.keymap");
        let other = repo.parent().unwrap().join("other").join("a.keymap");
        assert_eq!(repo_rel(repo, inside.to_str().unwrap()).unwrap(), "config/a.keymap");
        assert_eq!(repo_rel(repo, "config/a.keymap").unwrap(), "config/a.keymap");
        assert_eq!(repo_rel(repo, "./config/a.keymap").unwrap(), "config/a.keymap");
        assert!(repo_rel(repo, other.to_str().unwrap()).is_err());
        assert!(repo_rel(repo, "../x").is_err());
        assert!(repo_rel(repo, "config/../../x").is_err());
        // The repository itself is not a file to commit.
        assert!(repo_rel(repo, ".").is_err());
        assert!(repo_rel(repo, repo.to_str().unwrap()).is_err());
        // Rooted on every system. On Windows these are not "absolute" and used to pass.
        assert!(repo_rel(repo, "/r/other/a.keymap").is_err());
        if cfg!(windows) {
            assert!(repo_rel(repo, r"\r\other\a.keymap").is_err());
            assert!(repo_rel(repo, "C:x").is_err());
        }
    }

    #[test]
    fn git_paths_use_forward_slashes() {
        assert_eq!(git_path(Path::new("config").join("a.keymap").as_path()), "config/a.keymap");
        assert_eq!(git_path(Path::new("a.keymap")), "a.keymap");
    }

    #[test]
    fn uf2_drive_found_by_drive_letter() {
        let roots = windows_drive_roots();
        assert_eq!(roots.first().unwrap(), &PathBuf::from("D:\\"));
        assert_eq!(roots.last().unwrap(), &PathBuf::from("Z:\\"));
        assert_eq!(roots.len(), 23, "D: to Z: only; no floppies and no system drive");
        // Only E:\ carries the bootloader marker.
        let marker = PathBuf::from("E:\\").join("INFO_UF2.TXT");
        assert_eq!(find_uf2_drive(&roots, |p| p == marker), Some(PathBuf::from("E:\\")));
        // A drive with other files, or no drives with the marker: nothing to flash onto.
        let other = PathBuf::from("F:\\").join("notes.txt");
        assert_eq!(find_uf2_drive(&roots, |p| p == other), None);
        assert_eq!(find_uf2_drive(&roots, |_| false), None);
        // Two bootloaders (both halves in reset): the lower letter wins, deterministically.
        let (g, h) = (PathBuf::from("G:\\").join("INFO_UF2.TXT"), PathBuf::from("H:\\").join("INFO_UF2.TXT"));
        assert_eq!(find_uf2_drive(&roots, |p| p == g || p == h), Some(PathBuf::from("G:\\")));
    }

    #[test]
    fn uf2_drive_real_directory_marker() {
        let dir = std::env::temp_dir().join(format!("uk-uf2-drive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let roots = vec![dir.clone()];
        assert_eq!(find_uf2_drive(&roots, |p| p.exists()), None);
        std::fs::write(dir.join("INFO_UF2.TXT"), "UF2 Bootloader").unwrap();
        assert_eq!(find_uf2_drive(&roots, |p| p.exists()), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_tools_found_in_install_locations() {
        let env = |k: &str| match k {
            "ProgramFiles" => Some(OsString::from("C:\\Program Files")),
            "LOCALAPPDATA" => Some(OsString::from("C:\\Users\\u\\AppData\\Local")),
            _ => None,
        };
        let gh = windows_install_paths(&env, "gh");
        assert_eq!(gh.len(), 2, "unset variables are skipped");
        assert!(gh[0].ends_with("GitHub CLI\\gh.exe") || gh[0].to_string_lossy().ends_with("GitHub CLI\\gh.exe"));
        let git = windows_install_paths(&env, "git");
        assert!(git[0].to_string_lossy().ends_with("Git\\cmd\\git.exe"));
    }

    #[test]
    fn path_lookup_finds_executable() {
        let dir = std::env::temp_dir().join(format!("uk-path-lookup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gh.exe"), "").unwrap();
        let path = std::env::join_paths([Path::new("/nonexistent-uk"), dir.as_path()]).unwrap();
        assert_eq!(find_in_path("gh.exe", Some(path.clone())), Some(dir.join("gh.exe")));
        assert_eq!(find_in_path("git.exe", Some(path)), None);
        assert_eq!(find_in_path("gh.exe", None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tool that never finished used to hold its process and a thread for as long as the app ran.
    #[test]
    fn a_tool_that_does_not_finish_is_stopped_at_its_limit() {
        let (bin, args) = if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            (PathBuf::from(root).join("System32").join("PING.EXE"), vec!["-n", "20", "127.0.0.1"])
        } else {
            (PathBuf::from("/bin/sleep"), vec!["20"])
        };
        let started = Instant::now();
        let error = run_within(&bin, &args, None, Duration::from_millis(300)).unwrap_err();
        assert!(error.contains("did not finish within"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5), "stopped at the limit, not when the tool ended");
    }

    /// The id of the process a test script left in `file`.
    #[cfg(unix)]
    fn pid_in(file: &Path) -> libc::pid_t {
        std::fs::read_to_string(file).unwrap().trim().parse().unwrap()
    }

    #[cfg(unix)]
    fn gone_within(pid: libc::pid_t, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        // SAFETY: signal 0 only asks whether the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Stopping `git push` used to leave `git-remote-https` (or `ssh`) running with the app's
    /// output pipes open, and the threads reading them with it.
    #[cfg(unix)]
    #[test]
    fn a_stopped_tool_takes_what_it_started_with_it() {
        let scratch = ScratchDir::new("uk-family-test");
        std::fs::create_dir_all(&scratch.0).unwrap();
        let pid_file = scratch.0.join("pid");
        // The shell starts a second process, which inherits its output pipes, and waits for it.
        let script = format!("/bin/sleep 60 & echo $! > '{}'; wait", pid_file.display());
        let error = run_within(Path::new("/bin/sh"), &["-c", &script], None, Duration::from_secs(2)).unwrap_err();
        assert!(error.contains("did not finish within"), "{error}");
        assert!(gone_within(pid_in(&pid_file), Duration::from_secs(5)), "what the tool started is stopped with it");
    }

    /// A tool that ended while something it started still holds its output must not look
    /// unfinished until the time limit.
    #[cfg(unix)]
    #[test]
    fn a_tool_that_ended_is_not_kept_waiting_by_what_it_left_running() {
        let scratch = ScratchDir::new("uk-leftover-test");
        std::fs::create_dir_all(&scratch.0).unwrap();
        let pid_file = scratch.0.join("pid");
        let script = format!("/bin/sleep 60 & echo $! > '{}'; echo done", pid_file.display());
        let started = Instant::now();
        let out = run_within(Path::new("/bin/sh"), &["-c", &script], None, Duration::from_secs(40));
        // Close what the test opened, whatever the outcome.
        unsafe { libc::kill(pid_in(&pid_file), libc::SIGKILL) };
        assert_eq!(out.unwrap(), "done\n");
        assert!(started.elapsed() < Duration::from_secs(20), "returned when the tool ended, not at the limit");
    }

    /// More output than a pipe holds must not block the tool: both pipes are read while it runs.
    #[cfg(unix)]
    #[test]
    fn a_tool_with_much_output_on_both_pipes_finishes() {
        let script = "head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2; exit 3";
        let out = run_tool(Path::new("/bin/sh"), &["-c", script], None, Duration::from_secs(20)).unwrap();
        assert!(!out.success);
        assert_eq!((out.stdout.len(), out.stderr.len()), (300_000, 300_000));
    }

    #[test]
    fn a_failing_tool_reports_its_error_output() {
        let error = run_within(&git(), &["rev-parse", "--verify", "no-such-ref"], Some(&std::env::temp_dir()), LOCAL).unwrap_err();
        assert!(!error.is_empty());
        assert!(run_within(Path::new("no-such-tool-uk"), &[], None, LOCAL).is_err());
    }

    #[test]
    fn scratch_folders_are_unique_and_removed_when_dropped() {
        let (a, b) = (ScratchDir::new("uk-scratch-test"), ScratchDir::new("uk-scratch-test"));
        assert_ne!(a.0, b.0);
        std::fs::create_dir_all(a.0.join("nested")).unwrap();
        std::fs::write(a.0.join("nested").join("left.uf2"), "x").unwrap();
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists(), "a dropped scratch folder is removed with its contents");
    }

    #[test]
    fn sha_validation() {
        assert!(is_sha("caffea1caffea1caffea1caffea1caffea1caffe"));
        assert!(!is_sha("caffea1"));
        assert!(!is_sha("--upload-pack=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"));
    }

    fn sh(dir: &Path, args: &[&str]) {
        let o = Command::new(git()).args(args).current_dir(dir).output().unwrap();
        assert!(o.status.success(), "{:?}: {}", args, String::from_utf8_lossy(&o.stderr));
    }

    /// Commits only the named file and pushes it; unrelated changes stay uncommitted.
    #[test]
    fn commit_push_only_named_files() {
        let base = std::env::temp_dir().join(format!("uk-build-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (remote, work) = (base.join("remote.git"), base.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        sh(&base, &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
        sh(&work, &["init", "-q", "-b", "main"]);
        sh(&work, &["config", "user.email", "t@t"]);
        sh(&work, &["config", "user.name", "t"]);
        std::fs::write(work.join("a.keymap"), "one").unwrap();
        std::fs::write(work.join("notes.md"), "x").unwrap();
        sh(&work, &["add", "."]);
        sh(&work, &["commit", "-qm", "init"]);
        sh(&work, &["remote", "add", "origin", remote.to_str().unwrap()]);
        sh(&work, &["push", "-qu", "origin", "main"]);

        std::fs::write(work.join("a.keymap"), "two").unwrap();
        std::fs::write(work.join("notes.md"), "y").unwrap();
        let repo = work.to_string_lossy().to_string();
        let keymap = work.join("a.keymap").to_string_lossy().to_string();
        let sha = git_commit_push(repo.clone(), vec![keymap.clone()], "Update keymap".into()).unwrap();
        assert!(is_sha(&sha));
        let remote_head = run(&git(), &["rev-parse", "main"], Some(&remote)).unwrap();
        assert_eq!(remote_head.trim(), sha);
        let status = run(&git(), &["status", "--porcelain"], Some(&work)).unwrap();
        assert_eq!(status.trim(), "M notes.md");
        // Nothing changed: no new commit, same sha.
        assert_eq!(git_commit_push(repo, vec![keymap], "again".into()).unwrap(), sha);
        let _ = std::fs::remove_dir_all(&base);
    }
}
