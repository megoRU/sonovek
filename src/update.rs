use gpui_updater_core::{
    Artifact, CodeSigning, EngineConfig, Error, ErrorKind, Release, StaticManifestSource,
    UpdateEngine, Verification, Version, VersionBinding, verify,
};
use std::{fs, io, path::PathBuf, process::Command};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));
const PUBLIC_KEY: &str = include_str!("../assets/updater.pub");
const MANIFEST: &str = "https://github.com/megoRU/sonovek/releases/latest/download/latest.json";

pub enum Status {
    Idle,
    Checking,
    Current,
    Available(Box<Release>),
    Downloading,
    Ready(Box<Release>, Artifact),
    Installing,
    Failed(&'static str),
}

impl Status {
    pub fn can_check(&self) -> bool {
        matches!(self, Self::Idle | Self::Current | Self::Failed(_))
    }
}

fn data_dir() -> io::Result<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("LOCALAPPDATA"))?;
    Ok(PathBuf::from(dir).join("Sonovek"))
}

pub fn auto_check() -> bool {
    SUPPORTED && data_dir().is_ok_and(|dir| !dir.join("manual-updates").exists())
}

pub fn set_auto_check(enabled: bool) -> io::Result<()> {
    let dir = data_dir()?;
    fs::create_dir_all(&dir)?;
    let flag = dir.join("manual-updates");
    if enabled {
        match fs::remove_file(flag) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    } else {
        fs::write(flag, b"")
    }
}

fn setup_name(version: &str) -> String {
    format!("Sonovek-{version}-x64-Setup.exe")
}

pub fn cleanup() {
    if SUPPORTED && let Ok(dir) = data_dir() {
        let _ = fs::remove_file(dir.join("updates").join(setup_name(VERSION)));
    }
}

fn engine() -> Result<UpdateEngine<StaticManifestSource>, Error> {
    let source = StaticManifestSource::new(MANIFEST)
        .os("windows")
        .arch("x86_64")
        .format("exe")
        .minisign_public_key(PUBLIC_KEY);
    let config = EngineConfig::new(Version::parse(VERSION).expect("Cargo version"))
        .minisign_public_key(PUBLIC_KEY)
        .verification(Verification::Strict)
        .version_binding(VersionBinding::Required)
        // The installer uses minisign. Avoid the optional PowerShell Authenticode probe.
        .code_signing(CodeSigning::Off)
        .download_dir(data_dir()?.join("updates"))
        .max_download_size(256 * 1024 * 1024);
    Ok(UpdateEngine::new(source, config))
}

pub fn check() -> Result<Status, Error> {
    let Some(release) = engine()?.check()? else {
        return Ok(Status::Current);
    };
    if release.asset.name != setup_name(&release.version.to_string()) || release.signature.is_none()
    {
        return Err(Error::Parse("Expected signed Sonovek installer".into()));
    }
    Ok(Status::Available(Box::new(release)))
}

pub fn download(release: Box<Release>) -> Result<Status, Error> {
    let artifact = engine()?.download(&release, |_, _| {})?;
    Ok(Status::Ready(release, artifact))
}

pub fn install(release: Box<Release>, artifact: Artifact) -> Result<(), Error> {
    if !SUPPORTED {
        return Err(Error::UnsupportedPlatform("Windows x64 only"));
    }
    // A user may leave the ready button untouched for hours. Verify again while
    // holding a read-only handle that denies replacement on Windows.
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let _guard = options.read(true).open(artifact.path())?;
    verify::verify_sha256(
        artifact.path(),
        release.sha256.as_deref().unwrap_or_default(),
    )?;
    let comment = verify::verify_minisign_file(
        artifact.path(),
        &[PUBLIC_KEY],
        release.signature.as_deref().unwrap_or_default(),
    )?;
    if verify::signed_version(&comment) != Some(release.version.to_string().as_str()) {
        return Err(Error::Signature("Installer version mismatch".into()));
    }
    // Engine::install treats .exe as a portable binary. This one is an Inno
    // installer that waits for our PID and restarts the installed application.
    Command::new(artifact.path())
        .args([
            "/SP-",
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
            "/LOG",
        ])
        .arg(format!("/UPDATEPID={}", std::process::id()))
        .spawn()?;
    Ok(())
}

pub fn message(error: Error) -> &'static str {
    match error.kind() {
        ErrorKind::Network => "Сервер обновлений недоступен",
        ErrorKind::Verification => "Обновление не прошло проверку подлинности",
        ErrorKind::Metadata => "Не удалось прочитать данные о версии",
        ErrorKind::Location | ErrorKind::Permission => "Нет доступа к папке установки или загрузки",
        _ => "Не удалось загрузить или запустить установщик",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_updater_core::{Asset, manifest::Manifest};

    #[test]
    fn polling_never_replaces_an_update_or_restarts_work() {
        let release = Release::new(
            Version::new(1, 2, 3),
            Asset::new("setup.exe", "https://example.org/setup.exe", 1),
        );
        assert!(Status::Idle.can_check());
        assert!(Status::Failed("offline").can_check());
        assert!(Status::Current.can_check());
        assert!(!Status::Checking.can_check());
        assert!(!Status::Available(Box::new(release)).can_check());
        assert!(!Status::Downloading.can_check());
        assert!(!Status::Installing.can_check());
    }

    #[test]
    #[ignore = "requires the signed installer produced by Windows CI"]
    fn verify_release() {
        let dir = PathBuf::from("dist");
        let public = if std::env::var("SONOVEK_TEST_SIGNATURE").as_deref() == Ok("1") {
            fs::read_to_string(dir.join("test.pub")).unwrap()
        } else {
            PUBLIC_KEY.to_owned()
        };
        let mut bytes = fs::read(dir.join("latest.json")).unwrap();
        let signature = fs::read_to_string(dir.join("latest.json.minisig")).unwrap();
        let comment = verify::verify_minisign_bytes(&bytes, &[&public], &signature).unwrap();
        assert_eq!(verify::signed_version(&comment), Some(VERSION));
        let manifest: Manifest = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(manifest.version, VERSION);
        assert_eq!(
            manifest.schema_version,
            Some(gpui_updater_core::manifest::SCHEMA_VERSION)
        );
        assert_eq!(manifest.assets.len(), 1);
        let asset = &manifest.assets[0];
        assert_eq!(asset.os.as_deref(), Some("windows"));
        assert_eq!(asset.arch.as_deref(), Some("x86_64"));
        assert_eq!(asset.format.as_deref(), Some("exe"));
        assert_eq!(asset.name, setup_name(VERSION));
        assert_eq!(
            asset.url,
            format!(
                "https://github.com/megoRU/sonovek/releases/download/v{VERSION}/{}",
                asset.name
            )
        );
        let file = dir.join(&asset.name);
        assert_eq!(asset.size, Some(file.metadata().unwrap().len()));
        verify::verify_sha256(&file, asset.sha256.as_deref().unwrap()).unwrap();
        let sig = asset.signature.as_deref().unwrap();
        let comment = verify::verify_minisign_file(&file, &[&public], sig).unwrap();
        assert_eq!(verify::signed_version(&comment), Some(VERSION));
        assert_eq!(
            sig,
            fs::read_to_string(file.with_extension("exe.minisig")).unwrap()
        );
        bytes[0] ^= 1;
        assert!(verify::verify_minisign_bytes(&bytes, &[&public], &signature).is_err());
        assert!(verify::verify_minisign_bytes(&bytes, &[&public], sig).is_err());
    }
}
