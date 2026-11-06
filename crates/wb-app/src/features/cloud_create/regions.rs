//! Providers and the regions each accepts. No clickhousectl command lists them (a candidate chctl
//! gap), so these are the values clickhousectl's `--region` accepts at 0.5.x (the Cloud API
//! library's `ServicePostRequestRegion`). The Region field still takes free text: chctl checks it.

/// A Cloud provider (`--provider`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Aws,
    Gcp,
    Azure,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Aws, Provider::Gcp, Provider::Azure];

    /// The flag value, and what the Select shows.
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Aws => "aws",
            Provider::Gcp => "gcp",
            Provider::Azure => "azure",
        }
    }

    pub fn parse(s: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// The regions the provider accepts.
    pub fn regions(self) -> &'static [&'static str] {
        match self {
            Provider::Aws => AWS,
            Provider::Gcp => GCP,
            Provider::Azure => AZURE,
        }
    }

    /// The region the form starts on for this provider.
    pub fn default_region(self) -> &'static str {
        match self {
            Provider::Aws => DEFAULT_REGION,
            Provider::Gcp => "us-central1",
            Provider::Azure => "eastus",
        }
    }
}

/// chctl's `--region` default (with `--provider aws`, its default too).
pub const DEFAULT_REGION: &str = "us-east-1";

pub const AWS: &[&str] = &[
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-south-1",
    "ap-southeast-1",
    "ap-southeast-2",
    "ca-central-1",
    "eu-central-1",
    "eu-west-1",
    "eu-west-2",
    "il-central-1",
    "us-east-1",
    "us-east-2",
    "us-west-2",
];

pub const GCP: &[&str] = &[
    "us-east1",
    "us-central1",
    "europe-west2",
    "europe-west4",
    "asia-southeast1",
    "asia-northeast1",
];

pub const AZURE: &[&str] = &[
    "eastus",
    "eastus2",
    "westus3",
    "germanywestcentral",
    "centralus",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_lists_its_default_and_parses_back() {
        for p in Provider::ALL {
            assert!(p.regions().contains(&p.default_region()), "{p:?}");
            assert_eq!(Provider::parse(p.as_str()), Some(p));
        }
        assert_eq!(Provider::parse("oracle"), None);
        assert_eq!(AWS.len() + GCP.len() + AZURE.len(), 24);
    }
}
