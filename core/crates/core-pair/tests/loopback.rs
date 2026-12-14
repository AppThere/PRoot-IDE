//! Pairing and the Shell channel over real TLS on loopback (ARC-004, SEC-030).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use core_pair::client::{self, PairedCore};
use core_pair::exchange::Refusal;
use core_pair::server::{Accepted, PairingService, advertised_addresses, shell_channel};
use core_pair::{Identity, PairError, PairUri, tls};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;

/// A Core whose Shell channel echoes each message back.
async fn echo_core(dir: &std::path::Path) -> (PairingService, SocketAddr) {
    let svc = PairingService::open(&dir.join("pairing"), "test core").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    svc.set_addresses(advertised_addresses(addr));
    let acceptor = TlsAcceptor::from(tls::server_config(&svc.identity().unwrap()).unwrap());
    let s = svc.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (s, acceptor) = (s.clone(), acceptor.clone());
            tokio::spawn(async move {
                if let Ok(Accepted::Shell { ws, device }) = s.accept(&acceptor, tcp).await {
                    let mut ch = shell_channel(*ws, s.devices(), &device);
                    while let Some(m) = ch.incoming.next().await {
                        if ch.outgoing.send(format!("echo:{m}")).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });
    (svc, addr)
}

fn shell_identity() -> Identity {
    Identity::generate("shell").unwrap()
}

async fn echo(core: &PairedCore, id: &Identity, text: &str) -> String {
    let mut ws = client::connect(core, id).await.unwrap();
    ws.send(Message::text(text)).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
        other => panic!("no echo: {other:?}"),
    }
}

#[tokio::test]
async fn arc_004_pair_from_qr_link_then_open_the_shell_channel() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(None).unwrap();
    assert_eq!(offer.addresses[0], addr.to_string());
    let target = PairUri::parse(&offer.uri().unwrap()).unwrap();
    assert_eq!(target.fingerprint.as_ref(), Some(&offer.core_fingerprint));

    let id = shell_identity();
    let core = client::pair(&target, target.code.as_deref().unwrap(), &id, "Pixel 9")
        .await
        .unwrap();
    assert_eq!(core.fingerprint, offer.core_fingerprint);

    let devices = svc.devices().list();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device.name, "Pixel 9");
    assert_eq!(devices[0].device.fingerprint, *id.fingerprint());
    assert_eq!(devices[0].device.device_id, core.device_id);

    assert_eq!(echo(&core, &id, "hello").await, "echo:hello");
}

/// Pairing from a typed code alone, with no fingerprint to pin first.
#[tokio::test]
async fn arc_004_pair_from_a_typed_code() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(Some("042 042")).unwrap();
    assert_eq!(offer.code, "042042");
    let id = shell_identity();
    let target = PairUri::parse(&addr.to_string()).unwrap();
    let core = client::pair(&target, "042042", &id, "Tablet")
        .await
        .unwrap();
    assert_eq!(core.fingerprint, offer.core_fingerprint);
    assert_eq!(echo(&core, &id, "x").await, "echo:x");
}

#[tokio::test]
async fn arc_004_a_code_pairs_one_device_only() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let target = PairUri::parse(&addr.to_string()).unwrap();
    let err = client::pair(&target, "111111", &shell_identity(), "a").await;
    assert!(
        matches!(err, Err(PairError::Refused(Refusal::NoOffer))),
        "{err:?}"
    );

    let offer = svc.open_offer(None).unwrap();
    client::pair(&target, &offer.code, &shell_identity(), "a")
        .await
        .unwrap();
    let err = client::pair(&target, &offer.code, &shell_identity(), "b").await;
    assert!(
        matches!(err, Err(PairError::Refused(Refusal::NoOffer))),
        "{err:?}"
    );
    assert_eq!(svc.devices().list().len(), 1);
}

