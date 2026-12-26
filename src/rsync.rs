//! Pushing finished downloads elsewhere with the system `rsync`.

use crate::config::{self, AppConfig};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// Fail instead of waiting for a password or a host key to be confirmed
const BATCH_SSH: &str = "ssh -o BatchMode=yes -o ConnectTimeout=10";

/// Give up on a server that went silent, in seconds: the other syncs wait for this one
const IO_TIMEOUT: &str = "--timeout=300";

/// Where a finished download stands
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum SyncState {
    #[default]
    None,
    Queued,
    Syncing,
    Synced,
    /// Why, in one line
    Failed(String),
}

#[derive(Debug, PartialEq)]
enum Kind {
    Local,
    /// `host:path`, over a remote shell
    Ssh,
    /// `rsync://` or `host::module`, where a remote shell means something else
    Daemon,
}

/// As rsync reads it: remote if there is a `:` before the first `/`
fn kind(destination: &str) -> Kind {
    if destination.starts_with("rsync://") {
        return Kind::Daemon;
    }
    let host = destination.split('/').next().unwrap_or_default();
    let host = host.split_once('@').filter(|(user, _)| !user.contains(':')).map_or(host, |(_, host)| host);
    // The colons within "[fe80::1]" are part of the address
    let host = host.strip_prefix('[').and_then(|h| h.split_once(']')).map_or(host, |(_, rest)| rest);
    match host.split_once(':') {
        None => Kind::Local,
        Some((_, rest)) if rest.starts_with(':') => Kind::Daemon,
        Some(_) => Kind::Ssh,
    }
}

/// The extra arguments, split as a shell would
pub fn split_args(extra: &str) -> Result<Vec<String>, String> {
    shlex::split(extra).ok_or_else(|| "Unbalanced quote or trailing backslash in the rsync arguments".into())
}

/// `-e`, also inside a cluster like `-ze`, or `--rsh`
fn sets_shell(arg: &str) -> bool {
    match arg.strip_prefix("--") {
        Some(long) => long == "rsh" || long.starts_with("rsh="),
        None => arg.strip_prefix('-').is_some_and(|short| short.chars().take_while(char::is_ascii_alphabetic).any(|c| c == 'e')),
    }
}

/// `file` as `./…` from `root`, which `--relative` recreates at the destination
fn relative(root: &Path, file: &Path) -> Option<PathBuf> {
    let rest = file.strip_prefix(root).ok()?;
    // A ".." left in the rest would lead out of the destination
    let inside = rest.components().all(|c| matches!(c, Component::Normal(_)));
    (inside && !rest.as_os_str().is_empty()).then(|| Path::new(".").join(rest))
}

/// The directory to send `files` from: `configured`, the download root, unless
/// one was saved elsewhere, and then `own`, the directory of that download
pub fn root(configured: PathBuf, own: PathBuf, files: &[PathBuf]) -> PathBuf {
    if files.iter().all(|f| relative(&configured, f).is_some()) {
        configured
    } else {
        own
    }
}

/// The arguments of one run; `files` are relative to its directory
fn arguments(config: &AppConfig, files: &[PathBuf]) -> Result<Vec<OsString>, String> {
    let destination = config.rsync_destination.trim();
    let extra = split_args(&config.rsync_extra_args)?;
    let mut args: Vec<OsString> = vec!["-aR".into()];
    if config.rsync_delete_local {
        args.push("--remove-source-files".into());
    }
    if kind(destination) != Kind::Local {
        args.push(IO_TIMEOUT.into());
    }
    if kind(destination) == Kind::Ssh && !extra.iter().any(|a| sets_shell(a)) {
        args.extend(["-e".into(), BATCH_SSH.into()]);
    }
    args.extend(extra.into_iter().map(OsString::from));
    args.push("--".into());
    args.extend(files.iter().map(|f| f.clone().into_os_string()));
    args.push(match kind(destination) {
        // No shell expands "~" here, and a relative path would start at the download root
        Kind::Local => config::absolute(destination).into_os_string(),
        _ => destination.into(),
    });
    Ok(args)
}

/// The last line of `stderr` that says what went wrong, not only that something did
fn reason(stderr: &str) -> Option<&str> {
    let lines = || stderr.lines().rev().map(str::trim).filter(|l| !l.is_empty());
    lines()
        .find(|l| !l.starts_with("rsync error:") && !l.starts_with("rsync: connection unexpectedly closed"))
        .or_else(|| lines().next())
}

/// Make a daemon that wants a password refuse at once: without the variable, rsync
/// asks on the terminal, whatever its stdin is. `current` is the user's own value.
fn never_ask(command: &mut Command, current: Option<&OsStr>) {
    if current.is_none() {
        command.env("RSYNC_PASSWORD", "");
    }
}

async fn run(mut command: Command) -> Result<(), String> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    let output = command.output().await.map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "rsync is not installed".to_string(),
        _ => format!("Cannot run rsync: {e}"),
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(reason(&stderr).map_or_else(|| format!("rsync failed, {}", output.status), str::to_string))
}

