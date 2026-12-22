//! Only GitHub identifies the latest stable tag. Only the signed manifest
//! identifies a compatible installer, and both must agree on its bytes.

use std::collections::HashSet;
use std::time::Duration;

use aws_lc_rs::{digest, signature};
use reqwest::{Client, Response, StatusCode, redirect};
use serde::Deserialize;

use super::{Error, Result};
use Error::{Invalid, Network};

const REPO: &str = "seaweeduk/VideoFrameVR-Relay";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = env!("RELAY_TARGET");
const MAX_SIZE: u64 = 256 * 1024 * 1024;

pub(super) fn key() -> Option<[u8; 32]> {
    decode(option_env!("RELAY_UPDATE_KEY")?)
}

pub(super) fn decode(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

pub(super) fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("relay-desktop/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 4
                && matches!(
                    attempt.url().host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .no_gzip()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| Network)
}

fn numeric(text: &str) -> Result<[u16; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for n in &mut version {
        let part = parts.next().ok_or(Invalid)?;
        *n = part.parse().map_err(|_| Invalid)?;
        if n.to_string() != part {
            return Err(Invalid);
        }
    }
    parts.next().is_none().then_some(version).ok_or(Invalid)
}

fn filename(version: &str) -> Result<String> {
    Ok(match TARGET {
        "x86_64-unknown-linux-gnu" => {
            format!("Install-VideoFrameVR-Relay-{version}-x86_64.desktop")
        }
        "x86_64-pc-windows-msvc" | "x86_64-pc-windows-gnullvm" => {
            format!("VideoFrameVR-Relay-{version}-x64-Setup.exe")
        }
        "aarch64-apple-darwin" => format!("VideoFrameVR-Relay-{version}-arm64.dmg"),
        "x86_64-apple-darwin" => format!("VideoFrameVR-Relay-{version}-x86_64.dmg"),
        _ => return Err(Error::Unsupported),
    })
}

pub(super) fn cache_file(name: &str) -> bool {
    let name = name.strip_suffix(".part").unwrap_or(name);
    name.split('-')
        .any(|part| numeric(part).is_ok() && filename(part).is_ok_and(|expected| name == expected))
}

#[derive(Deserialize)]
struct Release {
    draft: bool,
    prerelease: bool,
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    repository: String,
    version: String,
    assets: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    kind: String,
    target: String,
    version: String,
    protocol: u32,
    child_protocol: u32,
    size: u64,
    sha256: String,
}

#[derive(Clone)]
pub struct Installer {
    pub version: String,
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
    url: String,
}

impl Installer {
    /// The release's page, with its notes.
    pub fn notes(&self) -> String {
        format!("https://github.com/{REPO}/releases/tag/v{}", self.version)
    }

    pub async fn open(&self, http: &Client) -> Result<Response> {
        response(http.get(&self.url), self.size).await
    }
}

async fn response(request: reqwest::RequestBuilder, limit: u64) -> Result<Response> {
    let reply = request.send().await.map_err(|_| Network)?;
    if reply.status() != StatusCode::OK {
        return Err(Network);
    }
    if reply.content_length().is_some_and(|n| n > limit) {
        return Err(Invalid);
    }
    Ok(reply)
}

async fn small(http: &Client, url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut reply = response(http.get(url).timeout(Duration::from_secs(30)), limit).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| Network)? {
        if (bytes.len() + chunk.len()) as u64 > limit {
            return Err(Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl Release {
    fn version(&self) -> Result<&str> {
        if self.draft || self.prerelease {
            return Err(Invalid);
        }
        self.tag_name.strip_prefix('v').ok_or(Invalid)
    }

    fn asset(&self, name: &str, limit: u64) -> Result<(&Asset, [u8; 32])> {
        let mut found = self.assets.iter().filter(|a| a.name == name);
        let asset = found.next().ok_or(Invalid)?;
        let url = format!(
            "https://github.com/{REPO}/releases/download/{}/{name}",
            self.tag_name
        );
        if found.next().is_some()
            || asset.browser_download_url != url
            || !(1..=limit).contains(&asset.size)
        {
            return Err(Invalid);
        }
        let hash = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .and_then(decode)
            .ok_or(Invalid)?;
        Ok((asset, hash))
    }

    async fn metadata(&self, http: &Client, name: &str, limit: u64) -> Result<Vec<u8>> {
        let (asset, hash) = self.asset(name, limit)?;
        let bytes = small(http, &asset.browser_download_url, asset.size).await?;
        if bytes.len() as u64 != asset.size
            || digest::digest(&digest::SHA256, &bytes).as_ref() != hash
        {
            return Err(Invalid);
        }
        Ok(bytes)
    }

    fn verify(&self, bytes: &[u8], sig: &[u8]) -> Result<Installer> {
        signature::UnparsedPublicKey::new(&signature::ED25519, key().ok_or(Invalid)?)
            .verify(bytes, sig)
            .map_err(|_| Invalid)?;
        let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| Invalid)?;
        let version = self.version()?;
        if manifest.schema != 1 || manifest.repository != REPO || manifest.version != version {
            return Err(Invalid);
        }
        let mut names = HashSet::new();
        let mut targets = HashSet::new();
        for entry in &manifest.assets {
            if !names.insert(&entry.name)
                || !targets.insert((&entry.target, &entry.kind))
                || entry.version != version
            {
                return Err(Invalid);
            }
        }
        let entry = manifest
            .assets
            .iter()
            .find(|a| a.target == TARGET && a.kind == "installer")
            .ok_or(Error::Unsupported)?;
        let name = filename(version)?;
        let (asset, hash) = self.asset(&name, MAX_SIZE)?;
        if entry.protocol != relay_core::PROTOCOL
            || entry.child_protocol != relay_core::CHILD_PROTOCOL
            || entry.name != name
            || entry.size != asset.size
            || decode(&entry.sha256) != Some(hash)
        {
            return Err(Invalid);
        }
        Ok(Installer {
            version: version.to_owned(),
            name,
            size: asset.size,
            hash,
            url: asset.browser_download_url.clone(),
        })
    }

    async fn installer(&self, http: &Client) -> Result<Installer> {
        let bytes = self.metadata(http, "relay.json", 64 * 1024).await?;
        let signature = self.metadata(http, "relay.json.sig", 64).await?;
        self.verify(&bytes, &signature)
    }
}

async fn release(http: &Client, path: &str) -> Result<Release> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/{path}");
    let bytes = small(http, &url, 512 * 1024).await?;
    serde_json::from_slice(&bytes).map_err(|_| Invalid)
}

pub(super) async fn check(http: &Client) -> Result<Option<Installer>> {
    let latest = release(http, "latest").await?;
    if numeric(latest.version()?)? <= numeric(CURRENT)? {
        return Ok(None);
    }
    latest.installer(http).await.map(Some)
}

/// Only for the recovery copy, never an activation candidate.
pub(super) async fn recovery(http: &Client) -> Result<Installer> {
    let current = release(http, &format!("tags/v{CURRENT}")).await?;
    if current.version()? != CURRENT || numeric(CURRENT).is_err() {
        return Err(Invalid);
    }
    current.installer(http).await
}
