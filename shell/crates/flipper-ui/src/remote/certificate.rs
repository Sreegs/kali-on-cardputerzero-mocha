//! A system certificate takes precedence over the CZ's optional self-signed one.
//! A single private PEM lets us replace the key and certificate in one rename.
use super::{tls, AuthConfig};
use crate::xdg;
use std::{
    fs::{self, OpenOptions},
    io,
    net::IpAddr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const HTTPS_PREF: &str = "czctl/web_kvm_https";
const MANAGED: &str = "/etc/czctl/web-kvm";
const OPENSSL: &str = "/usr/bin/openssl";

#[derive(Debug, Eq, PartialEq)]
pub enum Certificate {
    Off,
    /// A local certificate is retained while HTTP is explicitly selected.
    Saved,
    Managed,
    Local,
}

fn local_path() -> PathBuf {
    crate::xdg::state_dir().join("czctl/web-kvm.pem")
}

// Broken symlinks and permission errors must not select plaintext.
fn present(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

impl Certificate {
    pub fn current() -> Self {
        Self::select(Path::new(MANAGED), &local_path(), &xdg::config_dir())
    }

    fn select(managed: &Path, local: &Path, config: &Path) -> Self {
        if present(managed) {
            Self::Managed
        } else if !present(local) {
            Self::Off
        } else if fs::read_to_string(config.join(HTTPS_PREF)).is_ok_and(|v| v.trim() == "off") {
            Self::Saved
        } else {
            // Existing devices and unreadable preferences retain HTTPS.
            Self::Local
        }
    }

    pub fn configure(&self, mut auth: AuthConfig) -> io::Result<AuthConfig> {
        match self {
            Self::Managed => return auth.with_tls(Path::new(MANAGED)),
            Self::Local => {
                let pem = local_path();
                auth.tls = Some(tls::config(&pem, &pem)?);
            }
            Self::Off | Self::Saved => {}
        }
        Ok(auth)
    }

    /// Fingerprint of the leaf, in the order shown in browser certificate viewers.
    pub fn fingerprint(&self) -> io::Result<String> {
        match self {
            Self::Managed => fingerprint(&Path::new(MANAGED).join("fullchain.pem")),
            Self::Local | Self::Saved => fingerprint(&local_path()),
            Self::Off => Err(io::ErrorKind::NotFound.into()),
        }
    }

    pub fn set_enabled(enabled: bool) -> io::Result<Option<String>> {
        Self::switch(Path::new(MANAGED), &local_path(), &xdg::config_dir(), enabled)
    }

    // Recheck the policy at confirmation. Only an explicit disable may select HTTP.
    fn switch(
        managed: &Path,
        pem: &Path,
        config: &Path,
        enabled: bool,
    ) -> io::Result<Option<String>> {
        match (Self::select(managed, pem, config), enabled) {
            (Self::Local, false) => {
                xdg::atomic_write_file(&config.join(HTTPS_PREF), b"off\n", 0o600)?;
                Ok(None)
            }
            (Self::Saved, true) => {
                tls::config(pem, pem)?;
                let hash = fingerprint(pem)?;
                xdg::atomic_write_file(&config.join(HTTPS_PREF), b"on\n", 0o600)?;
                Ok(Some(hash))
            }
            (Self::Off, true) => {
                xdg::atomic_write_file(&config.join(HTTPS_PREF), b"on\n", 0o600)?;
                generate(pem, &subject_names(), false).map(Some)
            }
            _ => Err(io::Error::other("Web KVM certificate changed or is managed")),
        }
    }

    pub fn regenerate() -> io::Result<String> {
        if !matches!(Self::current(), Self::Local | Self::Saved) {
            return Err(io::Error::other("No local Web KVM certificate"));
        }
        generate(&local_path(), &subject_names(), true)
    }
}

fn subject_names() -> String {
    let mut names = vec!["IP:10.55.0.1".to_string()];
    for address in crate::status::ipv4_by_interface()
        .into_values()
        .flatten()
        .chain(crate::status::ipv6_list().into_iter().map(|(_, ip)| ip))
    {
        if let Ok(ip) = address.parse::<IpAddr>() {
            if !ip.is_loopback() && !ip.is_unspecified() {
                names.push(format!("IP:{ip}"));
            }
        }
    }
    if let Ok(host) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let host = host.trim();
        if !host.is_empty()
            && host.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            names.push(format!("DNS:{host}"));
            if !host.contains('.') {
                names.push(format!("DNS:{host}.local"));
            }
        }
    }
    names.sort();
    names.dedup();
    format!("subjectAltName={}", names.join(","))
}

