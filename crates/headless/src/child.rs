//! Private control pipes for the lifetime of one player process.

use std::io;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::ExitCode;

use relay_core::{ChildLink, Command, Options, Relay, Serve, ToolsState, TwitchService, setup};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::mpsc;

fn pipe(fd: u8) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .ok()
        .filter(|path| path.as_os_str().as_encoded_bytes().starts_with(b"pipe:["))
}

pub(super) fn run(root: Option<PathBuf>, twitch: TwitchService) -> ExitCode {
    let (input, output, errors) = (pipe(0), pipe(1), pipe(2));
    if errors.is_some() && (errors == output || errors == input) {
        // A diagnostic here would itself go into a control pipe.
        return ExitCode::from(2);
    }
    if input.is_none() || output.is_none() || input == output {
        eprintln!("Relay needs private input and output pipes from the player.");
        return ExitCode::from(2);
    }
    let Some(root) = root.filter(|dir| !dir.as_os_str().is_empty()) else {
        eprintln!("Give Relay a separate folder with --root DIR.");
        return ExitCode::from(2);
    };
    let mut relay = match Relay::start(Options {
        root: Some(root),
        twitch,
        serve: Serve::Child,
        ..Options::default()
    }) {
        Ok(relay) => relay,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(link) = relay.take_child_link() else {
        return ExitCode::FAILURE;
    };
    match relay.runtime_handle().block_on(control(&relay, link)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Lost the connection to the player: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn control(relay: &Relay, link: ChildLink) -> io::Result<()> {
    let input = Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned()?)?;
    let output = Sender::from_owned_fd(io::stdout().as_fd().try_clone_to_owned()?)?;
    let (tx, rx) = mpsc::channel(8);
    // Even a full output pipe must not keep Relay alive after the player quits.
    tokio::select! {
        result = actions(relay, input, tx) => result,
        result = events(relay, link, output, rx) => result,
        () = super::stopped() => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Setup {
        request: u64,
        command: setup::Request,
    },
    RetryTools {},
    Shutdown {},
}

async fn actions(relay: &Relay, input: Receiver, tx: mpsc::Sender<Value>) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    let mut setup = setup::Setup::new(relay);
    loop {
        // read_until retains partial lines when a source change wins the race.
        let mut limited = (&mut input).take(4097 - line.len() as u64);
        tokio::select! {
            n = limited.read_until(b'\n', &mut line) => { n?; }
            event = setup.changed() => {
                tx.try_send(event).map_err(|_| io::ErrorKind::BrokenPipe)?;
                continue;
            }
        }
        if line.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !line.ends_with(b"\n") {
            return Ok(());
        }
        match serde_json::from_slice(&line) {
            Ok(Action::Setup { request, command }) => {
                let event = setup.respond(request, command);
                tx.try_send(event).map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
            Ok(Action::Shutdown {}) => return Ok(()),
            Ok(Action::RetryTools {}) => {
                relay.send(Command::UpdateTools);
            }
            Err(_) => {}
        }
        line.clear();
    }
}

async fn events(
    relay: &Relay,
    link: ChildLink,
    mut output: Sender,
    mut setup: mpsc::Receiver<Value>,
) -> io::Result<()> {
    send(
        &mut output,
        json!({
            "event": "ready", "protocol": relay_core::CHILD_PROTOCOL, "id": link.id, "name": link.name,
            "port": link.port, "token": link.token, "version": env!("CARGO_PKG_VERSION"),
        }),
    )
    .await?;
    drop(link);
    let mut changes = relay.changes();
    let mut snapshot = relay.snapshot();
    let mut shown = None;
    loop {
        let tools = &snapshot.tools;
        if shown.as_ref() != Some(tools) {
            let state = match tools.state {
                ToolsState::Checking => "checking",
                ToolsState::Installing { .. } => "installing",
                ToolsState::Ready { .. } => "ready",
                ToolsState::Failed { .. } => "failed",
            };
            send(
                &mut output,
                json!({
                    "event": "tools", "state": state, "message": tools.message,
                }),
            )
            .await?;
            shown = Some(tools.clone());
        }
        tokio::select! {
            next = changes.next() => match next {
                Some(next) => snapshot = next,
                None => return Ok(()),
            },
            event = setup.recv() => match event {
                Some(event) => send(&mut output, event).await?,
                None => return Ok(()),
            },
        }
    }
}

async fn send(output: &mut Sender, event: Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(&event)?;
    line.push(b'\n');
    output.write_all(&line).await
}
