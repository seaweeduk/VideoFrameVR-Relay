use std::{env, fs, io, path::PathBuf, process::Command};

#[path = "../identity.rs"]
mod identity;

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=RELAY_UPDATE_KEY");
    let pin = env::var("RELAY_UPDATE_KEY").unwrap_or_default();
    if !pin.is_empty()
        && (pin.len() != 64
            || !pin
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || pin.bytes().all(|b| b == b'0'))
    {
        return Err(io::Error::other(
            "Expected a lowercase hex Ed25519 public key.",
        ));
    }
    identity::emit(&pin)?;
    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }

    println!("cargo::rerun-if-changed=assets/icon.ico");
    println!("cargo::rerun-if-changed=assets/windows.rc");
    let version = env!("CARGO_PKG_VERSION");
    let parts: Vec<_> = version.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|s| s.parse::<u16>().map_or(true, |n| n.to_string() != *s))
    {
        return Err(io::Error::other(
            "Use a numeric Windows version such as 1.2.3.",
        ));
    }
    let out =
        PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Missing OUT_DIR"))?);
    fs::write(
        out.join("version.h"),
        format!(
            "#define VERSION_NUM {},0\n#define VERSION_TEXT \"{version}\"\n",
            parts.join(",")
        ),
    )?;

    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = out.join(if msvc { "relay.res" } else { "relay.o" });
    let status = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/i"])
            .arg(&out)
            .arg("/fo")
            .arg(&resource)
            .arg("assets/windows.rc")
            .status()?
    } else {
        Command::new("x86_64-w64-mingw32-windres")
            .arg("-I")
            .arg(&out)
            .arg("assets/windows.rc")
            .arg(&resource)
            .status()?
    };
    if !status.success() {
        return Err(io::Error::other(
            "Could not compile the Windows app icon and version.",
        ));
    }
    println!("cargo::rustc-link-arg={}", resource.display());
    Ok(())
}
