//! Subnets and gateways for a new network, checked before a request so a
//! form can say what is wrong while it is typed. IPv4 and IPv6.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A subnet in CIDR form, such as `172.30.0.0/16`, whose address is its
/// first, as Docker requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subnet {
    address: IpAddr,
    prefix: u8,
}

/// An address as a number, and how many bits its family has.
fn bits(address: IpAddr) -> (u128, u8) {
    match address {
        IpAddr::V4(v4) => (u128::from(u32::from(v4)), 32),
        IpAddr::V6(v6) => (u128::from(v6), 128),
    }
}

fn address(value: u128, ipv6: bool) -> IpAddr {
    if ipv6 {
        IpAddr::V6(Ipv6Addr::from(value))
    } else {
        // An IPv4 value never has more than 32 bits.
        IpAddr::V4(Ipv4Addr::from(value as u32))
    }
}

/// The bits below a prefix of `prefix` in a family of `width` bits.
fn host_mask(prefix: u8, width: u8) -> u128 {
    match width - prefix {
        128 => u128::MAX,
        host => (1u128 << host) - 1,
    }
}

impl Subnet {
    /// Read `text`, or say why it is not a subnet Docker would take.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let Some((address, prefix)) = text.split_once('/') else {
            return Err(match text.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => format!("Add the subnet's size, such as {text}/24."),
                Ok(IpAddr::V6(_)) => format!("Add the subnet's size, such as {text}/64."),
                Err(_) => "Write a subnet such as 172.30.0.0/16.".to_owned(),
            });
        };
        let address: IpAddr = address
            .parse()
            .map_err(|_| format!("“{address}” isn't an IP address."))?;
        let (value, width) = bits(address);
        let prefix = prefix
            .parse::<u8>()
            .ok()
            .filter(|prefix| *prefix <= width)
            .ok_or_else(|| format!("The size after the / must be from 0 to {width}."))?;
        let first = value & !host_mask(prefix, width);
        if first != value {
            let first = self::address(first, address.is_ipv6());
            return Err(format!(
                "Use {first}/{prefix}: a subnet is written with its first address."
            ));
        }
        Ok(Self { address, prefix })
    }

    pub fn is_ipv6(&self) -> bool {
        self.address.is_ipv6()
    }

    fn range(&self) -> (u128, u128) {
        let (value, width) = bits(self.address);
        (value, value | host_mask(self.prefix, width))
    }

    pub fn contains(&self, address: IpAddr) -> bool {
        let (first, last) = self.range();
        let (value, _) = bits(address);
        address.is_ipv6() == self.is_ipv6() && (first..=last).contains(&value)
    }

    /// Whether the two share any address.
    pub fn overlaps(&self, other: &Subnet) -> bool {
        let (first, last) = self.range();
        let (other_first, other_last) = other.range();
        self.is_ipv6() == other.is_ipv6() && first <= other_last && other_first <= last
    }

    /// Why `gateway` cannot be this subnet's gateway, if it cannot.
    pub fn gateway_problem(&self, gateway: IpAddr) -> Option<String> {
        if !self.contains(gateway) {
            return Some(format!("The gateway must be inside {self}."));
        }
        let (first, last) = self.range();
        let (value, _) = bits(gateway);
        let suggestion = address(first + 1, self.is_ipv6());
        // Docker refuses both ends of an IPv4 subnet ("address already in
        // use"), except in /31 and /32, which have no broadcast address.
        if !self.is_ipv6() && self.prefix < 31 {
            if value == first {
                return Some(format!(
                    "That is the subnet's own address. Use one inside it, such as {suggestion}."
                ));
            }
            if value == last {
                return Some(format!(
                    "That is the subnet's broadcast address. Use one inside it, such as \
                     {suggestion}."
                ));
            }
        }
        None
    }
}

impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

/// Read a gateway typed for `subnet`, or say why it will not do.
pub fn parse_gateway(text: &str, subnet: Option<&Subnet>) -> Result<IpAddr, String> {
    let text = text.trim();
    let gateway: IpAddr = text
        .parse()
        .map_err(|_| format!("“{text}” isn't an IP address."))?;
    let Some(subnet) = subnet else {
        return Err("A gateway needs a subnet to be in.".to_owned());
    };
    match subnet.gateway_problem(gateway) {
        Some(problem) => Err(problem),
        None => Ok(gateway),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subnet(text: &str) -> Subnet {
        Subnet::parse(text).expect(text)
    }

    #[test]
    fn reads_subnets() {
        assert_eq!(subnet("172.30.0.0/16").to_string(), "172.30.0.0/16");
        assert_eq!(subnet(" fd00:aa::/64 ").to_string(), "fd00:aa::/64");
        assert!(subnet("fd00:aa::/64").is_ipv6());
        assert_eq!(subnet("0.0.0.0/0").to_string(), "0.0.0.0/0");
        assert!(Subnet::parse("10.0.0.0/0").is_err());
    }

    #[test]
    fn says_why_a_subnet_is_refused() {
        let problem = |text| Subnet::parse(text).unwrap_err();
        assert_eq!(
            problem("10.1.0.0"),
            "Add the subnet's size, such as 10.1.0.0/24."
        );
        assert_eq!(
            problem("fd00::"),
            "Add the subnet's size, such as fd00::/64."
        );
        assert_eq!(problem("abc"), "Write a subnet such as 172.30.0.0/16.");
        assert_eq!(problem("10.1.0/16"), "“10.1.0” isn't an IP address.");
        assert_eq!(
            problem("10.1.0.0/33"),
            "The size after the / must be from 0 to 32."
        );
        assert_eq!(
            problem("fd00::/129"),
            "The size after the / must be from 0 to 128."
        );
        assert_eq!(
            problem("10.250.0.5/24"),
            "Use 10.250.0.0/24: a subnet is written with its first address."
        );
        assert!(problem("fd00:aa::1/64").starts_with("Use fd00:aa::/64"));
    }

    #[test]
    fn finds_overlaps() {
        let wide = subnet("10.250.0.0/24");
        assert!(wide.overlaps(&subnet("10.250.0.0/25")));
        assert!(wide.overlaps(&subnet("10.0.0.0/8")));
        assert!(!wide.overlaps(&subnet("10.250.1.0/24")));
        assert!(!wide.overlaps(&subnet("fd00::/8")));
        assert!(subnet("0.0.0.0/0").overlaps(&wide));
    }

    #[test]
    fn checks_gateways() {
        let net = subnet("10.250.0.0/24");
        let gateway = |text| parse_gateway(text, Some(&net));
        assert_eq!(gateway("10.250.0.1"), Ok("10.250.0.1".parse().unwrap()));
        assert_eq!(
            gateway("10.250.1.1").unwrap_err(),
            "The gateway must be inside 10.250.0.0/24."
        );
        assert!(gateway("10.250.0.0").unwrap_err().contains("own address"));
        assert!(gateway("10.250.0.255").unwrap_err().contains("broadcast"));
        assert!(gateway("fd00::1").unwrap_err().contains("inside"));
        assert_eq!(gateway("nope").unwrap_err(), "“nope” isn't an IP address.");
        assert_eq!(
            parse_gateway("10.250.0.1", None).unwrap_err(),
            "A gateway needs a subnet to be in."
        );
        let v6 = subnet("fd00:aa::/64");
        assert!(parse_gateway("fd00:aa::", Some(&v6)).is_ok());
        assert!(
            subnet("10.253.0.0/31")
                .gateway_problem("10.253.0.0".parse().unwrap())
                .is_none()
        );
    }
}