/// Remove the folders that `files` leave empty, up to but not including `root`
fn prune(root: &Path, files: &[PathBuf]) {
    for file in files {
        for folder in file.ancestors().skip(1).take_while(|f| *f != root && f.starts_with(root)) {
            // Only ever removes an empty one
            if std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

/// Send `files`, all under `root`, to the configured destination
pub async fn sync(config: &AppConfig, root: &Path, files: &[PathBuf]) -> Result<(), String> {
    // A retry after `--remove-source-files` sent only some finds the others gone
    let present: Vec<&PathBuf> = files.iter().filter(|f| f.exists()).collect();
    if present.is_empty() {
        return Err("The local files are gone".into());
    }
    let relative = present
        .iter()
        .map(|file| relative(root, file).ok_or_else(|| format!("{} is outside {}", file.display(), root.display())))
        .collect::<Result<Vec<_>, _>>()?;
    let destination = config.rsync_destination.trim();
    // It may have been cleared since this was queued, and rsync could take "" for here
    if destination.is_empty() {
        return Err("No rsync destination is set".into());
    }
    // Onto itself, `--remove-source-files` would delete the only copy
    if kind(destination) == Kind::Local {
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        let target = real(&config::absolute(destination));
        if target.is_some() && target == real(root) {
            return Err("The rsync destination is the download directory".into());
        }
    }
    let mut command = Command::new("rsync");
    command.args(arguments(config, &relative)?).current_dir(root);
    never_ask(&mut command, std::env::var_os("RSYNC_PASSWORD").as_deref());
    run(command).await?;
    if config.rsync_delete_local {
        prune(root, files);
    }
    Ok(())
}

/// `config` for runs that check and connect, but change nothing
pub fn dry_run(config: &AppConfig) -> AppConfig {
    AppConfig {
        // In front, where no "#" of the user's can make it a comment
        rsync_extra_args: format!("--dry-run {}", config.rsync_extra_args),
        rsync_delete_local: false,
        ..config.clone()
    }
}

/// Send the files of one download; `own` is the directory it was saved under
pub async fn push(config: &AppConfig, own: PathBuf, files: &[PathBuf]) -> Result<(), String> {
    let root = root(config.output_path(), own, files);
    sync(config, &root, files).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::temp_dir;

    fn config(destination: &str, extra: &str, delete: bool) -> AppConfig {
        AppConfig {
            rsync_destination: destination.into(),
            rsync_extra_args: extra.into(),
            rsync_delete_local: delete,
            ..AppConfig::default()
        }
    }

    fn args(config: &AppConfig) -> Vec<String> {
        let files = ["./Void Rivals (2023)/issue 1.cbz".into()];
        arguments(config, &files).unwrap().into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn relative_paths_keep_the_series_folder() {
        let root = Path::new("/comics");
        let file = Path::new("/comics/Void Rivals (2023)/issue.cbz");
        assert_eq!(relative(root, file).unwrap().to_str(), Some("./Void Rivals (2023)/issue.cbz"));
        assert_eq!(relative(root, Path::new("/elsewhere/issue.cbz")), None);
        assert_eq!(relative(root, root), None);
        assert_eq!(relative(root, Path::new("/comics/../other/issue.cbz")), None);
    }

    #[test]
    fn a_dry_run_never_deletes() {
        let args = args(&dry_run(&config("/mnt/comics", "--bwlimit=9 # slow", true)));
        assert_eq!(args[..4], ["-aR", "--dry-run", "--bwlimit=9", "--"]);
    }

    #[tokio::test]
    async fn series_folder_packs_reach_the_arguments() {
        use crate::archive::tests::zip_of;
        use crate::download::{tests as downloads, Lookup, Outcome};
        for staged in [false, true] {
            let base = temp_dir();
            let out = base.join("out");
            let series = out.join("Saga (2012)");
            std::fs::create_dir_all(&series).unwrap();
            std::fs::write(series.join("old.cbz"), "0").unwrap();
            let zip = zip_of(&[("One.cbz", b"1"), ("extra/Two.cbz", b"2")]);
            let (vine, _) = crate::comicvine::tests::mock("200 OK").await;

            // Looked up, pre-filled by `D`, typed outside, and typed by way of ".."
            for (typed, prefilled, sent) in [
                (out.clone(), false, "./Saga (2012)/"),
                (series.clone(), true, "./Saga (2012)/"),
                (base.join("elsewhere"), false, "./p/"),
                (out.join("../dotted"), false, "./p/"),
            ] {
                let mut options = downloads::into_dir(&typed);
                options.config.use_local_staging = staged;
                options.config.staging_dir = base.join("stage").to_str().unwrap().into();
                let looked_up = typed == out;
                options.series = looked_up.then(|| Lookup { vine: vine.clone(), hint: None, picked: None });
                options.folder = prefilled.then(String::new);
                let Outcome::Saved(saved) = downloads::download_with("p.zip", &zip, &options).await.unwrap() else {
                    panic!("not saved")
                };

                let from = root(out.clone(), options.config.output_path(), &saved.paths);
                let files: Vec<PathBuf> = saved.paths.iter().map(|f| relative(&from, f).unwrap()).collect();
                let args = arguments(&config("s:/c", "", true), &files).unwrap();
                let listed: Vec<_> = args.iter().skip_while(|a| *a != "--").skip(1).collect();
                let expected = [format!("{sent}One.cbz"), format!("{sent}extra/Two.cbz"), "s:/c".into()].map(OsString::from);
                assert_eq!(listed, expected.iter().collect::<Vec<_>>(), "{typed:?} {staged}");
            }
            std::fs::remove_dir_all(base).unwrap();
        }
    }

    #[test]
    fn detects_remote_destinations() {
        for (destination, expected) in [
            ("server:/mnt/comics", Kind::Ssh),
            ("user@host:/comics/", Kind::Ssh),
            ("host:", Kind::Ssh),
            ("/mnt/comics", Kind::Local),
            ("~/comics", Kind::Local),
            ("/mnt/a:b", Kind::Local),
            ("./a:b", Kind::Local),
            ("host::module", Kind::Daemon),
            ("rsync://host/module", Kind::Daemon),
            ("user@[fe80::1]:/comics", Kind::Ssh),
            ("[2001:db8::1]:/comics", Kind::Ssh),
            ("[2001:db8::1]::module", Kind::Daemon),
            ("rsync://[2001:db8::1]/module", Kind::Daemon),
            // Brackets in a path are no address
            ("host:comics[1]", Kind::Ssh),
            ("host:a@[b]", Kind::Ssh),
        ] {
            assert_eq!(kind(destination), expected, "{destination}");
        }
    }

    #[test]
    fn builds_arguments() {
        let file = "./Void Rivals (2023)/issue 1.cbz";
        assert_eq!(args(&config("s:/c", "", false)), ["-aR", IO_TIMEOUT, "-e", BATCH_SSH, "--", file, "s:/c"]);
        assert_eq!(args(&config("/c", "", true)), ["-aR", "--remove-source-files", "--", file, "/c"]);
        assert_eq!(
            args(&config("s:/c", r#"-e "ssh -p 2222" --bwlimit=100"#, false)),
            ["-aR", IO_TIMEOUT, "-e", "ssh -p 2222", "--bwlimit=100", "--", file, "s:/c"]
        );
        for own in ["--rsh=ssh", "--rsh ssh", "-zessh", "-ze ssh"] {
            assert!(!args(&config("s:/c", own, false)).contains(&BATCH_SSH.to_string()), "{own}");
        }
        assert!(args(&config("s:/c", "--exclude=x -z", false)).contains(&BATCH_SSH.to_string()));
        assert!(!args(&config("s::m", "", false)).contains(&"-e".to_string()));
        assert!(arguments(&config("s:/c", "-e \"ssh", false), &[]).is_err());
        let home = dirs::home_dir().unwrap().join("c").display().to_string();
        assert_eq!(args(&config("~/c", "", false)).last(), Some(&home));
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_missing_password_is_empty_and_a_set_one_is_kept() {
        for (current, expected) in [(None, Some(OsStr::new(""))), (Some(OsStr::new("mine")), None)] {
            let mut command = Command::new("rsync");
            never_ask(&mut command, current);
            // What is not changed here, rsync inherits
            let changed = command.as_std().get_envs().find(|(name, _)| *name == "RSYNC_PASSWORD");
            assert_eq!(changed.and_then(|(_, value)| value), expected);
        }
    }

    #[tokio::test]
    async fn reports_why_a_run_failed() {
        assert_eq!(run(shell("echo chatter; exit 0")).await, Ok(()));
        let failed = "echo 'Permission denied (publickey).' >&2; \
                      echo 'rsync: connection unexpectedly closed (0 bytes)' >&2; \
                      echo 'rsync error: unexplained error (code 255)' >&2; exit 255";
        assert_eq!(run(shell(failed)).await, Err("Permission denied (publickey).".into()));
        assert!(run(shell("exit 3")).await.unwrap_err().contains('3'));
        let missing = Command::new("/nonexistent/rsync");
        assert_eq!(run(missing).await, Err("rsync is not installed".into()));
    }

    #[tokio::test]
    async fn refuses_to_sync_onto_the_download_directory() {
        let root = temp_dir();
        let file = root.join("a.cbz");
        std::fs::write(&file, "a").unwrap();
        let onto = config(root.to_str().unwrap(), "", true);
        assert!(sync(&onto, &root, std::slice::from_ref(&file)).await.is_err());
        assert!(file.exists());
        assert!(sync(&config("", "", true), &root, std::slice::from_ref(&file)).await.is_err());
        let gone = [root.join("gone.cbz")];
        assert_eq!(sync(&onto, &root, &gone).await, Err("The local files are gone".into()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prunes_only_empty_folders_under_the_root() {
        let root = temp_dir();
        let [gone, kept] = ["Gone (2023)", "Kept (2024)"].map(|name| root.join(name));
        std::fs::create_dir_all(gone.join("inner")).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("other.cbz"), "x").unwrap();
        prune(&root, &[gone.join("inner/a.cbz"), kept.join("b.cbz")]);
        assert!(!gone.exists() && kept.exists() && root.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
