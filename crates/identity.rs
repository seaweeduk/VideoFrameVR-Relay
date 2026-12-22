//! Shared by the two binary build scripts. Packagers can read the identity even
//! for a foreign architecture or a GUI executable without a console.

use std::{env, io};

#[path = "core/src/protocol.rs"]
mod protocol;

pub fn emit(pin: &str) -> io::Result<()> {
    for file in [
        "../../Cargo.toml",
        "../identity.rs",
        "../core/src/protocol.rs",
    ] {
        println!("cargo::rerun-if-changed={file}");
    }
    let version = env!("CARGO_PKG_VERSION");
    if !include_str!("../Cargo.toml")
        .lines()
        .any(|line| line == format!("version = \"{version}\""))
    {
        return Err(io::Error::other(
            "Match the desktop version to the root Cargo.toml.",
        ));
    }
    let target = env::var("TARGET").map_err(io::Error::other)?;
    let package = env!("CARGO_PKG_NAME");
    let (wire, child) = (protocol::PROTOCOL, protocol::CHILD_PROTOCOL);
    println!("cargo::rustc-env=RELAY_TARGET={target}");
    println!(
        r#"cargo::rustc-env=RELAY_IDENTITY={{"package":"{package}","version":"{version}","target":"{target}","protocol":{wire},"child_protocol":{child},"update_key":"{pin}"}}"#
    );
    Ok(())
}