#[tokio::test]
async fn arc_004_wrong_codes_burn_the_offer() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(None).unwrap();
    let wrong = if offer.code == "000000" {
        "000001"
    } else {
        "000000"
    };
    let target = PairUri::parse(&addr.to_string()).unwrap();
    for _ in 0..core_pair::code::MAX_ATTEMPTS {
        let err = client::pair(&target, wrong, &shell_identity(), "guess").await;
        assert!(
            matches!(err, Err(PairError::Refused(Refusal::WrongCode))),
            "{err:?}"
        );
    }
    // Even the right code is refused now.
    let err = client::pair(&target, &offer.code, &shell_identity(), "late").await;
    assert!(
        matches!(err, Err(PairError::Refused(Refusal::TooManyAttempts))),
        "{err:?}"
    );
    assert!(!svc.offer_open());
    assert!(svc.devices().list().is_empty());
}

#[tokio::test]
async fn arc_004_unpaired_devices_cannot_open_the_shell_channel() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let fp = svc.identity().unwrap().fingerprint().clone();
    let stranger = PairedCore {
        name: "x".into(),
        addr: addr.to_string(),
        fingerprint: fp,
        device_id: "d-x".into(),
    };
    let err = client::connect(&stranger, &shell_identity()).await;
    assert!(matches!(err, Err(PairError::NotPaired)), "{:?}", err.err());
}

/// The Shell refuses a Core whose certificate is not the pinned one, both
/// when pairing from a QR link and when reconnecting.
#[tokio::test]
async fn arc_004_shell_refuses_a_core_with_another_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(None).unwrap();
    let other = Identity::generate("impostor").unwrap();
    let target = PairUri {
        addr: addr.to_string(),
        fingerprint: Some(other.fingerprint().clone()),
        code: None,
    };
    let err = client::pair(&target, &offer.code, &shell_identity(), "p").await;
    assert!(
        matches!(err, Err(PairError::FingerprintMismatch)),
        "{err:?}"
    );

    let id = shell_identity();
    let mut core = client::pair(
        &PairUri::parse(&addr.to_string()).unwrap(),
        &offer.code,
        &id,
        "p",
    )
    .await
    .unwrap();
    core.fingerprint = other.fingerprint().clone();
    let err = client::connect(&core, &id).await;
    assert!(
        matches!(err, Err(PairError::FingerprintMismatch)),
        "{:?}",
        err.err()
    );
}

#[tokio::test]
async fn sec_030_revoking_a_device_closes_it_within_5_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(None).unwrap();
    let id = shell_identity();
    let core = client::pair(
        &PairUri::parse(&addr.to_string()).unwrap(),
        &offer.code,
        &id,
        "p",
    )
    .await
    .unwrap();
    let mut ws = client::connect(&core, &id).await.unwrap();
    ws.send(Message::text("ping")).await.unwrap();
    assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
    assert!(svc.devices().list()[0].connected);

    let start = Instant::now();
    assert!(svc.devices().revoke(&core.device_id).unwrap());
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(_))) | Some(Ok(Message::Ping(_))) => continue,
                _ => return,
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "connection still open after revoke");
    assert!(start.elapsed() < Duration::from_secs(5));

    let err = client::connect(&core, &id).await;
    assert!(matches!(err, Err(PairError::NotPaired)), "{:?}", err.err());
    // The device shows as gone and disconnected.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(svc.devices().list().is_empty());
}

/// Line-based clients use a paired Core through the bridge.
#[tokio::test]
async fn arc_004_line_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, addr) = echo_core(dir.path()).await;
    let offer = svc.open_offer(None).unwrap();
    let id = shell_identity();
    let core = client::pair(
        &PairUri::parse(&addr.to_string()).unwrap(),
        &offer.code,
        &id,
        "p",
    )
    .await
    .unwrap();
    let stream = client::into_lines(client::connect(&core, &id).await.unwrap());
    let (r, mut w) = tokio::io::split(stream);
    w.write_all(b"{\"a\":1}\n").await.unwrap();
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(r).read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(line, "echo:{\"a\":1}\n");
}
