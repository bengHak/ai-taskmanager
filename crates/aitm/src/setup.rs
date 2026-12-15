//! Chrome Native Messaging host inspection, registration, and removal.
use crate::locale::{CoreMsg, Locale, core_tr_for};
use anyhow::{Context, Result, ensure};
#[cfg(not(windows))]
use directories::BaseDirs;
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const CHROME_HOST: &str = "org.aitm.bridge";
#[cfg(windows)]
const CHROME_REGISTRY_KEY: &str = r"Software\Google\Chrome\NativeMessagingHosts\org.aitm.bridge";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeHostError {
    ManifestUnreadable,
    ManifestInvalidJson,
    WrongNativeHost,
    EmptyBridgePath,
    ManifestPathUnavailable,
    WindowsRegistryExecFailed,
    WindowsRegistryFailed,
    InvalidExtensionId,
    BinaryNotFound,
    InvalidBinaryPath,
}

impl ChromeHostError {
    pub const fn core_msg(self) -> CoreMsg {
        match self {
            Self::ManifestUnreadable => CoreMsg::SetupChromeManifestUnreadable,
            Self::ManifestInvalidJson => CoreMsg::SetupChromeManifestInvalidJson,
            Self::WrongNativeHost => CoreMsg::SetupChromeWrongNativeHost,
            Self::EmptyBridgePath => CoreMsg::SetupChromeEmptyBridgePath,
            Self::ManifestPathUnavailable => CoreMsg::SetupChromeManifestPathUnavailable,
            Self::WindowsRegistryExecFailed => CoreMsg::SetupChromeWindowsRegistryExecFailed,
            Self::WindowsRegistryFailed => CoreMsg::SetupChromeWindowsRegistryFailed,
            Self::InvalidExtensionId => CoreMsg::SetupChromeInvalidExtensionId,
            Self::BinaryNotFound => CoreMsg::SetupChromeBinaryNotFound,
            Self::InvalidBinaryPath => CoreMsg::SetupChromeInvalidBinaryPath,
        }
    }

    pub fn message_for(self, loc: Locale) -> &'static str {
        core_tr_for(loc, self.core_msg())
    }
}

impl std::fmt::Display for ChromeHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message_for(Locale::En))
    }
}

impl std::error::Error for ChromeHostError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromeHostStatus {
    NotRegistered,
    Registered {
        extension_id: Option<String>,
        binary_path: PathBuf,
        binary_status: ChromeHostBinaryStatus,
    },
    InvalidTransport {
        extension_id: Option<String>,
    },
    Invalid(ChromeHostError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeHostBinaryStatus {
    Missing,
    NotExecutable,
    Ready,
}

impl ChromeHostBinaryStatus {
    pub(crate) fn from_metadata(metadata: &fs::Metadata) -> Self {
        if !metadata.is_file() {
            return Self::Missing;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Self::NotExecutable;
            }
        }
        Self::Ready
    }
}

impl ChromeHostStatus {
    pub fn is_ready(&self) -> bool {
        matches!(
            self,
            Self::Registered {
                binary_status: ChromeHostBinaryStatus::Ready,
                ..
            }
        )
    }

    pub fn extension_id(&self) -> Option<&str> {
        match self {
            Self::Registered { extension_id, .. } | Self::InvalidTransport { extension_id } => {
                extension_id.as_deref()
            }
            _ => None,
        }
    }
}

pub fn valid_chrome_extension_id(id: &str) -> bool {
    let id = id.trim();
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

pub fn chrome_manifest_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Some(
            BaseDirs::new()?
                .home_dir()
                .join("Library/Application Support/Google/Chrome/NativeMessagingHosts")
                .join(format!("{CHROME_HOST}.json")),
        )
    }
    #[cfg(windows)]
    {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("AITM")
                .join("NativeMessagingHosts")
                .join(format!("{CHROME_HOST}.json")),
        )
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Some(
            BaseDirs::new()?
                .home_dir()
                .join(".config/google-chrome/NativeMessagingHosts")
                .join(format!("{CHROME_HOST}.json")),
        )
    }
}

#[cfg(target_os = "macos")]
fn mac_host_binary_path() -> Option<PathBuf> {
    Some(
        BaseDirs::new()?
            .home_dir()
            .join("Library/Application Support/AITM/NativeMessagingHosts/aitm"),
    )
}

