#[path = "../identity.rs"]
mod identity;

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    identity::emit("")
}
