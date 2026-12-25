//! Desktop notifications for finished downloads, by way of `notify-send` or
//! `osascript`, with the terminal's bell and OSC 9 where neither works.

use std::collections::HashSet;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Longest a notifier may take before it counts as failed
const TIMEOUT: Duration = Duration::from_secs(10);
const APP: &str = "rustcomic";

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

/// What became of the downloads since the queue was last empty. Cancelled ones
/// are not counted.
#[derive(Debug, Default)]
pub struct Batch {
    finished: usize,
    failed: usize,
    synced: usize,
    sync_failed: usize,
    /// Finished downloads whose automatic sync is still to end
    syncing: HashSet<u64>,
}

impl Batch {
    /// A download ended; `will_sync` if an automatic sync of it follows
    pub fn downloaded(&mut self, id: u64, ok: bool, will_sync: bool) {
        match ok {
            true => self.finished += 1,
            false => self.failed += 1,
        }
        if will_sync {
            self.syncing.insert(id);
        }
    }

    /// A sync ended. Returns false if it is not one this batch waits for.
    pub fn synced(&mut self, id: u64, ok: bool) -> bool {
        let awaited = self.syncing.remove(&id);
        if awaited {
            match ok {
                true => self.synced += 1,
                false => self.sync_failed += 1,
            }
        }
        awaited
    }

    pub fn is_syncing(&self) -> bool {
        !self.syncing.is_empty()
    }

    /// The summary, if anything finished or failed, and a new batch
    pub fn take(&mut self) -> Option<Notice> {
        let Batch { finished, failed, synced, sync_failed, .. } = std::mem::take(self);
        let downloads = |n| if n == 1 { "download" } else { "downloads" };
        let and_synced = if synced == finished { " & synced" } else { "" };
        let mut body = match (finished, failed) {
            (0, 0) => return None,
            (0, _) => format!("{failed} {} failed", downloads(failed)),
            (_, 0) if sync_failed == 0 => format!("{finished} {} finished{and_synced}", downloads(finished)),
            (_, 0) => format!("{finished} finished"),
            _ => format!("{finished} finished{and_synced}, {failed} failed"),
        };
        if sync_failed > 0 {
            body += &format!(" ({sync_failed} sync failed)");
        }
        Some(Notice { title: APP.into(), body })
    }
}

/// The notice of one download; `synced` is how its automatic sync went
pub fn item(name: &str, ok: bool, synced: Option<bool>) -> Notice {
    let title = match (ok, synced) {
        (false, _) => "Download failed",
        (true, None) => "Download finished",
        (true, Some(true)) => "Download finished & synced",
        (true, Some(false)) => "Download finished, sync failed",
    };
    Notice { title: title.into(), body: name.into() }
}

/// Without control characters, which a terminal would obey
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Each text is an argument of its own: no shell reads them
fn notify_send(notice: &Notice) -> Command {
    // Most notification servers read the body as markup
    let body = plain(&notice.body).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut command = Command::new("notify-send");
    // After "--", a text that starts with "-" is no option
    command.arg(format!("--app-name={APP}")).arg("--").arg(plain(&notice.title)).arg(body);
    command
}

/// The texts reach the script as its arguments, never as part of its source
fn osascript(notice: &Notice) -> Command {
    let mut command = Command::new("osascript");
    for line in ["on run argv", "display notification (item 2 of argv) with title (item 1 of argv)", "end run"] {
        command.arg("-e").arg(line);
    }
    // The first is never taken for an option, and no later one is looked at
    let title = match notice.title.as_str() {
        APP => APP.to_string(),
        title => format!("{APP}: {}", plain(title)),
    };
    command.arg(title).arg(plain(&notice.body));
    command
}

/// The command that shows `notice` on this system
pub fn desktop(notice: &Notice) -> Command {
    if cfg!(target_os = "macos") {
        osascript(notice)
    } else {
        notify_send(notice)
    }
}

/// Run a notifier without any of the terminal. False if it is missing or fails.
pub async fn run(mut command: Command) -> bool {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let status = tokio::time::timeout(TIMEOUT, command.status()).await;
    matches!(status, Ok(Ok(status)) if status.success())
}

/// An OSC 9 notification and a bell; neither moves the cursor or draws
pub fn terminal(notice: &Notice) -> String {
    format!("\x1b]9;{}: {}\x1b\\\x07", plain(&notice.title), plain(&notice.body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<String> {
        command.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn sums_up_a_batch() {
        // (ok, how its sync went), and the summary
        type Case<'a> = (&'a [(bool, Option<bool>)], Option<&'a str>);
        let cases: [Case; 9] = [
            (&[], None),
            (&[(true, None)], Some("1 download finished")),
            (&[(true, Some(true)); 3], Some("3 downloads finished & synced")),
            (&[(true, None), (true, None), (false, None)], Some("2 finished, 1 failed")),
            (&[(true, Some(true)), (true, Some(true)), (true, Some(false))], Some("3 finished (1 sync failed)")),
            (&[(true, Some(true)), (false, None)], Some("1 finished & synced, 1 failed")),
            (&[(true, Some(false)), (false, None)], Some("1 finished, 1 failed (1 sync failed)")),
            (&[(false, None)], Some("1 download failed")),
            (&[(false, None), (false, None)], Some("2 downloads failed")),
        ];
        let mut batch = Batch::default();
        for (downloads, expected) in cases {
            for (id, (ok, sync)) in downloads.iter().enumerate() {
                batch.downloaded(id as u64, *ok, sync.is_some());
            }
            for (id, (_, sync)) in downloads.iter().enumerate() {
                let Some(sync) = sync else { continue };
                assert!(batch.is_syncing() && batch.synced(id as u64, *sync));
                // Counted once
                assert!(!batch.synced(id as u64, *sync));
            }
            assert!(!batch.is_syncing());
            assert_eq!(batch.take().map(|n| n.body).as_deref(), expected, "{downloads:?}");
        }
    }

    #[test]
    fn texts_stay_single_arguments() {
        let hostile = "-h \"; rm -rf ~ `id` $(id)\n' \x1b]0;x\x07 & <b>";
        let notice = item(hostile, false, None);
        let sent = args(&notify_send(&notice));
        assert_eq!(sent[..3], ["--app-name=rustcomic", "--", "Download failed"]);
        assert_eq!(sent[3..], ["-h \"; rm -rf ~ `id` $(id)' ]0;x &amp; &lt;b&gt;"]);

        let sent = args(&osascript(&notice));
        // The script is the same whatever the texts are
        assert_eq!(sent[..6], args(&osascript(&item("x", true, None)))[..6]);
        assert_eq!(sent[6..], ["rustcomic: Download failed", "-h \"; rm -rf ~ `id` $(id)' ]0;x & <b>"]);

        let written = terminal(&notice);
        assert_eq!(written.matches('\x1b').count(), 2);
        assert!(written.starts_with("\x1b]9;Download failed: -h") && written.ends_with("\x1b\\\x07"));
        assert_eq!(written.matches('\x07').count(), 1);
    }

    #[tokio::test]
    async fn a_missing_or_failing_notifier_is_only_reported() {
        assert!(!run(Command::new("/nonexistent/notify-send")).await);
        #[cfg(unix)]
        {
            assert!(!run(Command::new("false")).await);
            assert!(run(Command::new("true")).await);
        }
    }
}