#[cfg(target_os = "macos")]
pub fn refresh_staged_chrome_host(binary: &Path) -> Result<()> {
    let ChromeHostStatus::Registered { binary_path, .. } = chrome_host_status() else {
        return Ok(());
    };
    if mac_host_binary_path().as_ref() == Some(&binary_path) {
        atomic_copy(binary, &binary_path)?;
    }
    Ok(())
}

pub fn chrome_host_status() -> ChromeHostStatus {
    let Some(path) = chrome_manifest_path() else {
        return ChromeHostStatus::NotRegistered;
    };
    chrome_host_status_at(&path)
}

pub fn chrome_host_status_at(manifest: &Path) -> ChromeHostStatus {
    if !manifest.is_file() {
        return ChromeHostStatus::NotRegistered;
    }
    let Ok(raw) = fs::read_to_string(manifest) else {
        return ChromeHostStatus::Invalid(ChromeHostError::ManifestUnreadable);
    };
    chrome_host_status_from_manifest(&raw)
}

pub(crate) fn chrome_host_status_from_manifest(raw: &str) -> ChromeHostStatus {
    let Ok(data) = serde_json::from_str::<Value>(raw) else {
        return ChromeHostStatus::Invalid(ChromeHostError::ManifestInvalidJson);
    };
    if data.get("name").and_then(Value::as_str) != Some(CHROME_HOST) {
        return ChromeHostStatus::Invalid(ChromeHostError::WrongNativeHost);
    }
    let Some(path_str) = data.get("path").and_then(Value::as_str) else {
        return ChromeHostStatus::Invalid(ChromeHostError::EmptyBridgePath);
    };
    let extension_id = data
        .get("allowed_origins")
        .and_then(Value::as_array)
        .and_then(|origins| {
            origins.iter().find_map(|origin| {
                let id = origin
                    .as_str()?
                    .strip_prefix("chrome-extension://")?
                    .strip_suffix('/')?;
                valid_chrome_extension_id(id).then(|| id.to_owned())
            })
        });
    if data.get("type").and_then(Value::as_str) != Some("stdio") {
        return ChromeHostStatus::InvalidTransport { extension_id };
    }
    let binary_path = PathBuf::from(path_str);
    let binary_status = fs::metadata(&binary_path).as_ref().map_or(
        ChromeHostBinaryStatus::Missing,
        ChromeHostBinaryStatus::from_metadata,
    );
    ChromeHostStatus::Registered {
        extension_id,
        binary_path,
        binary_status,
    }
}

pub fn register_chrome_host(binary: &Path, extension_id: &str) -> Result<PathBuf> {
    let manifest = chrome_manifest_path().ok_or(ChromeHostError::ManifestPathUnavailable)?;
    #[cfg(target_os = "macos")]
    let stage = mac_host_binary_path();
    #[cfg(not(target_os = "macos"))]
    let stage: Option<PathBuf> = None;

    let path = register_chrome_host_at(binary, extension_id, &manifest, stage.as_deref())?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("reg.exe")
            .args([
                "add",
                &format!(r"HKCU\{CHROME_REGISTRY_KEY}"),
                "/ve",
                "/t",
                "REG_SZ",
                "/d",
                &path.to_string_lossy(),
                "/f",
            ])
            .creation_flags(0x08000000)
            .status()
            .map_err(|e| {
                anyhow::Error::new(e).context(ChromeHostError::WindowsRegistryExecFailed)
            })?;
        if !status.success() {
            return Err(ChromeHostError::WindowsRegistryFailed.into());
        }
    }

    Ok(path)
}

pub fn unregister_chrome_host() -> Result<()> {
    let manifest =
        chrome_manifest_path().context("Could not locate the Chrome native host manifest")?;
    ensure!(
        manifest.is_absolute(),
        "Expected an absolute Chrome native host manifest path"
    );
    #[cfg(target_os = "macos")]
    let staged_binary =
        Some(mac_host_binary_path().context("Could not locate the staged Chrome bridge")?);
    #[cfg(not(target_os = "macos"))]
    let staged_binary: Option<PathBuf> = None;
    let manifest_present = regular_file_present(&manifest)?;
    if manifest_present {
        let data: Value = serde_json::from_slice(
            &fs::read(&manifest)
                .with_context(|| format!("Could not read {}", manifest.display()))?,
        )
        .with_context(|| format!("Invalid native host manifest at {}", manifest.display()))?;
        ensure!(
            data.get("name").and_then(Value::as_str) == Some(CHROME_HOST),
            "Unexpected native host in {}",
            manifest.display()
        );
        if let Some(binary) = &staged_binary {
            ensure!(
                data.get("path").and_then(Value::as_str).map(Path::new) == Some(binary.as_path()),
                "Native host manifest at {} uses a different bridge",
                manifest.display()
            );
        }
    }

    #[cfg(windows)]
    unregister_windows_chrome_key(&manifest)?;
    if let Some(binary) = &staged_binary
        && regular_file_present(binary)?
    {
        remove_file_if_present(binary)?;
    }
    // Keep the manifest until the platform registration or staged bridge has been removed.
    if manifest_present {
        remove_file_if_present(&manifest)?;
    }
    Ok(())
}

