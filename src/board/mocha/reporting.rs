//! Bind the requested report to the medium selected by the Mocha port.
use k0::{
    boot::Error,
    config::request::{BootDevice, Handoff},
    formats::k0br::Medium,
    loader::release::report::Report,
};

pub fn for_request(inputs: &Handoff<'_>) -> Result<Report, Error> {
    let profile = inputs
        .verification
        .as_ref()
        .map(|v| v.profile)
        .unwrap_or_default();
    if inputs.boot_result.is_none() {
        return Ok(Report::disabled(profile));
    }
    let medium = match inputs.device {
        BootDevice::Emmc => Medium::Emmc,
        #[cfg(feature = "sd")]
        BootDevice::Sd => Medium::Sd,
    };
    let source = inputs.source.as_ref().ok_or(Error::Tree)?;
    Ok(Report::for_source(profile, medium, source))
}
