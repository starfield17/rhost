//! Cache observation precedes explicitly bounded preparation attempts.
use super::{
    Helper,
    artifact::{self, Binary},
    sources,
    target::Preparation,
};
use crate::remote::Error;
use std::time::Duration;
pub(super) fn recoverable(error: &Error) -> bool {
    matches!(
        error.code,
        "HELPER_PREPARATION_FAILED" | "HELPER_INCOMPATIBLE"
    )
}
impl Helper<'_> {
    pub fn probe(&self) -> Result<serde_json::Value, Error> {
        self.initialize()?;
        if self.fixed() {
            return self.probe_fixed();
        }
        match self.probe_current() {
            Ok(value) => Ok(value),
            Err(error) if self.automatic() && recoverable(&error) => {
                if let Some(value) = self.probe_release()? {
                    return Ok(value);
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
    fn preparation_step(&self, command: &str, input: &[u8], marker: &str) -> Result<(), Error> {
        let (run, stdout, stderr) =
            self.transport(command, input, Duration::from_secs(90), 65536)?;
        if run.cancelled {
            return Err(Error::new(
                "REMOTE_COMMAND_CANCELLED",
                "helper preparation observation cancelled",
            ));
        }
        if run.exit == Some(255)
            && !stdout
                .split(|b| *b == b'\n')
                .any(|s| s == marker.as_bytes())
        {
            let detail = String::from_utf8_lossy(&stderr)
                .trim()
                .chars()
                .take(4096)
                .collect::<String>();
            let message = if detail.is_empty() {
                "helper preparation did not return evidence; the requested operation was not submitted"
                    .to_string()
            } else {
                format!(
                    "helper preparation did not return evidence; the requested operation was not submitted: {detail}"
                )
            };
            return Err(Error::new("REMOTE_EXECUTION_UNKNOWN", message));
        }
        if run.exit != Some(0)
            || !stdout
                .split(|b| *b == b'\n')
                .any(|s| s == marker.as_bytes())
        {
            return Err(Error::new(
                "HELPER_PREPARATION_FAILED",
                format!(
                    "helper preparation failed: {}",
                    String::from_utf8_lossy(&stderr)
                        .chars()
                        .take(4096)
                        .collect::<String>()
                ),
            ));
        }
        Ok(())
    }
    fn upload(&self, binary: &Binary, marker: &str, target: &str) -> Result<(), Error> {
        let script = sources::binary_script(&self.cache_path(), marker, &binary.sha256, target);
        self.preparation_step(
            &format!("sh -c {}", crate::shell::quote(&script)),
            &binary.bytes,
            marker,
        )
    }
    pub fn install(&self) -> Result<serde_json::Value, Error> {
        self.initialize()?;
        if !self.fixed() && std::env::var_os("RHOST_NO_UPLOAD").is_some() {
            return Err(Error::new(
                "HELPER_PREPARATION_FAILED",
                "helper upload is disabled; only matching cache reuse is allowed",
            ));
        }
        let marker = format!(
            "RHOST_PREPARED_{}",
            crate::random::hex(16).map_err(|e| Error::new("INTERNAL", e.to_string()))?
        );
        let target = self
            .target
            .get()
            .ok_or_else(|| Error::new("INTERNAL", "target missing"))?;
        let abi = target.abi();
        match self
            .preparation
            .borrow()
            .as_ref()
            .ok_or_else(|| Error::new("INTERNAL", "preparation selection missing"))?
        {
            Preparation::Fixed(_) => return self.probe_fixed(),
            Preparation::Supplied(binary) => self.upload(binary, &marker, &abi)?,
            Preparation::Local(configuration) => {
                let binary = configuration.compile(self.cancelled)?;
                self.upload(&binary, &marker, &abi)?;
            }
            Preparation::Automatic => {
                self.select_profile("native-c99-o2-v1")?;
                let source = if std::env::var_os("RHOST_NO_SOURCE_BUILD").is_some() {
                    Err(Error::new(
                        "HELPER_PREPARATION_FAILED",
                        "source builds are disabled",
                    ))
                } else {
                    self.preparation_step(
                        "sh -s",
                        sources::script(&self.cache_path(), &marker, &abi).as_bytes(),
                        &marker,
                    )
                };
                if let Err(error) = source {
                    if error.code != "HELPER_PREPARATION_FAILED" {
                        return Err(error);
                    }
                    if !artifact::supported(target) {
                        return Err(error);
                    }
                    let binary = artifact::fetch(target, self.cancelled)?;
                    self.select_profile(&format!("{}{}", artifact::PROFILE_PREFIX, binary.sha256))?;
                    self.upload(&binary, &marker, &abi)?;
                }
            }
        }
        self.probe_current()
    }
    pub fn ensure(&self) -> Result<serde_json::Value, Error> {
        match self.probe() {
            Ok(value) => Ok(value),
            Err(error) if !self.fixed() && recoverable(&error) => self.install(),
            Err(error) => Err(error),
        }
    }
}