fn regular_file_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "Expected a regular file at {}",
                path.display()
            );
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("Could not inspect {}", path.display())),
    }
}

fn remove_file_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("Could not remove {}", path.display())),
    }
}

#[cfg(windows)]
fn unregister_windows_chrome_key(manifest: &Path) -> Result<()> {
    use std::ffi::OsString;
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, REG_SZ},
        types::FromRegValue,
    };

    let current_user = RegKey::predef(HKEY_CURRENT_USER);
    let key = match current_user.open_subkey(CHROME_REGISTRY_KEY) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).context("Could not open the current user's Chrome native host key");
        }
    };
    let value = key
        .get_raw_value("")
        .context("Could not read the Chrome native host key's default value")?;
    ensure!(
        value.vtype == REG_SZ,
        "Expected a manifest path (REG_SZ) in the Chrome native host key"
    );
    let registered = PathBuf::from(OsString::from_reg_value(&value)?);
    ensure!(
        registered.is_absolute() && same_windows_manifest(&registered, manifest)?,
        "Registered Chrome native host uses a different manifest: {}",
        registered.display()
    );
    let info = key
        .query_info()
        .context("Could not inspect the Chrome native host key")?;
    ensure!(
        info.values == 1 && info.sub_keys == 0,
        "Chrome native host key contains unexpected values or subkeys"
    );
    match current_user.delete_subkey(CHROME_REGISTRY_KEY) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("Could not remove the current user's Chrome native host key"),
    }
}

#[cfg(windows)]
fn same_windows_manifest(registered: &Path, managed: &Path) -> Result<bool> {
    if registered == managed {
        return Ok(true);
    }
    // Account for equivalent spellings (including a different drive-letter case)
    // while refusing an unresolvable alternate path.
    let canonical = |path: &Path| match dunce::canonicalize(path) {
        Ok(path) => Ok(Some(path)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Could not resolve {}", path.display())),
    };
    let Some(registered) = canonical(registered)? else {
        return Ok(false);
    };
    Ok(canonical(managed)?.as_ref() == Some(&registered))
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("invalid target directory")?;
    fs::create_dir_all(parent)?;
    let stage = parent.join(format!(".aitm-stage-{}", uuid::Uuid::new_v4()));
    let write_res = fs::write(&stage, bytes);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&stage);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&stage, path) {
        let _ = fs::remove_file(&stage);
        return Err(err.into());
    }
    Ok(())
}

fn atomic_copy(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("invalid host binary directory")?;
    fs::create_dir_all(parent)?;
    let stage = parent.join(format!(".aitm-bin-{}", uuid::Uuid::new_v4()));
    let copy_res = fs::copy(src, &stage);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&stage);
        return Err(err.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&stage, fs::Permissions::from_mode(0o755));
    }
    if let Err(err) = fs::rename(&stage, dst) {
        let _ = fs::remove_file(&stage);
        return Err(err.into());
    }
    Ok(())
}

