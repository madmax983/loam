//! Entrypoints for the loopback host, observer and read-only notebook.

#![allow(
    clippy::redundant_pub_crate,
    reason = "binary modules share internal protocol types"
)]

mod console;
mod host;
mod wire;

#[autumn_web::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("loam: {error:#}");
        std::process::exit(2);
    }
}

#[allow(
    clippy::future_not_send,
    reason = "Autumn owns the server future on the main runtime thread"
)]
async fn run() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        None | Some("console") => console::launch().await,
        Some("host") => host::run().await,
        Some("naturalist") => console::naturalist().await?,
        Some("--help" | "-h") => println!("Usage: loam [console | host | naturalist]"),
        Some(mode) => anyhow::bail!("unknown mode {mode}; use loam --help"),
    }
    Ok(())
}
