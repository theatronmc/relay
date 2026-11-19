use std::path::PathBuf;

use log::{error, info};
use theatron_relay::{Relay, config::Config};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main]
async fn main() -> eyre::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("relay.toml"), PathBuf::from);
    let relay = Relay::start(Config::load(&path)?).await?;

    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    loop {
        tokio::select! {
            _ = hangup.recv() => {
                match relay.reload_certificate() {
                    Ok(()) => info!("Reloaded the agent certificate"),
                    Err(e) => error!("Keeping the previous agent certificate: {e:#}"),
                }
                match relay.reload_signing_keys() {
                    Ok(count) => info!("Reloaded the engine signing keys: {count} trusted"),
                    Err(e) => error!("Keeping the previous engine signing keys: {e:#}"),
                }
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    info!("Draining");
    relay.drain();
    relay.finished().await;
    Ok(())
}
