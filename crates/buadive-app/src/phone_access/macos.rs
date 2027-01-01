//! The Mac's names and addresses, and the file mode that keeps `phone.json` private.
use super::{is_tailscale, Networks};
use std::{net::Ipv4Addr, os::unix::fs::PermissionsExt as _, path::Path};

pub(super) fn networks() -> Networks {
    sort(interfaces())
}

fn sort(interfaces: Vec<(String, Ipv4Addr)>) -> Networks {
    let mut found = Networks::default();
    for (name, ip) in interfaces {
        if name.starts_with("en") && ip.is_private() {
            found.local.push(ip);
        } else if name.starts_with("utun") && is_tailscale(&ip) {
            found.tailscale.push(ip);
        }
    }
    found
}

fn interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    let mut first: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: on success `first` heads a list that stays valid until `freeifaddrs`. Names are C
    // strings, and an address tagged AF_INET is a `sockaddr_in`.
    unsafe {
        if libc::getifaddrs(&mut first) != 0 {
            return found;
        }
        let mut next = first;
        while let Some(entry) = next.as_ref() {
            next = entry.ifa_next;
            let up = entry.ifa_flags & libc::IFF_RUNNING as u32 != 0;
            if up && !entry.ifa_addr.is_null() && i32::from((*entry.ifa_addr).sa_family) == libc::AF_INET {
                let address = entry.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
                let name = std::ffi::CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned();
                found.push((name, Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr))));
            }
        }
        libc::freeifaddrs(first);
    }
    found
}

/// The name before `.local`, and the one people see.
pub(super) async fn names() -> (Option<String>, Option<String>) {
    tokio::join!(computer_name("LocalHostName"), computer_name("ComputerName"))
}

async fn computer_name(kind: &str) -> Option<String> {
    let output = tokio::process::Command::new("/usr/sbin/scutil").args(["--get", kind]).output().await.ok()?;
    let name = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !name.is_empty()).then_some(name)
}

pub(super) fn keep_private(path: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::phone_access::tests::phones_in;
    use std::{path::PathBuf, sync::Arc};

    /// Locks the folder until it is dropped.
    pub(in crate::phone_access) struct Blocked(PathBuf);

    pub(in crate::phone_access) fn block_saves(path: &Path) -> Blocked {
        let dir = path.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        Blocked(dir)
    }

    impl Drop for Blocked {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn virtual_machines_and_other_vpns_are_left_out() {
        let named = |name: &str, ip: [u8; 4]| (name.to_string(), Ipv4Addr::from(ip));
        let found = sort(vec![
            named("lo0", [127, 0, 0, 1]),
            named("bridge100", [192, 168, 64, 1]),
            named("utun3", [10, 8, 0, 2]),
            named("utun4", [100, 100, 1, 1]),
            named("en0", [169, 254, 9, 9]),
            named("en1", [192, 168, 1, 5]),
            named("en2", [8, 8, 8, 8]),
        ]);
        assert_eq!(found.addresses(), [[192, 168, 1, 5], [100, 100, 1, 1]].map(Ipv4Addr::from));
    }

    #[tokio::test]
    async fn only_the_owner_can_read_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        let path = dir.path().join("phone.json");
        let mode = || path.metadata().unwrap().permissions().mode() & 0o777;
        Arc::clone(&phones).turn_on().await;
        assert_eq!(mode(), 0o600);
        Arc::clone(&phones).turn_off().await;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        phones_in(&dir).start().await;
        assert_eq!(mode(), 0o600);
    }
}
