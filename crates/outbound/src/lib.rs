//! The outbound client of the server: one HTTP client for all outbound
//! calls (webhooks, forge APIs, the Cinc Server), with a deny list of
//! addresses, checked addresses and named credentials.
//! See `design/operations#credentials`.

pub mod client;
pub mod credential;
pub mod policy;

use bembel_core::Config;
use bembel_core::config::ConfigError;
use ipnet::IpNet;

pub use client::{Limits, Observer, Outbound, OutboundError, Request, Response, check_url};
pub use credential::Secret;
pub use policy::{Class, Policy};

/// Parses the nets of a list key, for example `outbound.allow_private`.
fn parse_nets(key: &str, list: &[String]) -> Result<Vec<IpNet>, ConfigError> {
    list.iter()
        .map(|text| {
            text.trim()
                .parse::<IpNet>()
                .or_else(|_| text.trim().parse::<std::net::IpAddr>().map(IpNet::from))
                .map(|n| n.trunc())
                .map_err(|_| ConfigError::Invalid {
                    key: key.to_owned(),
                    message: format!("{text:?} is no CIDR range"),
                })
        })
        .collect()
}

/// The policy of the configuration: `outbound.allow_private` and
/// `outbound.deny`.
pub fn policy(config: &Config) -> Result<Policy, ConfigError> {
    Ok(Policy::new(
        parse_nets("outbound.allow_private", &config.outbound.allow_private)?,
        parse_nets("outbound.deny", &config.outbound.deny)?,
    ))
}

/// The client of the configuration. It denies the addresses of
/// `db.host` too.
pub fn from_config(config: &Config) -> Result<Outbound, ConfigError> {
    let database = Some((config.db.host.clone(), config.db.port));
    Ok(Outbound::new(policy(config)?, database))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_lists_are_cidr_ranges() {
        let mut config = Config::default();
        config.outbound.allow_private = vec!["10.20.0.0/16".into(), "fd00::1".into()];
        config.outbound.deny = vec!["10.96.0.0/12".into()];
        let policy = policy(&config).expect("a policy");
        assert!(policy.check("10.20.1.1".parse().unwrap(), &[]).is_ok());
        assert!(policy.check("fd00::1".parse().unwrap(), &[]).is_ok());
        assert!(policy.check("fd00::2".parse().unwrap(), &[]).is_err());
        config.outbound.deny = vec!["ten".into()];
        let error = self::policy(&config).expect_err("a refusal").to_string();
        assert!(error.contains("outbound.deny"), "{error}");
    }
}
