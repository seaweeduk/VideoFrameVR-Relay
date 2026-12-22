//! The Twitch sign-in: OAuth's device flow (RFC 8628) as Twitch documents it for a public
//! client, and the tokens it gives. They are kept through [`Secrets`] as one entry, refreshed
//! one at a time because a Twitch refresh token works once, and checked with Twitch at start
//! and hourly.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc};

use super::helix::{Page, User};
use super::{Message, TwitchService, encode, form};
use crate::model::{Failure, Reason};
use crate::store::Secrets;
use crate::{log, text, time};

const SECRET: &str = "twitch";
const SCOPES: &str = "user:read:follows";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// A token this close to its end is refreshed before it is used.
const EARLY: i64 = 120;
/// The longest pause between polls after the network failed.
const POLL_BACKOFF_MAX: u64 = 60;

/// A signed-in user and his tokens.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    pub(super) access: String,
    refresh: String,
    /// When the access token ends, in Unix seconds.
    expires_at: i64,
    pub(super) user_id: String,
    pub(super) login: String,
    pub(super) name: String,
}

/// A code for the user to enter on Twitch's site.
pub(super) struct DeviceCode {
    device_code: String,
    pub(super) user_code: String,
    pub(super) address: String,
    /// When the code stops working, in Unix seconds.
    pub(super) until: i64,
    interval: u64,
}

#[derive(Deserialize)]
struct DeviceAnswer {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: i64,
    #[serde(default)]
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
}

#[derive(Deserialize)]
struct Validated {
    user_id: String,
    login: String,
}

/// An OAuth error: Twitch puts its reason in `message`, RFC 6749 in `error`.
#[derive(Default, Deserialize)]
struct Refused {
    message: Option<String>,
    error: Option<String>,
}

impl Refused {
    fn read(body: &[u8]) -> Refused {
        serde_json::from_slice(body).unwrap_or_default()
    }

    fn says(&self, word: &str) -> bool {
        [&self.message, &self.error]
            .into_iter()
            .flatten()
            .any(|said| said.eq_ignore_ascii_case(word))
    }
}

/// The sign-in shared by everything that asks Twitch's API.
pub(super) struct Auth {
    http: reqwest::Client,
    service: Arc<TwitchService>,
    secrets: Arc<dyn Secrets>,
    /// Held while refreshing, so one refresh runs at a time.
    session: Arc<Mutex<Option<Session>>>,
    signed_in: Arc<AtomicBool>,
    /// Browsing continuations belong to a sign-in, even across token refreshes.
    generation: AtomicU64,
    /// Told when the sign-in ends on Twitch's side.
    inbox: mpsc::UnboundedSender<Message>,
}

impl Auth {
    pub(super) fn new(
        http: reqwest::Client,
        service: Arc<TwitchService>,
        secrets: Arc<dyn Secrets>,
        inbox: mpsc::UnboundedSender<Message>,
    ) -> Auth {
        Auth {
            http,
            service,
            secrets,
            session: Arc::default(),
            signed_in: Arc::default(),
            generation: AtomicU64::new(1),
            inbox,
        }
    }

    pub(super) fn service(&self) -> &TwitchService {
        &self.service
    }

    pub(super) fn signed_in(&self) -> bool {
        self.signed_in.load(Ordering::Relaxed)
    }

    pub(super) fn generation(&self) -> Option<u64> {
        self.signed_in()
            .then(|| self.generation.load(Ordering::Acquire))
    }

    /// The sign-in kept from an earlier run, if there is one.
    pub(super) async fn load(&self) -> Result<Option<Session>, Failure> {
        let secrets = self.secrets.clone();
        let kept = tokio::task::spawn_blocking(move || secrets.get(SECRET))
            .await
            .map_err(|_| text::stopped())?
            .map_err(|e| Failure::new(Reason::Failed, e.0))?;
        let session = kept.and_then(|json| match serde_json::from_str::<Session>(&json) {
            Ok(session) => Some(session),
            Err(_) => {
                log::warn(format_args!("ignoring a damaged Twitch sign-in"));
                None
            }
        });
        self.signed_in.store(session.is_some(), Ordering::Relaxed);
        *self.session.lock().await = session.clone();
        Ok(session)
    }

