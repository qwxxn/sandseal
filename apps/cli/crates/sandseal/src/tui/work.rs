//! What runs in the app while it keeps drawing: a sandseal command as a child process, its
//! output streamed into a pane, or work done in this process. Both report through the same
//! channel the background reads use.

use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use super::data::Update;
use super::model::{Action, Work};

pub enum Event {
    Line(String),
    Done { ok: bool, next: Option<Action> },
}

/// Runs `argv` — `sandseal …` — as this binary in a child. Without a terminal on either end it
/// asks nothing, which is the point: every question was asked in the app before it started.
/// Returns what stops it.
pub fn exec(argv: Vec<String>, tx: UnboundedSender<Update>) -> oneshot::Sender<()> {
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(async move {
        let ok = run_child(&argv, &tx, stopped).await.unwrap_or_else(|err| {
            send(&tx, Event::Line(format!("Cannot run it: {err:#}")));
            false
        });
        send(&tx, Event::Done { ok, next: None });
    });
    stop
}

async fn run_child(argv: &[String], tx: &UnboundedSender<Update>, stopped: oneshot::Receiver<()>) -> anyhow::Result<bool> {
    let exe = std::env::current_exe()?;
    let mut child = tokio::process::Command::new(exe)
        .args(argv.iter().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("NO_COLOR", "1")
        .kill_on_drop(true)
        .spawn()?;

    let out = forward(child.stdout.take(), tx.clone());
    let err = forward(child.stderr.take(), tx.clone());
    let status = tokio::select! {
        status = child.wait() => status?,
        _ = stopped => {
            child.kill().await?;
            child.wait().await?
        }
    };
    let _ = tokio::join!(out, err);

    if !status.success() {
        let how = status.code().map(|c| format!("exited with {c}")).unwrap_or_else(|| "was stopped".into());
        send(tx, Event::Line(format!("— {how} —")));
    }
    Ok(status.success())
}

fn forward<R: AsyncRead + Unpin + Send + 'static>(pipe: Option<R>, tx: UnboundedSender<Update>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(pipe) = pipe else { return };
        let mut reader = BufReader::new(pipe);
        let mut buf = Vec::new();
        while reader.read_until(b'\n', &mut buf).await.is_ok_and(|n| n > 0) {
            send(&tx, Event::Line(clean(&String::from_utf8_lossy(&buf))));
            buf.clear();
        }
    })
}

/// Does `work` here and reports what it says, or how it failed.
pub fn work(work: Work, tx: UnboundedSender<Update>) {
    tokio::spawn(async move {
        match work().await {
            Ok(outcome) => {
                for line in outcome.lines {
                    send(&tx, Event::Line(line));
                }
                send(&tx, Event::Done { ok: true, next: outcome.next });
            }
            Err(err) => {
                for line in format!("{err:#}").lines() {
                    send(&tx, Event::Line(line.to_string()));
                }
                send(&tx, Event::Done { ok: false, next: None });
            }
        }
    });
}

fn send(tx: &UnboundedSender<Update>, event: Event) {
    let _ = tx.send(Update::Work(event));
}

/// A line as a terminal would end up showing it: colours dropped, and of a line redrawn with
/// `\r` — a progress bar — only its last state.
fn clean(raw: &str) -> String {
    let raw = raw.trim_end_matches(['\n', '\r']);
    let last = raw.rsplit('\r').find(|part| !part.trim().is_empty()).unwrap_or("");
    let mut out = String::with_capacity(last.len());
    let mut chars = last.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                // Parameters, then one final byte in @..~.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reads_as_the_terminal_would_show_it() {
        assert_eq!(clean("\x1b[32m✓\x1b[0m built\n"), "✓ built");
        assert_eq!(clean("10%\r50%\r100%\r\n"), "100%");
        assert_eq!(clean("a\tb"), "a    b");
    }
}
