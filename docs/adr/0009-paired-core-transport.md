# 0009. Paired-Core connection: WebSocket, mutual TLS with pinned certificates, SPAKE2 pairing codes

Date: 2026-12-14 · Status: Accepted

## Context

`ARC-004` asks for a Shell to reach a Core on another machine "over WebSocket with mutual TLS after a one-time pairing (QR code or 6-digit code)". `SEC-030` asks for per-device certificates that users can list and revoke, with revocation taking effect within 5 s. ADR 0008 put this path on Android's critical path: a Core inside Termux is reached the same way, over loopback, and any app on the phone can open a loopback port.

A Core on a home or office LAN has no public name, so certificates from a certificate authority do not fit. The pairing code is the only secret the two ends share at first, and it is only six digits.

## Decision

1. **Transport.** The Shell protocol is unchanged (JSON-RPC 2.0, `ARC-010`). Over the network each WebSocket text message carries one JSON-RPC message, in place of one line on the local socket. `appd --listen HOST:PORT` turns the listener on (default port 7443); it is off unless asked for.
2. **TLS 1.3 only, both ends self-signed.** Each Core and each Shell creates an ECDSA P-256 certificate on first use and keeps it, readable only by the user, under the data directory's `pairing/` folder. Peers are recognised by the SHA-256 fingerprint of the certificate, not by a certificate authority or host name. The Core requires a client certificate on every connection and decides what the client may do after the handshake.
3. **Two WebSocket paths.**
   - `/pair` runs the pairing exchange. Anyone with a certificate may try.
   - `/shell` speaks the Shell protocol, and only to a paired device. Others get HTTP 403 before any protocol message.
4. **Pairing uses SPAKE2.** The Core opens a pairing offer: a random 6-digit code (or one the caller chooses, for the Termux start-up in ADR 0008), valid for 5 minutes, for one device, with 5 attempts. The Shell and Core run SPAKE2 (Ed25519 group) on the code, with both certificate fingerprints as the SPAKE2 identities, then exchange HMAC-SHA256 key confirmations over a transcript that also holds both fingerprints, the device name and both SPAKE2 messages. The Core sends its confirmation only after the Shell's checks out.
   - **Why not a hash of the code:** someone who can intercept the connection could record a hash and try all million codes offline in well under a second. SPAKE2 allows one guess per connection, and the attempt limit caps the guesses at five.
   - **Why the fingerprints are bound in:** a relay that terminates TLS shows each end a different certificate, so the confirmations disagree and neither side accepts, even with the right code.
   - Attempts are taken from the offer before the exchange runs, so parallel guesses cannot exceed the limit.
5. **QR codes carry the fingerprint.** The QR payload is `proot-ide://pair?addr=HOST:PORT&fp=SHA256&code=NNNNNN`. With it the Shell pins the Core's certificate before pairing starts. A typed code alone (no QR) still pairs safely, because of point 4.
6. **After pairing** the Core keeps the device (id, name, fingerprint) and the Shell keeps the Core (name, address, fingerprint). Reconnecting pins both sides by fingerprint and needs no code. A paired Core can move to another address without pairing again.
7. **Revocation** (`devices.revoke`) removes the device, closes its open connections at once and refuses new ones (403).
8. **Who can open codes.** `pairing.start` is refused on remote connections, so a paired (or lost) device cannot let further devices in. Paired devices may list and revoke devices.
9. **ring, not aws-lc-rs**, as the TLS crypto provider: ring cross-compiles to `aarch64-linux-android` without cmake. rustls 0.23.48 marks ring's provider deprecated because it lacks the post-quantum key exchange; revisit when the Android build can take aws-lc-rs.
10. **One implementation of the client.** The pairing client and the WebSocket client live in the Rust crate `core-pair`. The Android Shell will call them through the UniFFI bindings it needs anyway (`ARC-003`), rather than reimplementing SPAKE2 and the certificate pinning in Kotlin. The terminal Shell uses them directly (`app pair`, `app --core NAME`).

## Consequences

- New crate `core-pair` (identities, codes, the exchange, the device store, TLS configuration, server accept and client). New dependencies: rustls (already present through reqwest), tokio-rustls, tokio-tungstenite, rcgen, spake2, hmac.
- The Shell protocol gains `pairing.start`, `devices.list` and `devices.revoke`, and its version moves to 0.2.0 (minor: additive).
- Not done yet: mDNS discovery of Cores on the LAN, QR rendering, the desktop Compose Shell's remote connection, and the Android side (UniFFI bindings, QR scanning, the Termux set-up in ADR 0008). Remote Shells and Node Agents (`INF-003`) should share this pairing when Node Agents are built.
- Behaviour on real phones and networks (Termux on loopback, Wi-Fi changes, Android's background limits) is not tested here.