    /// Keeps a new sign-in.
    pub(super) async fn keep(&self, session: Session) {
        let mut current = self.session.lock().await;
        write(&self.secrets, &session).await;
        *current = Some(session);
        self.generation.fetch_add(1, Ordering::Release);
        self.signed_in.store(true, Ordering::Relaxed);
    }

    /// For optional requests that must never wait for or trigger a refresh.
    pub(super) fn current_access(&self) -> Option<String> {
        let current = self.session.try_lock().ok()?;
        let session = current.as_ref()?;
        (session.expires_at > time::now()).then(|| session.access.clone())
    }

    /// The sign-in with a token that works for a while yet, refreshed first if it is about
    /// to end. When Twitch can't be reached for the refresh, a token not yet ended is used
    /// as it is.
    pub(super) async fn session(&self) -> Result<Session, Failure> {
        let current = self.session.clone().lock_owned().await;
        let old = match &*current {
            None => return Err(text::twitch_not_signed_in()),
            Some(session) if session.expires_at - time::now() > EARLY => {
                return Ok(session.clone());
            }
            Some(session) => session.clone(),
        };
        match self.refresh(current).await {
            Err(failure) if failure.reason == Reason::Network && old.expires_at > time::now() => {
                Ok(old)
            }
            refreshed => refreshed,
        }
    }

    /// After Twitch refused the token `used`: a new one, unless another request has got one
    /// already.
    pub(super) async fn after_unauthorized(&self, used: &str) -> Result<Session, Failure> {
        let current = self.session.clone().lock_owned().await;
        match &*current {
            None => Err(text::twitch_not_signed_in()),
            Some(session) if session.access != used => Ok(session.clone()),
            Some(_) => self.refresh(current).await,
        }
    }

    /// Asks Twitch whether the sign-in still works, as Twitch asks apps to at start and
    /// hourly. A refused token is refreshed once; a refused refresh ends the sign-in.
    pub(super) async fn validate(&self) -> Result<Session, Failure> {
        let mut session = self.session().await?;
        let mut refreshed = false;
        loop {
            match validate(&self.http, &self.service, &session.access).await {
                Ok(Some(validated)) => {
                    if validated.login != session.login || validated.user_id != session.user_id {
                        session.login = validated.login;
                        session.user_id = validated.user_id;
                        let mut current = self.session.lock().await;
                        if current.as_ref().is_some_and(|c| c.access == session.access) {
                            write(&self.secrets, &session).await;
                            *current = Some(session.clone());
                        }
                    }
                    return Ok(session);
                }
                Ok(None) if !refreshed => {
                    refreshed = true;
                    session = self.after_unauthorized(&session.access).await?;
                }
                Ok(None) => {
                    let current = self.session.clone().lock_owned().await;
                    return Err(self.end(current).await);
                }
                Err(failure) => return Err(failure),
            }
        }
    }

    /// Forgets the sign-in here and ends it at Twitch.
    pub(super) async fn sign_out(&self) -> Result<(), Failure> {
        let (session, removed) = {
            let mut current = self.session.lock().await;
            self.signed_in.store(false, Ordering::Relaxed);
            (current.take(), forget(&self.secrets).await)
        };
        if let Some(session) = session {
            let body = form(&[
                ("client_id", &self.service.client_id),
                ("token", &session.access),
            ]);
            let revoked = post(&self.http, &self.service, "revoke", body).await;
            if let Err(e) = revoked.map(|(status, _)| status) {
                log::warn(format_args!("ending the Twitch sign-in at Twitch: {e}"));
            }
        }
        removed
    }

