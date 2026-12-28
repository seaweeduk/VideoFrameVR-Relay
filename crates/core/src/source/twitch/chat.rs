//! A live channel's chat, read from Twitch's chat server without signing in.
//! <https://dev.twitch.tv/docs/chat/irc/>

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls_platform_verifier::ConfigVerifierExt;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::pki_types::ServerName;

use crate::chat::{Message, Part, Picture, Removed, State, TWITCH, Writer};
use crate::{log, text};

const HOST: &str = "irc.chat.twitch.tv";
const PORT: u16 = 6697;
const CONNECT: Duration = Duration::from_secs(15);
/// After this much silence Twitch is asked for a sign of life, and has [`ANSWER`] to give it.
const SILENCE: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(15);
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(60);
const LINE_BYTES: usize = 16 * 1024;

/// Reads the channel until it is dropped, connecting again whenever that ends. Returns only
/// when Twitch turns Relay away, with a sentence for the viewer.
pub(super) async fn read(at: Option<String>, login: String, to: Writer) -> Option<String> {
    let mut retry = FIRST_RETRY;
    loop {
        let began = Instant::now();
        let lost = match connect(at.as_deref(), &login, &to).await {
            Ok(()) => return Some(text::twitch_chat_refused()),
            Err(e) => e,
        };
        if began.elapsed() > LAST_RETRY {
            retry = FIRST_RETRY;
        }
        log::info(format_args!("Twitch chat: {lost}"));
        to.state(State::Waiting);
        tokio::time::sleep(retry).await;
        retry = LAST_RETRY.min(retry * 2);
    }
}

async fn connect(at: Option<&str>, login: &str, to: &Writer) -> io::Result<()> {
    if let Some(at) = at {
        let stream = timeout(CONNECT, TcpStream::connect(at)).await??;
        return listen(stream, login, to).await;
    }
    let stream = timeout(CONNECT, async {
        let config = ClientConfig::with_platform_verifier().map_err(io::Error::other)?;
        let name = ServerName::try_from(HOST).map_err(io::Error::other)?;
        let stream = TcpStream::connect((HOST, PORT)).await?;
        TlsConnector::from(Arc::new(config))
            .connect(name, stream)
            .await
    })
    .await??;
    listen(stream, login, to).await
}

/// `Ok` when Twitch refuses the anonymous name; anything else that ends it is an error.
async fn listen(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    login: &str,
    to: &Writer,
) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    let digits = 10_000 + getrandom::u32().map_err(io::Error::other)? % 90_000;
    let hello = format!(
        "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nNICK justinfan{digits}\r\nJOIN #{login}\r\n"
    );
    send(&mut stream, &hello).await?;
    let mut bytes = Vec::new();
    let mut asked = false;
    loop {
        let limit = if asked { ANSWER } else { SILENCE };
        match timeout(limit, next_line(&mut stream, &mut bytes)).await {
            Ok(read) => read?,
            Err(silent) if asked => return Err(silent.into()),
            Err(_) => {
                asked = true;
                send(&mut stream, "PING :relay\r\n").await?;
                continue;
            }
        }
        asked = false;
        let line = String::from_utf8_lossy(&bytes);
        let Some(line) = Line::parse(line.trim_end()) else {
            continue;
        };
        match line.command {
            "PING" => send(&mut stream, &format!("PONG :{}\r\n", line.text)).await?,
            "ROOMSTATE" => {
                to.room(TWITCH, line.tag("room-id"));
                to.state(State::Ready);
            }
            // A notice addressed to nobody comes before the channel is joined.
            "NOTICE" if line.target == "*" => return Ok(()),
            "RECONNECT" => return Err(io::Error::other("asked to connect again")),
            "PRIVMSG" | "USERNOTICE" => to.say(line.message()),
            "CLEARMSG" => to.remove(&Removed::Message(line.tag("target-msg-id").into())),
            "CLEARCHAT" if line.text.is_empty() => to.remove(&Removed::All),
            "CLEARCHAT" => to.remove(&Removed::User(line.tag("target-user-id").into())),
            _ => {}
        }
    }
}

