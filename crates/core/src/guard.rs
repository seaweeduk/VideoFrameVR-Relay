//! In child mode each outside tool has a small, independent reaper. Its stdin
//! closes on cancellation, Relay shutdown or abrupt death, including SIGKILL.

use std::io;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use rustix::process::{self, Pid, Signal, WaitId, WaitIdOptions, WaitOptions};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe::Receiver;
use tokio::signal::unix::{SignalKind, signal};

pub(crate) const ARG: &str = "--guard-tool";

/// Handle a tool invocation before the headless executable starts a runtime or opens the store.
#[doc(hidden)]
pub fn tool_guard() -> Option<ExitCode> {
    if std::env::args_os().nth(1)? != ARG {
        return None;
    }
    Some(match run() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("Can't run a video tool: {e}");
            ExitCode::FAILURE
        }
    })
}

fn run() -> io::Result<ExitStatus> {
    let mut args = std::env::args_os().skip(2);
    let tool = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    process::set_child_subreaper(Some(process::getpid()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let _entered = runtime.enter();
    // Install handlers before spawning. exec resets caught signals for the tool,
    // unlike an inherited signal mask or an ignored signal.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut changed = signal(SignalKind::child())?;
    let mut pipe = Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned()?)?;
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()?;
    let group = Pid::from_child(&child);
    let result = runtime.block_on(async {
        let mut byte = [0];
        loop {
            tokio::select! {
                ready = pipe.read(&mut byte) => break ready.map(drop),
                _ = terminate.recv() => break Ok(()),
                _ = interrupt.recv() => break Ok(()),
                _ = changed.recv() => {
                    // SIGCHLD may also mean a stop, or an adopted helper exiting.
                    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
                    if rustix::io::retry_on_intr(|| process::waitid(WaitId::Pid(group), flags))?.is_some() {
                        break Ok(());
                    }
                }
            }
        }
    });
    // The leader has not been reaped, so this group can't have been reused.
    let _ = process::kill_process_group(group, Signal::KILL);
    let status = child.wait()?;
    reap_descendants()?;
    result?;
    Ok(status)
}

fn reap_descendants() -> io::Result<()> {
    // A helper may have made its own session. As a subreaper we adopt it
    // when its parent exits. Only signal our own still-unreaped children.
    loop {
        match rustix::io::retry_on_intr(|| process::wait(WaitOptions::NOHANG)) {
            Err(rustix::io::Errno::CHILD) => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(Some(_)) => continue,
            Ok(None) => {}
        }
        let children = std::fs::read_to_string("/proc/thread-self/children")?;
        for pid in children
            .split_whitespace()
            .filter_map(|s| s.parse().ok().and_then(Pid::from_raw))
        {
            let _ = process::kill_process(pid, Signal::KILL);
        }
        rustix::io::retry_on_intr(|| process::wait(WaitOptions::empty()))?;
    }
}
