//! Paired devices (`SEC-030`): the Shells a Core accepts, each known by its
//! certificate fingerprint. Users list and revoke them; a revoke closes the
//! device's open connections at once.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::{Fingerprint, PairError, Result, now_ms, write_private};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub device_id: String,
    pub name: String,
    pub fingerprint: Fingerprint,
    pub paired_at_ms: u64,
    #[serde(default)]
    pub last_seen_ms: u64,
}

/// A paired device and whether it has a connection open now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatus {
    pub device: PairedDevice,
    pub connected: bool,
}

#[derive(Default)]
struct Inner {
    devices: BTreeMap<String, PairedDevice>,
    live: HashMap<Fingerprint, usize>,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    devices: Vec<PairedDevice>,
}

#[derive(Clone)]
pub struct DeviceStore {
    path: PathBuf,
    inner: Arc<Mutex<Inner>>,
    revoked: broadcast::Sender<Fingerprint>,
}

pub fn device_id(fp: &Fingerprint) -> String {
    format!("d-{}", &fp.as_str()[..12])
}

impl DeviceStore {
    /// Opens the store at `path`; a missing file is an empty store.
    pub fn open(path: &Path) -> Result<Self> {
        let file: File = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| PairError::Store(format!("{}: {e}", path.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(e.into()),
        };
        let (revoked, _) = broadcast::channel(64);
        Ok(Self {
            path: path.to_path_buf(),
            inner: Arc::new(Mutex::new(Inner {
                devices: file
                    .devices
                    .into_iter()
                    .map(|d| (d.device_id.clone(), d))
                    .collect(),
                live: HashMap::new(),
            })),
            revoked,
        })
    }

    fn save(&self, inner: &Inner) -> Result<()> {
        let file = File {
            devices: inner.devices.values().cloned().collect(),
        };
        write_private(
            &self.path,
            &serde_json::to_vec_pretty(&file).unwrap_or_default(),
        )
    }

    pub fn list(&self) -> Vec<DeviceStatus> {
        let inner = self.inner.lock().unwrap();
        inner
            .devices
            .values()
            .map(|d| DeviceStatus {
                connected: inner.live.get(&d.fingerprint).copied().unwrap_or(0) > 0,
                device: d.clone(),
            })
            .collect()
    }

    pub fn find(&self, fp: &Fingerprint) -> Option<PairedDevice> {
        self.inner
            .lock()
            .unwrap()
            .devices
            .values()
            .find(|d| &d.fingerprint == fp)
            .cloned()
    }

    /// Adds (or renames) the device with this fingerprint.
    pub fn add(&self, fp: &Fingerprint, name: &str) -> Result<PairedDevice> {
        let mut inner = self.inner.lock().unwrap();
        let id = device_id(fp);
        let device = PairedDevice {
            device_id: id.clone(),
            name: name.to_string(),
            fingerprint: fp.clone(),
            paired_at_ms: now_ms(),
            last_seen_ms: 0,
        };
        inner.devices.insert(id, device.clone());
        self.save(&inner)?;
        Ok(device)
    }

    /// Removes a device and closes its connections. False if it was not paired.
    pub fn revoke(&self, device_id: &str) -> Result<bool> {
        let mut inner = self.inner.lock().unwrap();
        let Some(d) = inner.devices.remove(device_id) else {
            return Ok(false);
        };
        self.save(&inner)?;
        drop(inner);
        let _ = self.revoked.send(d.fingerprint);
        Ok(true)
    }

    /// Notified with the fingerprint of each revoked device.
    pub fn subscribe_revoked(&self) -> broadcast::Receiver<Fingerprint> {
        self.revoked.subscribe()
    }

    /// Marks a connection from `fp` open until the guard drops.
    pub fn track(&self, fp: &Fingerprint) -> LiveGuard {
        let mut inner = self.inner.lock().unwrap();
        *inner.live.entry(fp.clone()).or_default() += 1;
        if let Some(d) = inner.devices.values_mut().find(|d| &d.fingerprint == fp) {
            d.last_seen_ms = now_ms();
        }
        LiveGuard {
            store: self.clone(),
            fp: fp.clone(),
        }
    }
}

pub struct LiveGuard {
    store: DeviceStore,
    fp: Fingerprint,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut inner = self.store.inner.lock().unwrap();
        if let Some(n) = inner.live.get_mut(&self.fp) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                inner.live.remove(&self.fp);
            }
        }
        if let Some(d) = inner
            .devices
            .values_mut()
            .find(|d| d.fingerprint == self.fp)
        {
            d.last_seen_ms = now_ms();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sec_030_devices_persist_list_and_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing/devices.json");
        let store = DeviceStore::open(&path).unwrap();
        let fp = Fingerprint::of(b"phone");
        let d = store.add(&fp, "Pixel").unwrap();
        assert_eq!(d.device_id, device_id(&fp));

        let reopened = DeviceStore::open(&path).unwrap();
        assert_eq!(reopened.find(&fp).unwrap().name, "Pixel");

        let guard = store.track(&fp);
        assert!(store.list()[0].connected);
        drop(guard);
        assert!(!store.list()[0].connected);

        let mut revoked = store.subscribe_revoked();
        assert!(store.revoke(&d.device_id).unwrap());
        assert_eq!(revoked.recv().await.unwrap(), fp);
        assert!(store.find(&fp).is_none());
        assert!(!store.revoke(&d.device_id).unwrap());
        assert!(DeviceStore::open(&path).unwrap().list().is_empty());
    }
}
