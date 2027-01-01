//! The PC's name and addresses. `phone.json` needs nothing more to stay private, because
//! `%APPDATA%` is closed to other users.
use super::{is_tailscale, Networks};
use std::{net::Ipv4Addr, path::Path};
use windows::{
    Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN, SOCKET_ADDRESS},
        System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW},
    },
    core::PWSTR,
};

struct Adapter {
    name: String,
    kind: u32,
    /// Hyper-V, WSL and VirtualBox call their adapters Ethernet too, but those lead nowhere.
    has_gateway: bool,
    ips: Vec<Ipv4Addr>,
}

pub(super) fn networks() -> Networks {
    sort(adapters())
}

fn sort(adapters: Vec<Adapter>) -> Networks {
    let mut found = Networks::default();
    for adapter in adapters {
        let local = matches!(adapter.kind, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211) && adapter.has_gateway;
        if adapter.name.starts_with("Tailscale") {
            found.tailscale.extend(adapter.ips.iter().filter(|ip| is_tailscale(ip)));
        } else if local {
            found.local.extend(adapter.ips.iter().filter(|ip| ip.is_private()));
        }
    }
    found
}

/// Every adapter that is up, best connection first as Windows lists them.
fn adapters() -> Vec<Adapter> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut found = Vec::new();
    let mut size: u32 = 16 * 1024;
    // The list can grow between two calls.
    for _ in 0..4 {
        // `u64` keeps the entries aligned.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let result = unsafe { GetAdaptersAddresses(AF_INET.0.into(), flags, None, Some(first), &mut size) };
        if result == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if result != ERROR_SUCCESS.0 {
            tracing::warn!("Could not list the network adapters: error {result}");
            return found;
        }
        // SAFETY: on success the buffer holds lists whose pointers stay inside it.
        unsafe {
            let mut next = first.cast_const();
            while let Some(entry) = next.as_ref() {
                next = entry.Next;
                if entry.OperStatus != IfOperStatusUp {
                    continue;
                }
                let mut ips = Vec::new();
                let mut address = entry.FirstUnicastAddress.cast_const();
                while let Some(unicast) = address.as_ref() {
                    address = unicast.Next;
                    ips.extend(ipv4(&unicast.Address));
                }
                let mut has_gateway = false;
                let mut address = entry.FirstGatewayAddress.cast_const();
                while let Some(gateway) = address.as_ref() {
                    address = gateway.Next;
                    has_gateway |= ipv4(&gateway.Address).is_some();
                }
                let name = entry.FriendlyName.to_string().unwrap_or_default();
                found.push(Adapter { name, kind: entry.IfType, has_gateway, ips });
            }
        }
        return found;
    }
    found
}

/// SAFETY: the pointer has to be null or lead to an address of the family it names.
unsafe fn ipv4(address: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    let socket = unsafe { address.lpSockaddr.as_ref() }?;
    if socket.sa_family != AF_INET {
        return None;
    }
    let socket = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned() };
    Some(Ipv4Addr::from(u32::from_be(unsafe { socket.sin_addr.S_un.S_addr })))
}

/// The name before `.local`, and the one people see. Windows has one for both. The older kind of
/// computer name stops at 15 letters, so this asks for the full one.
pub(super) async fn names() -> (Option<String>, Option<String>) {
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    let asked = unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, PWSTR(buffer.as_mut_ptr()), &mut size) };
    let name = asked.is_ok().then(|| String::from_utf16_lossy(&buffer[..size as usize])).filter(|n| !n.is_empty());
    (name.clone(), name)
}

pub(super) fn keep_private(_: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{fs::File, os::windows::fs::OpenOptionsExt as _};

    /// Windows can't replace a file that someone else holds open.
    pub(in crate::phone_access) fn block_saves(path: &Path) -> File {
        std::fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap()
    }

    fn adapter(name: &str, kind: u32, has_gateway: bool, ip: [u8; 4]) -> Adapter {
        Adapter { name: name.into(), kind, has_gateway, ips: vec![ip.into()] }
    }

    #[test]
    fn virtual_machines_and_other_vpns_are_left_out() {
        let found = sort(vec![
            adapter("Loopback Pseudo-Interface 1", 24, false, [127, 0, 0, 1]),
            adapter("vEthernet (WSL)", IF_TYPE_ETHERNET_CSMACD, false, [172, 20, 0, 1]),
            adapter("Work VPN", 53, true, [10, 8, 0, 2]),
            adapter("Tailscale", 53, false, [100, 100, 1, 1]),
            adapter("Ethernet", IF_TYPE_ETHERNET_CSMACD, true, [169, 254, 9, 9]),
            adapter("Wi-Fi", IF_TYPE_IEEE80211, true, [192, 168, 1, 5]),
        ]);
        assert_eq!(found.addresses(), [[192, 168, 1, 5], [100, 100, 1, 1]].map(Ipv4Addr::from));
    }

    #[test]
    fn the_adapters_can_be_read() {
        let found = adapters();
        assert!(found.iter().any(|a| a.ips.contains(&Ipv4Addr::LOCALHOST)));
        assert!(found.iter().all(|a| !a.name.is_empty()));
    }
}
