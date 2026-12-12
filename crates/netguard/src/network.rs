//! Use the same network boundaries for all anonymous request budgets.

use std::net::IpAddr;

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Network {
    group: IpAddr,
    wide: IpAddr,
}

impl From<IpAddr> for Network {
    fn from(ip: IpAddr) -> Self {
        match ip.to_canonical() {
            IpAddr::V4(ip) => Self {
                group: IpAddr::V4(ip),
                wide: IpAddr::V4((u32::from(ip) & !0xff).into()),
            },
            IpAddr::V6(ip) => Self {
                group: IpAddr::V6((u128::from(ip) & (u128::MAX << 64)).into()),
                wide: IpAddr::V6((u128::from(ip) & (u128::MAX << 80)).into()),
            },
        }
    }
}

impl Network {
    pub fn group(self) -> IpAddr {
        self.group
    }

    pub fn wide(self) -> IpAddr {
        self.wide
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_group_do_not_depend_on_the_address_spelling() {
        let parse = |s: &str| Network::from(s.parse::<IpAddr>().unwrap());
        assert!(parse("::ffff:192.0.2.7") == parse("192.0.2.7"));
        assert_eq!(parse("192.0.2.7").wide().to_string(), "192.0.2.0");
        let ip = parse("2001:db8:ab:cd:ef::1");
        assert_eq!(ip.group().to_string(), "2001:db8:ab:cd::");
        assert_eq!(ip.wide().to_string(), "2001:db8:ab::");
    }
}
