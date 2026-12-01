//! The minimum host a package needs (`requires.massorca`), checked before the strict manifest parse.

use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::error::Error;

/// This build's MassOrca version. Every crate of the workspace shares it.
pub fn host_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo guarantees a semver package version")
}

/// The one part of a manifest this check reads. Every other field is left to the strict parse.
#[derive(Deserialize)]
struct Probe {
    requires: Option<ProbeRequires>,
}

#[derive(Deserialize)]
struct ProbeRequires {
    massorca: String,
}

/// Refuses manifest bytes whose `requires.massorca` the `host` does not meet. A manifest without a readable requirement
/// passes here, so the strict parse reports its shape.
pub fn check_min_host(bytes: &[u8], host: &Version) -> Result<(), Error> {
    let Ok(probe) = serde_json::from_slice::<Probe>(bytes) else {
        return Ok(());
    };
    let Some(ProbeRequires { massorca }) = probe.requires else {
        return Ok(());
    };
    let Ok(required) = VersionReq::parse(&massorca) else {
        return Ok(());
    };
    // semver refuses a pre-release such as 0.1.0-dev for >=0.1.0, so match the build's release line.
    let release = Version::new(host.major, host.minor, host.patch);
    if required.matches(&release) {
        return Ok(());
    }
    Err(Error::MinHostNotMet {
        required: massorca,
        host: host.to_string(),
    })
}