fn generate(pem: &Path, names: &str, replace: bool) -> io::Result<String> {
    let parent = pem.parent().unwrap();
    fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    let tmp = parent.join(format!(".kvm-{}", super::random_hex_token()?));
    let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| {
        let status = Command::new(OPENSSL)
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-noenc",
                "-days",
                "365",
                "-batch",
                "-subj",
                "/CN=CardputerZero",
                "-addext",
                names,
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-addext",
                "keyUsage=critical,digitalSignature",
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-keyout",
                "-",
                "-out",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other("OpenSSL certificate generation failed"));
        }
        file.sync_all()?;
        tls::config(&tmp, &tmp)?;
        let hash = fingerprint(&tmp)?;
        if replace {
            fs::rename(&tmp, pem)?;
        } else {
            // Never overwrite a certificate that appeared since the initial check.
            fs::hard_link(&tmp, pem)?;
        }
        Ok(hash)
    })();
    let _ = fs::remove_file(&tmp);
    result
}

fn fingerprint(pem: &Path) -> io::Result<String> {
    let out = Command::new(OPENSSL)
        .args(["x509", "-noout", "-fingerprint", "-sha256", "-in"])
        .arg(pem)
        .stdin(Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if let Some((_, hash)) = text.trim().split_once('=') {
        if out.status.success()
            && hash.len() == 95
            && hash.split(':').all(|b| b.len() == 2 && b.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Ok(hash.to_ascii_uppercase());
        }
    }
    Err(io::Error::other("Cannot read Web KVM fingerprint"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn disabling_https_keeps_the_key_and_managed_policy_wins() {
        let dir = std::env::temp_dir().join(super::super::random_hex_token().unwrap());
        let pem = dir.join("web-kvm.pem");
        let system = dir.join("managed");
        let switch = |on| Certificate::switch(&system, &pem, &dir, on);
        let selected = || Certificate::select(&system, &pem, &dir);
        let first = switch(true).unwrap().unwrap();
        let original = fs::read(&pem).unwrap();
        assert_eq!(selected(), Certificate::Local);
        assert_eq!(switch(false).unwrap(), None);
        assert_eq!(selected(), Certificate::Saved);
        assert!(fs::read(&pem).unwrap() == original);
        assert_eq!(switch(true).unwrap().unwrap(), first);
        assert!(fs::read(&pem).unwrap() == original);
        assert_eq!(selected(), Certificate::Local);
        switch(false).unwrap();
        fs::create_dir(&system).unwrap();
        assert_eq!(selected(), Certificate::Managed);
        assert!(switch(false).is_err() && switch(true).is_err());
        fs::remove_dir(&system).unwrap();
        fs::write(&pem, "broken").unwrap();
        assert!(switch(true).is_err());
        assert_eq!(selected(), Certificate::Saved);
        fs::write(dir.join(HTTPS_PREF), "invalid").unwrap();
        assert_eq!(selected(), Certificate::Local);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_certificate_is_private_stable_and_replaced_only_on_success() {
        let dir = std::env::temp_dir().join(super::super::random_hex_token().unwrap());
        let pem = dir.join("web-kvm.pem");
        let system = dir.join("managed");
        let selected = || Certificate::select(&system, &pem, &dir);
        assert_eq!(selected(), Certificate::Off);
        let names = subject_names();
        assert!(names.contains("IP:10.55.0.1"));
        let first = generate(&pem, &names, false).unwrap();
        assert_eq!(fs::metadata(&pem).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(selected(), Certificate::Local);
        assert!(generate(&pem, &names, false).is_err());
        assert!(generate(&pem, "invalid", true).is_err());
        assert_eq!(fingerprint(&pem).unwrap(), first);
        let next = generate(&pem, &names, true).unwrap();
        assert_ne!(next, first);
        assert_eq!(fingerprint(&pem).unwrap(), next);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        std::os::unix::fs::symlink("missing", &system).unwrap();
        assert_eq!(selected(), Certificate::Managed);
        fs::remove_dir_all(dir).unwrap();
    }
}