    /// Refreshes the tokens in a task of its own, so that once Twitch has answered, the new
    /// pair is kept even if the request that asked for it is given up.
    async fn refresh(&self, current: OwnedMutexGuard<Option<Session>>) -> Result<Session, Failure> {
        let (http, service, secrets) = (
            self.http.clone(),
            self.service.clone(),
            self.secrets.clone(),
        );
        let (signed_in, inbox) = (self.signed_in.clone(), self.inbox.clone());
        let task = tokio::spawn(async move {
            let mut current = current;
            let Some(old) = current.clone() else {
                return Err(text::twitch_not_signed_in());
            };
            let body = form(&[
                ("client_id", &service.client_id),
                ("grant_type", "refresh_token"),
                ("refresh_token", &old.refresh),
            ]);
            let (status, answer) = post(&http, &service, "token", body)
                .await
                .map_err(|_| text::twitch_unreachable())?;
            if status.is_success() {
                let tokens: Tokens = read(&answer).ok_or_else(text::twitch_unreachable)?;
                let session = Session {
                    access: tokens.access_token,
                    refresh: tokens.refresh_token,
                    expires_at: time::now() + tokens.expires_in,
                    ..old
                };
                write(&secrets, &session).await;
                *current = Some(session.clone());
                log::info(format_args!("refreshed the Twitch sign-in"));
                return Ok(session);
            }
            if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                log::warn(format_args!("refreshing the Twitch sign-in: HTTP {status}"));
                return Err(text::twitch_unreachable());
            }
            log::warn(format_args!("Twitch refused the refresh: HTTP {status}"));
            *current = None;
            signed_in.store(false, Ordering::Relaxed);
            let _ = forget(&secrets).await;
            let failure = text::twitch_sign_in_ended();
            let _ = inbox.send(Message::Ended(failure.clone()));
            Err(failure)
        });
        task.await.unwrap_or_else(|_| Err(text::stopped()))
    }

    async fn end(&self, mut current: OwnedMutexGuard<Option<Session>>) -> Failure {
        *current = None;
        self.signed_in.store(false, Ordering::Relaxed);
        let _ = forget(&self.secrets).await;
        let failure = text::twitch_sign_in_ended();
        let _ = self.inbox.send(Message::Ended(failure.clone()));
        failure
    }
}

/// Asks Twitch for a code for the user to enter.
pub(super) async fn device_code(
    http: &reqwest::Client,
    service: &TwitchService,
) -> Result<DeviceCode, Failure> {
    let body = form(&[("client_id", &service.client_id), ("scopes", SCOPES)]);
    let (status, answer) = post(http, service, "device", body)
        .await
        .map_err(|_| text::twitch_unreachable())?;
    if !status.is_success() {
        log::warn(format_args!("Twitch refused a sign-in code: HTTP {status}"));
        return Err(text::twitch_refused());
    }
    let answer: DeviceAnswer = read(&answer).ok_or_else(text::twitch_refused)?;
    if answer.user_code.is_empty()
        || answer.user_code.len() > 64
        || answer.verification_uri.is_empty()
        || answer.verification_uri.len() > 512
        || !(1..=86400).contains(&answer.expires_in)
    {
        return Err(text::twitch_refused());
    }
    Ok(DeviceCode {
        device_code: answer.device_code,
        user_code: answer.user_code,
        address: answer.verification_uri,
        until: time::now() + answer.expires_in,
        interval: answer.interval.unwrap_or(5).clamp(1, 86400),
    })
}

/// What one poll of the token endpoint said.
enum Poll {
    Pending,
    SlowDown,
    Done(Tokens),
    Failed(Failure),
}

fn poll_answer(status: StatusCode, body: &[u8]) -> Poll {
    if status.is_success() {
        return match read::<Tokens>(body) {
            Some(tokens) => Poll::Done(tokens),
            None => Poll::Failed(text::twitch_refused()),
        };
    }
    let refused = Refused::read(body);
    if refused.says("authorization_pending") {
        Poll::Pending
    } else if refused.says("slow_down") {
        Poll::SlowDown
    } else if refused.says("access_denied") {
        Poll::Failed(text::twitch_denied())
    } else if refused.says("expired_token") || refused.says("invalid device code") {
        Poll::Failed(text::twitch_code_expired())
    } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        Poll::SlowDown
    } else {
        log::warn(format_args!("Twitch refused the sign-in: HTTP {status}"));
        Poll::Failed(text::twitch_refused())
    }
}

