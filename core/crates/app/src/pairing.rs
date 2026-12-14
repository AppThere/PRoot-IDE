//! `app pair`, `app cores`, `app pair-code` and `app devices` (ARC-004, SEC-030).

use std::io::Write;
use std::path::PathBuf;

use anyhow::Context;
use core_pair::client::{CoreBook, PairedCore};
use core_pair::{Fingerprint, Identity, PairUri};
use core_protocol::{Ack, DeviceListResult, PairingOffer, methods};
use serde_json::json;

use crate::client::Client;

pub fn book_path(paths: &appd::Paths) -> PathBuf {
    paths.pairing().join("cores.json")
}

/// This terminal's own certificate, shared by every Core it pairs with.
pub fn identity(paths: &appd::Paths) -> anyhow::Result<Identity> {
    Ok(Identity::load_or_create(
        &paths.pairing().join("shell-identity.json"),
        "PRoot IDE terminal Shell",
    )?)
}

fn default_device_name() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "this computer".into());
    format!("Terminal on {host}")
}

pub async fn pair(
    target: &str,
    code: Option<String>,
    name: Option<String>,
    alias: Option<String>,
) -> anyhow::Result<()> {
    let paths = appd::Paths::discover();
    let target = PairUri::parse(target)?;
    let code = match code.or_else(|| target.code.clone()) {
        Some(c) => c,
        None => {
            print!("Pairing code shown on the Core: ");
            std::io::stdout().flush()?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            line
        }
    };
    let id = identity(&paths)?;
    let name = name.unwrap_or_else(default_device_name);
    let mut core: PairedCore = core_pair::client::pair(&target, &code, &id, &name)
        .await
        .with_context(|| format!("pairing with {}", target.addr))?;
    if let Some(a) = alias {
        core.name = a;
    }
    println!("Paired with {} as \"{name}\".", core.addr);
    println!("Core fingerprint: {}", core.fingerprint.short());
    println!("Use it with: app --core {} status", core.name);
    let mut book = CoreBook::open(&book_path(&paths))?;
    book.add(core)?;
    Ok(())
}

pub fn cores(forget: Option<String>) -> anyhow::Result<()> {
    let paths = appd::Paths::discover();
    let mut book = CoreBook::open(&book_path(&paths))?;
    if let Some(f) = forget {
        if book.remove(&f)? {
            println!("Forgot {f}. Revoke this device on that Core too (`app devices --revoke`).");
        } else {
            println!("No paired Core called {f}.");
        }
        return Ok(());
    }
    if book.cores.is_empty() {
        println!("No paired Cores. Pair with `app pair <link or host:port>`.");
    }
    for c in &book.cores {
        println!("{:<20} {:<24} {}", c.name, c.addr, c.fingerprint.short());
    }
    Ok(())
}

pub async fn pair_code(c: &Client, code: Option<String>) -> anyhow::Result<()> {
    let o: PairingOffer = c
        .call(methods::PAIRING_START, json!({ "code": code }))
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let mins = o.expires_at_ms.saturating_sub(now).div_ceil(60_000);
    println!(
        "Pairing code: {} {} (valid for {mins} min, one device)",
        &o.code[..3],
        &o.code[3..]
    );
    if let Ok(fp) = Fingerprint::parse(&o.core_fingerprint) {
        println!("Core fingerprint: {}", fp.short());
    }
    match o.uri {
        Some(uri) => println!("Pairing link: {uri}"),
        None => println!(
            "This Core is not listening for remote Shells; start appd with --listen HOST:PORT."
        ),
    }
    Ok(())
}

pub async fn devices(c: &Client, revoke: Option<String>) -> anyhow::Result<()> {
    if let Some(id) = revoke {
        let r: Ack = c
            .call(methods::DEVICES_REVOKE, json!({ "deviceId": id }))
            .await?;
        println!(
            "{}",
            if r.ok {
                format!("Revoked {id}; its connections are closed.")
            } else {
                format!("No paired device {id}.")
            }
        );
        return Ok(());
    }
    let list: DeviceListResult = c.call(methods::DEVICES_LIST, json!({})).await?;
    if list.devices.is_empty() {
        println!("No paired devices on {}.", c.endpoint);
    }
    for d in list.devices {
        let fp = Fingerprint::parse(&d.fingerprint)
            .map(|f| f.short())
            .unwrap_or(d.fingerprint);
        println!(
            "{:<16} {:<28} {}  {}",
            d.device_id,
            d.name,
            fp,
            if d.connected { "connected" } else { "" }
        );
    }
    Ok(())
}
