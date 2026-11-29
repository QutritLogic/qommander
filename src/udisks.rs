// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Mounting, unlocking and ejecting drives through UDisks2 on the system bus: the service the
//! desktop's file manager and `udisksctl` use. No sudo: when UDisks wants authorisation (for an
//! internal drive, say), the desktop's password prompt appears. Talking to it directly rather
//! than through `udisksctl` needs no extra program, and the passphrase for an encrypted drive
//! goes to UDisks over the bus, never through a pipe or a command line.

use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

const BUS: &str = "org.freedesktop.UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";

/// Options for every call: let the desktop ask for a password when one is needed.
fn options() -> HashMap<&'static str, Value<'static>> {
    HashMap::from([("auth.no_user_interaction", Value::from(false))])
}

fn system_bus() -> Result<Connection, String> {
    Connection::system().map_err(|e| format!("can't reach the system's drive service (UDisks2): {e}"))
}

/// UDisks' own message: "Error mounting /dev/sdb1: wrong fs type" → "wrong fs type".
fn message(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(msg), _) => msg.rsplit(": ").next().unwrap_or(&msg).trim().to_string(),
        other => other.to_string(),
    }
}

/// The UDisks object of a device such as /dev/sdb1 or /dev/mapper/luks-….
fn object(conn: &Connection, device: &str) -> Result<OwnedObjectPath, String> {
    let manager = Proxy::new(conn, BUS, "/org/freedesktop/UDisks2/Manager", "org.freedesktop.UDisks2.Manager").map_err(message)?;
    let spec = HashMap::from([("path", Value::from(device))]);
    let found: Vec<OwnedObjectPath> = manager.call("ResolveDevice", &(spec, options())).map_err(message)?;
    found.into_iter().next().ok_or_else(|| format!("{device}: no such drive"))
}

fn proxy<'a>(conn: &'a Connection, path: &'a OwnedObjectPath, interface: &'a str) -> Result<Proxy<'a>, String> {
    Proxy::new(conn, BUS, path.as_str(), interface).map_err(message)
}

/// Mounts a file system and returns where (e.g. /media/qubit/USB).
pub fn mount(device: &str) -> Result<String, String> {
    let conn = system_bus()?;
    let path = object(&conn, device)?;
    proxy(&conn, &path, "org.freedesktop.UDisks2.Filesystem")?.call("Mount", &(options(),)).map_err(message)
}

pub fn unmount(device: &str) -> Result<(), String> {
    let conn = system_bus()?;
    let path = object(&conn, device)?;
    proxy(&conn, &path, "org.freedesktop.UDisks2.Filesystem")?.call::<_, _, ()>("Unmount", &(options(),)).map_err(message)
}

/// Unlocks an encrypted volume and returns the unlocked device (e.g. /dev/dm-3). The
/// passphrase goes to UDisks over the bus, never on a command line.
pub fn unlock(device: &str, passphrase: &str) -> Result<String, String> {
    let conn = system_bus()?;
    let path = object(&conn, device)?;
    let clear: OwnedObjectPath = proxy(&conn, &path, "org.freedesktop.UDisks2.Encrypted")?.call("Unlock", &(passphrase, options())).map_err(message)?;
    let bytes: Vec<u8> = proxy(&conn, &clear, BLOCK)?.get_property("Device").map_err(message)?;
    Ok(device_path(&bytes))
}

pub fn lock(device: &str) -> Result<(), String> {
    let conn = system_bus()?;
    let path = object(&conn, device)?;
    proxy(&conn, &path, "org.freedesktop.UDisks2.Encrypted")?.call::<_, _, ()>("Lock", &(options(),)).map_err(message)
}

/// Powers off the drive a device is on (a USB stick or disk), so it can be pulled out.
pub fn power_off(device: &str) -> Result<(), String> {
    let conn = system_bus()?;
    let path = object(&conn, device)?;
    let drive: OwnedObjectPath = proxy(&conn, &path, BLOCK)?.get_property("Drive").map_err(message)?;
    if drive.as_str() == "/" {
        return Err(format!("{device} isn't on a drive that can be powered off"));
    }
    proxy(&conn, &drive, "org.freedesktop.UDisks2.Drive")?.call::<_, _, ()>("PowerOff", &(options(),)).map_err(message)
}

/// UDisks gives device names as NUL-terminated bytes.
fn device_path(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_and_messages() {
        assert_eq!(device_path(b"/dev/dm-3\0"), "/dev/dm-3");
        assert_eq!(device_path(b"/dev/sdb1"), "/dev/sdb1");
        let e = zbus::Error::MethodError(
            zbus::names::OwnedErrorName::try_from("org.freedesktop.UDisks2.Error.Failed").unwrap(),
            Some("Error mounting /dev/sdb1 at /media/x: wrong fs type".into()),
            zbus::message::Message::method_call("/", "x").unwrap().build(&()).unwrap(),
        );
        assert_eq!(message(e), "wrong fs type");
    }

    /// A real mount and unmount, of a scratch volume named in the environment (a loop device
    /// set up with `udisksctl loop-setup -f <image>`):
    /// QOMMANDER_TEST_UDISKS=/dev/loopN cargo test udisks -- --ignored
    #[test]
    #[ignore]
    fn mounts_and_unmounts_a_scratch_volume() {
        let Ok(dev) = std::env::var("QOMMANDER_TEST_UDISKS") else { return };
        let at = mount(&dev).unwrap();
        assert!(std::path::Path::new(&at).is_dir(), "{at}");
        assert!(std::fs::read_to_string("/proc/mounts").unwrap().contains(&at));
        unmount(&dev).unwrap();
        assert!(!std::fs::read_to_string("/proc/mounts").unwrap().contains(&at));
        assert!(mount("/dev/no-such-device").is_err());
    }

    /// Unlock with a wrong and the right passphrase, then lock, of an encrypted scratch volume
    /// (passphrase "qommander-test"): QOMMANDER_TEST_UDISKS_LUKS=/dev/loopN … -- --ignored
    #[test]
    #[ignore]
    fn unlocks_and_locks_a_scratch_volume() {
        let Ok(dev) = std::env::var("QOMMANDER_TEST_UDISKS_LUKS") else { return };
        assert!(unlock(&dev, "wrong").is_err());
        let clear = unlock(&dev, "qommander-test").unwrap();
        assert!(clear.starts_with("/dev/dm-"), "{clear}");
        let at = mount(&clear).unwrap();
        assert!(std::path::Path::new(&at).is_dir());
        unmount(&clear).unwrap();
        lock(&dev).unwrap();
        assert!(unlock(&dev, "wrong").is_err());
    }

    /// The system's own disk resolves to a UDisks object (skipped where there is no UDisks).
    #[test]
    fn resolves_a_device() {
        let Ok(conn) = Connection::system() else { return };
        let Ok(root) = std::fs::read_to_string("/proc/mounts") else { return };
        let Some(dev) = root.lines().filter_map(|l| l.split_whitespace().next()).find(|d| d.starts_with("/dev/sd") || d.starts_with("/dev/nvme")) else { return };
        if let Ok(path) = object(&conn, dev) {
            assert!(path.as_str().starts_with("/org/freedesktop/UDisks2/block_devices/"), "{path:?}");
        }
    }
}
