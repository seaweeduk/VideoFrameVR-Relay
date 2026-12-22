//! Running an outside program with a time limit, its output captured, and its whole process
//! tree killed when it runs over or the caller gives up.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{ChildStderr, ChildStdout, Command};

pub(crate) struct Ran {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    /// Stopped early because a line of its stderr asked for it.
    pub(crate) stopped: bool,
}

#[derive(Debug)]
pub(crate) enum RunError {
    Start(io::Error),
    TimedOut,
    Wait(io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Start(e) => write!(f, "can't start: {e}"),
            RunError::TimedOut => f.write_str("ran over its time limit"),
            RunError::Wait(e) => write!(f, "lost track of it: {e}"),
        }
    }
}

/// A command with no input, no console window, and its own process group.
pub(crate) fn command(program: &std::path::Path, child: bool) -> Command {
    #[cfg(target_os = "linux")]
    if child {
        // A private lifetime pipe, never the player's pipes. The guard owns the
        // tool's process group and can still stop it if Relay itself crashes.
        let mut guard = Command::new("/proc/self/exe");
        guard
            .process_group(0)
            .arg(crate::guard::ARG)
            .arg(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        return guard;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = child;
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command
}

#[cfg(unix)]
use tokio::process::Child;

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;

#[cfg(windows)]
fn spawn(command: Command) -> io::Result<Child> {
    use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};

    // Start suspended so even the launcher's first child belongs to the job.
    // Closing the last handle (including on process exit) ends the whole job.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    CommandWrap::from(command)
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(KillOnDrop)
        .wrap(JobObject)
        .spawn()
}

#[cfg(unix)]
fn spawn(mut command: Command) -> io::Result<Child> {
    command.spawn()
}

pub(crate) async fn run(command: Command, limit: Duration) -> Result<Ran, RunError> {
    let (mut tree, mut out, mut err) = Tree::start(command).map_err(RunError::Start)?;
    let work = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        tokio::try_join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr))?;
        Ok(Ran {
            success: tree.wait().await?.success(),
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            stopped: false,
        })
    };
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| RunError::TimedOut)?
        .map_err(RunError::Wait)
}

/// Like [`run`], but stops the whole tree as soon as `stop` says yes to a line of its
/// stderr, keeping what it printed until then.
pub(crate) async fn run_until(
    command: Command,
    limit: Duration,
    stop: impl Fn(&str) -> bool,
) -> Result<Ran, RunError> {
    let (mut tree, mut out, err) = Tree::start(command).map_err(RunError::Start)?;
    let work = async {
        let mut stdout = Vec::new();
        let mut stderr = String::new();
        let mut stopped = false;
        let read_err = async {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                stderr.push_str(&line);
                stderr.push('\n');
                if stop(&line) {
                    stopped = true;
                    tree.kill();
                    break;
                }
            }
        };
        let (read, ()) = tokio::join!(out.read_to_end(&mut stdout), read_err);
        read.map_err(RunError::Wait)?;
        let status = tree.wait().await.map_err(RunError::Wait)?;
        Ok(Ran {
            success: status.success() && !stopped,
            stdout,
            stderr,
            stopped,
        })
    };
    match tokio::time::timeout(limit, work).await {
        Ok(ran) => ran,
        Err(_) => Err(RunError::TimedOut),
    }
}

pub(crate) struct Tree {
    child: Child,
    #[cfg(unix)]
    stop: Stop,
}

#[cfg(unix)]
enum Stop {
    Group,
    Guard(Option<tokio::process::ChildStdin>),
}

impl Tree {
    pub(crate) fn start(command: Command) -> io::Result<(Self, ChildStdout, ChildStderr)> {
        let mut child = spawn(command)?;
        #[cfg(unix)]
        let pipes = (child.stdout.take(), child.stderr.take());
        #[cfg(windows)]
        let pipes = (child.stdout().take(), child.stderr().take());
        let (Some(out), Some(err)) = pipes else {
            return Err(io::Error::other("no output pipes"));
        };
        #[cfg(unix)]
        let stop = match child.stdin.take() {
            Some(pipe) => Stop::Guard(Some(pipe)),
            None => Stop::Group,
        };
        Ok((
            Self {
                child,
                #[cfg(unix)]
                stop,
            },
            out,
            err,
        ))
    }

    pub(crate) fn kill(&mut self) {
        #[cfg(unix)]
        if let Stop::Guard(pipe) = &mut self.stop {
            pipe.take();
            return;
        }
        #[cfg(unix)]
        if let Some(group) = self
            .child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        #[cfg(windows)]
        let _ = self.child.start_kill();
    }

    pub(crate) async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        self.child.wait().await
    }
}

// Windows closes the job with the child. On Unix kill the group while its
// leader still owns the pid. Once wait has reaped it, id() returns None.
#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}
