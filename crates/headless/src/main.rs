//! Runs Relay's core with no window: print its state, send it commands, follow its
//! changes. Output is JSON, one value per line.

#[cfg(target_os = "linux")]
mod child;

use std::io::{BufRead, Seek, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde::Serialize;

use relay_core::{
    Changes, Codec, Command, Decode, ItemId, JobState, Options, Relay, Serve, Snapshot, Stream,
    ToolsState, TwitchService,
};
use tokio::io::AsyncReadExt;

const USAGE: &str = "\
usage: relay-headless [--root DIR] [--wait SECONDS] [--timing] [--twitch-at URL]
                          [--twitch-client-id ID] [--twitch-chat-at HOST:PORT] COMMAND

commands:
  --version                print build identity as JSON without opening a profile
  --notices                print third-party notices without opening a profile
  snapshot                 print the state once it has settled
  follow                   print every new state until --wait runs out
  send JSON                send a command (JSON) and print its job when it finishes
  play ITEM [DECODE]       print how a device plays an item; DECODE is JSON like
                           {\"codecs\":[\"h264\"],\"max_height\":1080} (default: h264)
  feed ITEM [DECODE] FILE  play an item Relay serves itself (a file, a cut-down
                           playlist, a live feed): print how it plays, then write what it
                           serves to FILE (`-` for stdout, with the JSON lines on stderr)
                           until --wait runs out or it ends, printing a live feed's
                           notices and a summary
  run                      read lines from stdin, each `send JSON`, `start JSON` (send
                           without waiting for the job), `play ITEM [DECODE]` or
                           `snapshot`, and answer each in turn in one running core
  child                    Linux: serve only the player that started Relay, using
                           --root DIR and private stdin and stdout pipes
  serve                    answer headsets on the network and advertise there: print the
                           server's and the headsets' state as it changes, take lines from
                           stdin as `run` does, and keep going after stdin ends, until
                           Ctrl+C or --wait runs out. Pair, play and control with `send`:
                           {\"headset\":{\"confirm\":{\"request\":1}}} (or refuse, using the
                           request number shown with the code),
                           {\"headset\":{\"forget\":{\"device\":\"ID\"}}},
                           {\"send\":{\"what\":{\"item\":{\"id\":\"ITEM\"}}}},
                           {\"headset\":{\"control\":{\"action\":\"pause\"}}} (resume,
                           {\"seek\":{\"seconds\":60}}, go_live, stop)

--root keeps everything under DIR instead of the usual folders.
--wait limits how long any one step waits (default 120 seconds), and how long `serve` runs.
--timing writes milliseconds since start to stderr before each line.
--twitch-at sends Twitch sign-in and API requests to URL instead of Twitch.
--twitch-client-id uses another Twitch client ID.
--twitch-chat-at reads Twitch chat from HOST:PORT instead of Twitch, without TLS.";

struct Args {
    root: Option<PathBuf>,
    wait: Option<Duration>,
    timing: bool,
    twitch: TwitchService,
    command: Vec<String>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Option<Args> {
    let mut args = Args {
        root: None,
        wait: None,
        timing: false,
        twitch: TwitchService::default(),
        command: Vec::new(),
    };
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "--root" => args.root = Some(raw.next()?.into()),
            "--wait" => args.wait = Some(Duration::from_secs_f64(raw.next()?.parse().ok()?)),
            "--timing" => args.timing = true,
            "--twitch-at" => {
                let at = raw.next()?.trim_end_matches('/').to_owned();
                args.twitch.id_base.clone_from(&at);
                args.twitch.api_base = at;
            }
            "--twitch-chat-at" => args.twitch.chat_at = Some(raw.next()?),
            "--twitch-client-id" => args.twitch.client_id = raw.next()?,
            _ => args.command.push(arg),
        }
    }
    (!args.command.is_empty()).then_some(args)
}

/// How one step went: printed, and its exit code.
enum Outcome {
    Done,
    Failed,
    Usage(String),
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(exit) = relay_core::tool_guard() {
        return exit;
    }
    let Some(args) = parse(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if args.command == ["--notices"] {
        print!("{}", include_str!("../../../LICENSE"));
        print!("{}", include_str!("../../../packaging/openssl-notices.txt"));
        print!("{}", include_str!("../../../packaging/pairing-notices.txt"));
        print!(
            "{}",
            include_str!("../../../packaging/dependency-notices.txt")
        );
        print!(
            "{}",
            include_str!("../../../packaging/sponsorblock-notice.txt")
        );
        return ExitCode::SUCCESS;
    }
    if args.command == ["--version"] {
        println!("{}", env!("RELAY_IDENTITY"));
        return ExitCode::SUCCESS;
    }
    let started = Instant::now();
    #[cfg(target_os = "linux")]
    if args.command == ["child"] {
        return child::run(args.root, args.twitch);
    }
    let serve = if args.command == ["serve"] {
        Serve::Lan
    } else {
        Serve::Off
    };
    let relay = match Relay::start(Options {
        root: args.root.clone(),
        secrets: None,
        twitch: args.twitch.clone(),
        serve,
    }) {
        Ok(relay) => relay,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let bench = Bench {
        relay,
        out: Output {
            started,
            timing: args.timing,
            to_stderr: matches!(args.command.as_slice(), [feed, .., to] if feed == "feed" && to == "-"),
        },
        wait: args.wait.unwrap_or(Duration::from_secs(120)),
    };
    let words: Vec<&str> = args.command.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        ["follow"] => bench.follow(),
        ["run"] => bench.run(),
        ["serve"] => bench.serve(args.wait),
        _ => bench.step(&words),
    };
    match outcome {
        Outcome::Done => ExitCode::SUCCESS,
        Outcome::Failed => ExitCode::FAILURE,
        Outcome::Usage(why) => {
            eprintln!("{why}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

struct Bench {
    relay: Relay,
    out: Output,
    wait: Duration,
}

impl Bench {
    fn step(&self, words: &[&str]) -> Outcome {
        match words {
            ["snapshot"] => {
                self.out.print(&*self.settled());
                Outcome::Done
            }
            ["send", json] => match serde_json::from_str(json) {
                Ok(command) => self.send(command),
                Err(e) => Outcome::Usage(format!("not a command: {e}")),
            },
            ["start", json] => match serde_json::from_str(json) {
                Ok(command) => {
                    let number = self.relay.send(command);
                    self.out
                        .print(&serde_json::json!({ "command": number, "started": true }));
                    Outcome::Done
                }
                Err(e) => Outcome::Usage(format!("not a command: {e}")),
            },
            ["play", item, rest @ ..] => match item_and_decode(item, rest) {
                Ok((id, decode)) => self.play(&id, &decode),
                Err(why) => Outcome::Usage(why),
            },
            ["feed", item, rest @ .., to] => match item_and_decode(item, rest) {
                Ok((id, decode)) => self.feed(&id, &decode, to),
                Err(why) => Outcome::Usage(why),
            },
            _ => Outcome::Usage(format!("unknown command: {}", words.join(" "))),
        }
    }

    fn follow(&self) -> Outcome {
        let deadline = Instant::now() + self.wait;
        let mut changes = self.relay.changes();
        self.out.print(&*self.relay.snapshot());
        while let Some(snapshot) = wait_for_change(&mut changes, deadline) {
            self.out.print(&*snapshot);
        }
        Outcome::Done
    }

    /// Each line of stdin is one step; the core keeps running between them.
    fn run(&self) -> Outcome {
        let mut failed = false;
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            failed |= !self.line(&line);
        }
        if failed {
            Outcome::Failed
        } else {
            Outcome::Done
        }
    }

    /// One line of `run` or `serve`; `false` when it failed.
    fn line(&self, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return true;
        }
        let words: Vec<&str> = match line.split_once(' ') {
            Some(("send", json)) => vec!["send", json.trim()],
            Some(("start", json)) => vec!["start", json.trim()],
            Some(("play", rest)) => {
                let (item, decode) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                let mut words = vec!["play", item];
                if !decode.trim().is_empty() {
                    words.push(decode.trim());
                }
                words
            }
            _ => vec![line],
        };
        match self.step(&words) {
            Outcome::Done => true,
            Outcome::Failed => false,
            Outcome::Usage(why) => {
                eprintln!("{why}");
                false
            }
        }
    }

    /// Serves headsets until stopped, printing the server's and the headsets' state as it
    /// changes and taking steps from stdin.
    fn serve(&self, limit: Option<Duration>) -> Outcome {
        enum Event {
            Changed(serde_json::Value),
            Line(String),
            Stop,
        }
        let (events, inbox) = mpsc::channel();
        let view = |s: &Snapshot| serde_json::json!({ "server": s.server, "headsets": s.headsets });
        let runtime = self.relay.runtime_handle();
        let mut changes = self.relay.changes();
        let mut shown = view(&self.relay.snapshot());
        self.out.print(&shown);
        let changed = events.clone();
        runtime.spawn(async move {
            while let Some(snapshot) = changes.next().await {
                let now = view(&snapshot);
                if now != shown {
                    shown = now.clone();
                    if changed.send(Event::Changed(now)).is_err() {
                        break;
                    }
                }
            }
        });
        let stop = events.clone();
        runtime.spawn(async move {
            stopped().await;
            let _ = stop.send(Event::Stop);
        });
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if events.send(Event::Line(line)).is_err() {
                    break;
                }
            }
        });
        let deadline = limit.map(|limit| Instant::now() + limit);
        loop {
            let event = match deadline {
                Some(deadline) => inbox
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .ok(),
                None => inbox.recv().ok(),
            };
            match event {
                Some(Event::Changed(view)) => self.out.print(&view),
                Some(Event::Line(line)) => {
                    self.line(&line);
                }
                Some(Event::Stop) | None => return Outcome::Done,
            }
        }
    }

    /// Sends a command and prints its job once it has finished.
    fn send(&self, command: Command) -> Outcome {
        let deadline = Instant::now() + self.wait;
        let mut changes = self.relay.changes();
        let number = self.relay.send(command);
        let sent = Instant::now();
        let mut snapshot = self.relay.snapshot();
        loop {
            if let Some(job) = snapshot.jobs.iter().find(|job| job.command == number) {
                match job.state {
                    JobState::Working => {}
                    JobState::Done { .. } => {
                        self.out.print(job);
                        return Outcome::Done;
                    }
                    JobState::Failed { .. } => {
                        self.out.print(job);
                        return Outcome::Failed;
                    }
                }
            } else if sent.elapsed() > Duration::from_millis(200) {
                // Commands that start no job are done once the core has taken them in.
                self.out
                    .print(&serde_json::json!({ "command": number, "state": { "state": "done" } }));
                return Outcome::Done;
            }
            let until = deadline.min(Instant::now() + Duration::from_millis(250));
            match wait_for_change(&mut changes, until) {
                Some(next) => snapshot = next,
                None if Instant::now() >= deadline => {
                    eprintln!("gave up waiting");
                    return Outcome::Failed;
                }
                None => {}
            }
        }
    }

    fn play(&self, id: &ItemId, decode: &Decode) -> Outcome {
        let runtime = self.relay.runtime_handle();
        match runtime.block_on(self.relay.playable(id, decode)) {
            Ok(playable) => {
                self.out.print(&playable);
                Outcome::Done
            }
            Err(failure) => {
                self.out.print(&failure);
                Outcome::Failed
            }
        }
    }

    /// Asks for the item's playable description, as a headset would, then reads what the
    /// relay serves for it.
    fn feed(&self, id: &ItemId, decode: &Decode, to: &str) -> Outcome {
        if let Outcome::Failed = self.play(id, decode) {
            return Outcome::Failed;
        }
        let runtime = self.relay.runtime_handle();
        let asked = Instant::now();
        let served = match runtime.block_on(self.relay.serve(id, decode)) {
            Ok(served) => served,
            Err(failure) => {
                self.out.print(&failure);
                return Outcome::Failed;
            }
        };
        let mut sink: Box<dyn Write> = match to {
            "-" => Box::new(std::io::stdout().lock()),
            path => match std::fs::File::create(path) {
                Ok(file) => Box::new(file),
                Err(e) => return Outcome::Usage(format!("can't write {path}: {e}")),
            },
        };
        let mut feed = match served {
            Stream::Feed(feed) => feed,
            Stream::Playlist(text) => {
                let written = sink.write_all(text.as_bytes()).and_then(|()| sink.flush());
                self.out.print(&serde_json::json!({ "playlist_bytes": text.len(), "written": written.is_ok() }));
                return Outcome::Done;
            }
            Stream::File(mut served) => {
                let copied = served
                    .file
                    .rewind()
                    .and_then(|()| std::io::copy(&mut served.file, &mut sink));
                self.out.print(&serde_json::json!({
                    "file": served.name,
                    "size": served.size,
                    "bytes": copied.as_ref().ok(),
                }));
                return if copied.is_ok() {
                    Outcome::Done
                } else {
                    Outcome::Failed
                };
            }
        };
        let mut notices = feed.notices();
        let deadline = tokio::time::Instant::now() + self.wait;
        let (mut bytes, mut first, mut ended) = (0u64, None, false);
        let mut buf = vec![0; 64 * 1024];
        runtime.block_on(async {
            loop {
                tokio::select! {
                    read = feed.read(&mut buf) => match read {
                        Ok(0) | Err(_) => {
                            ended = true;
                            break;
                        }
                        Ok(n) => {
                            if first.is_none() {
                                first = Some(asked.elapsed().as_millis());
                            }
                            bytes += n as u64;
                            if sink.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    },
                    Ok(()) = notices.changed() => {
                        let notice = notices.borrow_and_update().clone();
                        self.out.print(&serde_json::json!({ "notice": notice }));
                    }
                    () = tokio::time::sleep_until(deadline) => break,
                }
            }
        });
        let _ = sink.flush();
        drop(feed);
        self.out.print(&serde_json::json!({
            "bytes": bytes,
            "first_bytes_ms": first,
            "ended": ended,
        }));
        Outcome::Done
    }

    /// The state once the tools are past their first check and nothing has changed for
    /// half a second.
    fn settled(&self) -> Arc<Snapshot> {
        let deadline = Instant::now() + self.wait;
        let mut changes = self.relay.changes();
        let mut snapshot = self.relay.snapshot();
        loop {
            let checking = matches!(snapshot.tools.state, ToolsState::Checking);
            let quiet = Instant::now() + Duration::from_millis(500);
            let until = if checking {
                deadline
            } else {
                quiet.min(deadline)
            };
            match wait_for_change(&mut changes, until) {
                Some(next) => snapshot = next,
                None => return snapshot,
            }
        }
    }
}

struct Output {
    started: Instant,
    timing: bool,
    /// When stdout carries a stream, the JSON lines go to stderr.
    to_stderr: bool,
}

impl Output {
    fn print(&self, value: &impl Serialize) {
        if self.timing {
            eprintln!("{} ms", self.started.elapsed().as_millis());
        }
        match serde_json::to_string(value) {
            Ok(json) if self.to_stderr => eprintln!("{json}"),
            Ok(json) => println!("{json}"),
            Err(e) => eprintln!("can't print: {e}"),
        }
    }
}

fn item_and_decode(item: &str, rest: &[&str]) -> Result<(ItemId, Decode), String> {
    let id = ItemId::try_from(item.to_owned())?;
    let decode = match rest {
        [] => Decode {
            codecs: vec![Codec::H264],
            ..Decode::default()
        },
        [json] => {
            serde_json::from_str(json).map_err(|e| format!("not a decode description: {e}"))?
        }
        _ => return Err("give an item and one decode description".into()),
    };
    Ok((id, decode))
}

/// Waits for the next snapshot until the deadline.
fn wait_for_change(changes: &mut Changes, deadline: Instant) -> Option<Arc<Snapshot>> {
    changes.wait(deadline.checked_duration_since(Instant::now())?)
}

/// Ctrl+C, or (on Unix) the service manager asking the program to stop.
async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
