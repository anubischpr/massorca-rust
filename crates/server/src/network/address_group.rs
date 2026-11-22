//! Which addresses the per-address limits count together (decision 0041). Every Tailscale node gets its own address
//! inside one shared /64, so a tailnet address counts alone; a public IPv6 host can use any address of its /64, so the
//! /64 counts as one.

use std::net::{IpAddr, Ipv6Addr};

/// Tailscale's IPv6 node range, `fd7a:115c:a1e0::/48`.
const TAILSCALE_V6_PREFIX: [u16; 3] = [0xfd7a, 0x115c, 0xa1e0];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum AddressGroup {
    /// One IPv4 address, or one IPv4-mapped IPv6 address.
    V4([u8; 4]),
    /// One whole IPv6 address, for addresses inside the Tailscale range.
    V6([u8; 16]),
    /// The /64 of a public IPv6 address.
    V6Prefix([u8; 8]),
}

impl AddressGroup {
    pub(crate) fn of(peer: IpAddr) -> Self {
        match peer {
            IpAddr::V4(ip) => Self::V4(ip.octets()),
            IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
                Some(v4) => Self::V4(v4.octets()),
                None if is_tailscale(&ip) => Self::V6(ip.octets()),
                None => {
                    let mut prefix = [0_u8; 8];
                    prefix.copy_from_slice(&ip.octets()[..8]);
                    Self::V6Prefix(prefix)
                }
            },
        }
    }
}

fn is_tailscale(ip: &Ipv6Addr) -> bool {
    ip.segments()[..3] == TAILSCALE_V6_PREFIX
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn v6(segments: [u16; 8]) -> IpAddr {
        let [a, b, c, d, e, f, g, h] = segments;
        IpAddr::V6(Ipv6Addr::new(a, b, c, d, e, f, g, h))
    }

    #[test]
    fn tailnet_addresses_count_alone_even_inside_one_64() {
        let one = v6([0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 1]);
        let two = v6([0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 2]);
        assert_ne!(AddressGroup::of(one), AddressGroup::of(two));
        assert_eq!(AddressGroup::of(one), AddressGroup::of(one));
    }

    #[test]
    fn public_ipv6_counts_per_64() {
        let one = v6([0x2001, 0xdb8, 0, 1, 0, 0, 0, 1]);
        let same_64 = v6([0x2001, 0xdb8, 0, 1, 0xab, 0, 0, 0x99]);
        let other_64 = v6([0x2001, 0xdb8, 0, 2, 0, 0, 0, 1]);
        assert_eq!(AddressGroup::of(one), AddressGroup::of(same_64));
        assert_ne!(AddressGroup::of(one), AddressGroup::of(other_64));
    }

    #[test]
    fn ipv4_and_mapped_ipv4_are_the_same_address() {
        let v4 = Ipv4Addr::new(100, 64, 0, 10);
        assert_eq!(
            AddressGroup::of(IpAddr::V4(v4)),
            AddressGroup::of(IpAddr::V6(v4.to_ipv6_mapped()))
        );
        assert_ne!(
            AddressGroup::of(IpAddr::V4(v4)),
            AddressGroup::of(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 11)))
        );
    }
}
