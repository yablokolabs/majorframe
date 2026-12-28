//! What the operator sets, in a TOML file. Every line may be left out.

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The machine label whose value says which tenant a machine belongs to.
    pub tenant_label: String,
    /// The machine label that guarantees a machine time, such as `5ms/20ms`.
    pub guarantee_label: String,
    /// The part of the processors, 0 to 1, that guarantees never promise: the host's own work goes before machines.
    pub host_share: f64,
    /// Tenants that are due more or less than the others, who have 100.
    pub weights: BTreeMap<String, u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tenant_label: "tenant".into(),
            guarantee_label: "majorframe.guarantee".into(),
            host_share: 0.1,
            weights: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn read(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        text.parse::<Self>().with_context(|| format!("in {}", path.display()))
    }
}

impl std::str::FromStr for Config {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text)?;
        ensure!((0.0..1.0).contains(&config.host_share), "host_share must be from 0 to under 1");
        for (tenant, weight) in &config.weights {
            // At 1000 to 1 the lighter one still has a turn every two seconds. The kernel takes a scheduler off that
            // leaves a thread waiting for ten.
            ensure!((10..=10_000).contains(weight), "the weight of {tenant:?} must be from 10 to 10000");
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_default_and_a_wrong_one_is_refused() {
        assert_eq!("".parse::<Config>().unwrap().tenant_label, "tenant");
        assert_eq!("[weights]\nacme = 200".parse::<Config>().unwrap().weights["acme"], 200);
        for bad in ["tenant = 'x'", "host_share = 1.0", "[weights]\nacme = 0", "[weights]\nacme = 100000"] {
            assert!(bad.parse::<Config>().is_err(), "{bad}");
        }
    }
}