async fn send(to: &mut (impl AsyncWrite + Unpin), line: &str) -> io::Result<()> {
    to.write_all(line.as_bytes()).await?;
    to.flush().await
}

/// Reads one line into `line`, or leaves it empty when it is longer than any Twitch sends.
async fn next_line(from: &mut (impl AsyncBufRead + Unpin), line: &mut Vec<u8>) -> io::Result<()> {
    line.clear();
    let mut fits = true;
    loop {
        let read = from.fill_buf().await?;
        if read.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = read.iter().position(|byte| *byte == b'\n');
        let used = end.map_or(read.len(), |end| end + 1);
        fits &= line.len() + used <= LINE_BYTES;
        if fits {
            line.extend_from_slice(&read[..used]);
        } else {
            line.clear();
        }
        from.consume(used);
        if end.is_some() {
            return Ok(());
        }
    }
}

/// `@tags :nick!user@host COMMAND target :text`, all but the command optional.
struct Line<'a> {
    tags: &'a str,
    nick: &'a str,
    command: &'a str,
    target: &'a str,
    text: &'a str,
}

impl<'a> Line<'a> {
    fn parse(line: &'a str) -> Option<Line<'a>> {
        let (tags, line) = match line.strip_prefix('@') {
            Some(line) => line.split_once(' ')?,
            None => ("", line),
        };
        let (from, line) = match line.strip_prefix(':') {
            Some(line) => line.split_once(' ')?,
            None => ("", line),
        };
        let (head, text) = line.split_once(" :").unwrap_or((line, ""));
        let mut words = head.split(' ');
        Some(Line {
            tags,
            nick: from.split('!').next().unwrap_or_default(),
            command: words.next()?,
            target: words.next().unwrap_or_default(),
            text,
        })
    }

    fn tag(&self, name: &str) -> &'a str {
        self.tags
            .split(';')
            .filter_map(|tag| tag.split_once('='))
            .find(|(key, _)| *key == name)
            .map_or("", |(_, value)| value)
    }

    fn message(&self) -> Message {
        // A notice such as a resubscription comes from the server and names its writer.
        let name = [self.tag("display-name"), self.tag("login"), self.nick]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default();
        // What `/me` sends.
        let text = self.text.strip_prefix("\u{1}ACTION ").unwrap_or(self.text);
        Message {
            id: self.tag("id").into(),
            user: self.tag("user-id").into(),
            name: name.replace("\\s", " "),
            colour: self.tag("color").into(),
            parts: parts(text, self.tag("emotes")),
            sent: self
                .tag("tmi-sent-ts")
                .parse()
                .ok()
                .map(|ms: f64| ms / 1000.0),
        }
    }
}

/// Cuts out Twitch's own emotes. `emotes` is `ID:FIRST-LAST,FIRST-LAST/ID:FIRST-LAST`, counted
/// in characters.
fn parts(text: &str, emotes: &str) -> Vec<Part> {
    let mut places = Vec::new();
    for (id, at) in emotes.split('/').filter_map(|emote| emote.split_once(':')) {
        for (first, last) in at.split(',').filter_map(|place| place.split_once('-')) {
            if let (Ok(first), Ok(last)) = (first.parse::<u16>(), last.parse::<u16>()) {
                places.push((usize::from(first), usize::from(last) + 1, id));
            }
        }
    }
    places.sort_unstable();
    let mut parts = Vec::new();
    let mut text = text.chars();
    let mut at = 0;
    for (first, end, id) in places {
        if first < at || end <= first {
            continue;
        }
        parts.push(Part::Text(text.by_ref().take(first - at).collect()));
        let word: String = text.by_ref().take(end - first).collect();
        at = end;
        parts.push(match Picture::new(TWITCH, id, word.clone(), None) {
            Some(mut picture) => {
                // The newer ids can be either, and nothing tells which.
                picture.moves = id.starts_with("emotesv2_");
                Part::Picture(picture)
            }
            None => Part::Text(word),
        });
    }
    parts.push(Part::Text(text.collect()));
    parts
}
