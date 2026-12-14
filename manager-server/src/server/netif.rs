//! IPv4 interface addresses (getifaddrs), for per-interface announces and
//! the "is this client local" check.

use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub addr: Ipv4Addr,
    pub up: bool,
    pub loopback: bool,
    pub multicast: bool,
}

/// Every IPv4 address on this host.
pub fn ipv4_interfaces() -> Vec<Interface> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list we free below; we only
    // read entries while it is alive.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || (*ifa.ifa_addr).sa_family as i32 != libc::AF_INET {
                continue;
            }
            let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
            let addr = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name)
                .to_string_lossy()
                .into_owned();
            let flags = ifa.ifa_flags as i32;
            out.push(Interface {
                name,
                addr,
                up: flags & libc::IFF_UP != 0,
                loopback: flags & libc::IFF_LOOPBACK != 0,
                multicast: flags & libc::IFF_MULTICAST != 0,
            });
        }
        libc::freeifaddrs(head);
    }
    out
}

/// Antelope's `is_local_address`: loopback or one of this host's addresses.
pub fn is_local(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => return v6.is_loopback(),
        },
        v4 => v4,
    };
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || ipv4_interfaces().iter().any(|i| i.addr == v4),
        IpAddr::V6(_) => false,
    }
}

/// Interfaces we announce on: up, IPv4, multicast-capable or loopback, not
/// link-local (169.254/16 is where Dante islands live; Antelope clients are
/// not there).
pub fn announce_interfaces(include_remote: bool) -> Vec<Interface> {
    ipv4_interfaces()
        .into_iter()
        .filter(|i| i.up && (i.multicast || i.loopback) && !i.addr.is_link_local())
        .filter(|i| include_remote || i.loopback)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_listed_and_local() {
        assert!(ipv4_interfaces()
            .iter()
            .any(|i| i.loopback && i.addr == Ipv4Addr::LOCALHOST));
        assert!(is_local("127.0.0.1".parse().unwrap()));
        assert!(is_local("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_local("203.0.113.9".parse().unwrap()));
    }
}