/// Polls until the user has entered the code, as often as Twitch allows, then finds out who
/// he is.
pub(super) async fn wait_for_user(
    http: &reqwest::Client,
    service: &TwitchService,
    code: &DeviceCode,
) -> Result<Session, Failure> {
    let mut interval = code.interval;
    let mut pause = interval;
    let tokens = loop {
        tokio::time::sleep(Duration::from_secs(pause)).await;
        if time::now() >= code.until {
            return Err(text::twitch_code_expired());
        }
        let body = form(&[
            ("client_id", &service.client_id),
            ("scopes", SCOPES),
            ("device_code", &code.device_code),
            ("grant_type", DEVICE_GRANT),
        ]);
        pause = interval;
        match post(http, service, "token", body).await {
            Err(e) => {
                log::info(format_args!("polling for the Twitch sign-in: {e}"));
                pause = (pause * 2).min(POLL_BACKOFF_MAX);
            }
            Ok((status, answer)) => match poll_answer(status, &answer) {
                Poll::Pending => {}
                Poll::SlowDown => {
                    interval += 5;
                    pause = interval;
                }
                Poll::Done(tokens) => break tokens,
                Poll::Failed(failure) => return Err(failure),
            },
        }
    };
    let access = tokens.access_token;
    let validated = validate(http, service, &access)
        .await?
        .ok_or_else(text::twitch_refused)?;
    let name = display_name(http, service, &access, &validated.user_id)
        .await
        .unwrap_or_else(|| validated.login.clone());
    Ok(Session {
        access,
        refresh: tokens.refresh_token,
        expires_at: time::now() + tokens.expires_in,
        user_id: validated.user_id,
        login: validated.login,
        name,
    })
}

/// `None` when Twitch says the token no longer works.
async fn validate(
    http: &reqwest::Client,
    service: &TwitchService,
    access: &str,
) -> Result<Option<Validated>, Failure> {
    let response = http
        .get(format!("{}/oauth2/validate", service.id_base))
        .header(reqwest::header::AUTHORIZATION, format!("OAuth {access}"))
        .send()
        .await
        .map_err(|e| {
            log::info(format_args!("checking the Twitch sign-in: {e}"));
            text::twitch_unreachable()
        })?;
    match response.status() {
        StatusCode::UNAUTHORIZED => Ok(None),
        status if status.is_success() => {
            let body = response
                .bytes()
                .await
                .map_err(|_| text::twitch_unreachable())?;
            read(&body).map(Some).ok_or_else(text::twitch_refused)
        }
        status => {
            log::warn(format_args!("checking the Twitch sign-in: HTTP {status}"));
            Err(text::twitch_unreachable())
        }
    }
}

async fn display_name(
    http: &reqwest::Client,
    service: &TwitchService,
    access: &str,
    user_id: &str,
) -> Option<String> {
    let response = http
        .get(format!(
            "{}/helix/users?id={}",
            service.api_base,
            encode(user_id)
        ))
        .header("Client-Id", &service.client_id)
        .bearer_auth(access)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let page: Page<User> = read(&response.bytes().await.ok()?)?;
    page.data.into_iter().next().map(|user| user.display_name)
}

/// A form POST to `/oauth2/<what>`: its status and body.
async fn post(
    http: &reqwest::Client,
    service: &TwitchService,
    what: &str,
    body: String,
) -> Result<(StatusCode, Vec<u8>), reqwest::Error> {
    let response = http
        .post(format!("{}/oauth2/{what}", service.id_base))
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .await?;
    let status = response.status();
    Ok((status, response.bytes().await?.to_vec()))
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Option<T> {
    serde_json::from_slice(body)
        .map_err(|_| log::warn(format_args!("Twitch answered something unexpected")))
        .ok()
}

async fn write(secrets: &Arc<dyn Secrets>, session: &Session) {
    let Ok(json) = serde_json::to_string(session) else {
        return;
    };
    let secrets = secrets.clone();
    let written = tokio::task::spawn_blocking(move || secrets.set(SECRET, &json)).await;
    if let Ok(Err(e)) = written {
        log::warn(format_args!("can't keep the Twitch sign-in: {}", e.0));
    }
}

async fn forget(secrets: &Arc<dyn Secrets>) -> Result<(), Failure> {
    let secrets = secrets.clone();
    tokio::task::spawn_blocking(move || secrets.delete(SECRET))
        .await
        .map_err(|_| text::stopped())?
        .map_err(|e| {
            log::warn(format_args!("can't forget the Twitch sign-in: {}", e.0));
            text::twitch_sign_out_failed()
        })
}
