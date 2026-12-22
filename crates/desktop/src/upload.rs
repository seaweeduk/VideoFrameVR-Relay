//! The same private report format as the player. Only the encrypted archive leaves the PC.

use std::io::{self, Cursor, Write};
use std::time::Duration;

use flate2::{Compression, write::ZlibEncoder};
use openssl::cms::{CMSOptions, CmsContentInfo};
use openssl::{stack::Stack, symm::Cipher, x509::X509};
use reqwest::{Client, StatusCode, redirect, retry};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ENDPOINT: &str = "https://diagnostics.videoframevr.workers.dev/v1/reports";
const RECIPIENT: &[u8] = include_bytes!("../assets/diagnostics.pem");

fn report(log: &[u8]) -> io::Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    zip.start_file("README.txt", options)?;
    writeln!(
        zip,
        "{} {} desktop diagnostics",
        relay_core::DISPLAY_NAME,
        env!("CARGO_PKG_VERSION")
    )?;
    zip.start_file("logs/relay.log", options)?;
    zip.write_all(log)?;

    let mut compressed = ZlibEncoder::new(Vec::new(), Compression::fast());
    compressed.write_all(&zip.finish()?.into_inner())?;
    let mut recipients = Stack::new()?;
    recipients.push(X509::from_pem(RECIPIENT)?)?;
    let message = CmsContentInfo::encrypt(
        &recipients,
        &compressed.finish()?,
        Cipher::aes_256_gcm(),
        CMSOptions::BINARY,
    )?;
    Ok(message.to_der()?)
}

pub async fn send(log: Vec<u8>) -> Result<String, ()> {
    let body = tokio::task::spawn_blocking(move || report(&log))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    if body.len() > 2 * 1024 * 1024 {
        return Err(());
    }
    let mut response = Client::builder()
        .https_only(true)
        .no_gzip()
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| ())?
        .post(ENDPOINT)
        .header("Content-Type", "application/pkcs7-mime")
        .body(body)
        .send()
        .await
        .map_err(|_| ())?;
    if response.status() != StatusCode::CREATED {
        return Err(());
    }
    let mut code = Vec::with_capacity(6);
    while let Some(bytes) = response.chunk().await.map_err(|_| ())? {
        if code.len() + bytes.len() > 6 {
            return Err(());
        }
        code.extend_from_slice(&bytes);
    }
    if code.len() != 6
        || !code
            .iter()
            .all(|b| b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(b))
    {
        return Err(());
    }
    let mut code = String::from_utf8(code).map_err(|_| ())?;
    code.insert(3, '-');
    Ok(code)
}