pub fn register_chrome_host_at(
    binary: &Path,
    extension_id: &str,
    manifest: &Path,
    stage_binary_to: Option<&Path>,
) -> Result<PathBuf> {
    let id = extension_id.trim();
    if !valid_chrome_extension_id(id) {
        return Err(ChromeHostError::InvalidExtensionId.into());
    }
    // Chrome can launch the Windows host through cmd.exe, which expects a
    // conventional path when the executable fits in the Win32 path format.
    #[cfg(windows)]
    let canonicalize = dunce::canonicalize;
    #[cfg(not(windows))]
    let canonicalize = fs::canonicalize;
    let source_bin = canonicalize(binary)
        .map_err(|e| anyhow::Error::new(e).context(ChromeHostError::BinaryNotFound))?;
    if !source_bin.is_file() {
        return Err(ChromeHostError::InvalidBinaryPath.into());
    }

    let effective_bin = if let Some(dest) = stage_binary_to {
        atomic_copy(&source_bin, dest)?;
        dest.to_path_buf()
    } else {
        source_bin
    };

    let payload = json!({
        "name": CHROME_HOST,
        "description": "AITM local event bridge",
        "path": effective_bin.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{id}/")],
    });
    let mut text = serde_json::to_string_pretty(&payload)?;
    text.push('\n');
    atomic_write(manifest, text.as_bytes())?;
    Ok(manifest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_extension_ids() {
        assert!(valid_chrome_extension_id(&"a".repeat(32)));
        assert!(valid_chrome_extension_id(
            "abcdefghijklmnopabcdefghijklmnop"
        ));
        assert!(!valid_chrome_extension_id("invalid"));
        assert!(!valid_chrome_extension_id(&"q".repeat(32)));
        assert!(!valid_chrome_extension_id(&"a".repeat(31)));
    }

    #[test]
    fn registers_and_inspects_chrome_native_host_manifest() {
        let dir = std::env::temp_dir().join(format!("aitm-setup-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src_bin = dir.join("aitm-src");
        fs::write(&src_bin, b"#!/bin/sh\n").unwrap();
        let staged_bin = dir.join("staged/aitm");
        let manifest = dir.join("NativeMessagingHosts/org.aitm.bridge.json");

        assert_eq!(
            chrome_host_status_at(&manifest),
            ChromeHostStatus::NotRegistered
        );

        let id = "abcdefghijklmnopabcdefghijklmnop";
        register_chrome_host_at(&src_bin, id, &manifest, Some(&staged_bin)).unwrap();

        let status = chrome_host_status_at(&manifest);
        assert!(status.is_ready());
        assert_eq!(status.extension_id(), Some(id));
        assert!(staged_bin.is_file());

        let healthy: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        for transport in [Some(json!("invalid-transport")), None, Some(json!(false))] {
            let mut data = healthy.clone();
            if let Some(transport) = transport {
                data["type"] = transport;
            } else {
                data.as_object_mut().unwrap().remove("type").unwrap();
            }
            fs::write(&manifest, data.to_string()).unwrap();
            let invalid = chrome_host_status_at(&manifest);
            assert_eq!(
                invalid,
                ChromeHostStatus::InvalidTransport {
                    extension_id: Some(id.to_owned()),
                }
            );
            assert!(!invalid.is_ready());
            register_chrome_host_at(
                &src_bin,
                invalid.extension_id().unwrap(),
                &manifest,
                Some(&staged_bin),
            )
            .unwrap();
            assert_eq!(chrome_host_status_at(&manifest), status);
        }

        let mut data = healthy.clone();
        data["type"] = json!("invalid-transport");
        data["allowed_origins"] = json!(["chrome-extension://invalid/"]);
        assert_eq!(
            chrome_host_status_from_manifest(&data.to_string()),
            ChromeHostStatus::InvalidTransport { extension_id: None }
        );
        data["name"] = json!("org.example.foreign");
        assert!(matches!(
            chrome_host_status_from_manifest(&data.to_string()),
            ChromeHostStatus::Invalid(_)
        ));
        assert!(matches!(
            chrome_host_status_from_manifest("{"),
            ChromeHostStatus::Invalid(_)
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o644)).unwrap();
            let blocked = chrome_host_status_at(&manifest);
            assert!(!blocked.is_ready());
            assert_eq!(blocked.extension_id(), Some(id));
            assert!(matches!(
                blocked,
                ChromeHostStatus::Registered {
                    binary_status: ChromeHostBinaryStatus::NotExecutable,
                    ..
                }
            ));
            register_chrome_host_at(
                &src_bin,
                blocked.extension_id().unwrap(),
                &manifest,
                Some(&staged_bin),
            )
            .unwrap();
            assert_eq!(chrome_host_status_at(&manifest), status);
        }

        fs::remove_file(&staged_bin).unwrap();
        let broken = chrome_host_status_at(&manifest);
        assert!(!broken.is_ready());
        assert_eq!(broken.extension_id(), Some(id));
        assert!(matches!(
            broken,
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Missing,
                ..
            }
        ));

        // One-click repair using the recorded extension ID restores host readiness.
        register_chrome_host_at(
            &src_bin,
            broken.extension_id().unwrap(),
            &manifest,
            Some(&staged_bin),
        )
        .unwrap();
        let repaired = chrome_host_status_at(&manifest);
        assert!(repaired.is_ready());
        assert_eq!(repaired.extension_id(), Some(id));
        assert!(staged_bin.is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
