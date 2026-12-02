use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use age::secrecy::SecretString;
use chrono::Utc;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::brand::BrandPaths;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const BACKUP_FORMAT_VERSION: u32 = 1;
const MIN_PASSPHRASE_CHARS: usize = 12;
const PENDING_RESTORE_DIR: &str = "pending-restore";
const RESTORED_MEDIA_MARKER: &str = ".restored-media-dir";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupOutcome {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileRecord {
    pub filename: String,
    pub bytes: u64,
    pub modified_at_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreStageOutcome {
    pub filename: String,
    pub restart_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupManifest {
    format_version: u32,
    brand_id: String,
    created_at: String,
    app_version: String,
    media_dir: String,
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}

fn backups_dir(paths: &BrandPaths) -> PathBuf {
    paths.exports_dir.join("backups")
}

fn validate_passphrase(passphrase: &str) -> AppResult<()> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(invalid(format!(
            "use a backup passphrase of at least {MIN_PASSPHRASE_CHARS} characters"
        )));
    }
    Ok(())
}

fn append_media_files<W: Write>(
    archive: &mut tar::Builder<W>,
    directory: &Path,
    relative: &Path,
) -> AppResult<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let child_relative = relative.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            append_media_files(archive, &path, &child_relative)?;
        } else if file_type.is_file() {
            archive.append_path_with_name(&path, &child_relative)?;
        }
    }
    Ok(())
}

fn write_backup_archive<W: Write>(
    snapshot: &Path,
    paths: &BrandPaths,
    brand_id: &str,
    output: W,
) -> AppResult<W> {
    let encoder = GzEncoder::new(output, Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        brand_id: brand_id.to_string(),
        created_at: Utc::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        media_dir: paths.media_dir.to_string_lossy().into_owned(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let mut header = tar::Header::new_gnu();
    header.set_size(manifest_bytes.len() as u64);
    header.set_mode(0o600);
    header.set_cksum();
    tar.append_data(&mut header, "manifest.json", manifest_bytes.as_slice())?;
    tar.append_path_with_name(snapshot, "vault.sqlite")?;
    append_media_files(&mut tar, &paths.media_dir, Path::new("media"))?;
    tar.finish()?;
    let encoder = tar.into_inner()?;
    Ok(encoder.finish()?)
}

#[cfg(test)]
fn build_archive(
    snapshot: &Path,
    paths: &BrandPaths,
    brand_id: &str,
    archive_path: &Path,
) -> AppResult<()> {
    let output = fs::File::create(archive_path)?;
    write_backup_archive(snapshot, paths, brand_id, output)?;
    Ok(())
}

#[tauri::command]
pub async fn create_encrypted_backup(
    state: State<'_, AppState>,
    passphrase: String,
) -> AppResult<BackupOutcome> {
    validate_passphrase(&passphrase)?;
    if state.recording.lock().await.is_some() {
        return Err(invalid(
            "stop the active recording before creating a backup",
        ));
    }
    let _backup_guard = state.backup_lock.lock().await;
    let paths = state.paths.clone();
    let brand_id = state.brand.manifest().brand_id.clone();
    let passphrase = SecretString::from(passphrase);
    fs::create_dir_all(backups_dir(&paths))?;
    let temporary = tempfile::tempdir_in(backups_dir(&paths))?;
    let snapshot = temporary.path().join("vault.sqlite");
    state.db.snapshot_to(&snapshot).await?;
    tokio::task::spawn_blocking(move || {
        create_backup_blocking(paths, brand_id, passphrase, temporary, snapshot)
    })
    .await
    .map_err(|error| invalid(format!("backup task failed: {error}")))?
}

fn create_backup_blocking(
    paths: BrandPaths,
    brand_id: String,
    passphrase: SecretString,
    temporary: tempfile::TempDir,
    snapshot: PathBuf,
) -> AppResult<BackupOutcome> {
    let directory = backups_dir(&paths);
    fs::create_dir_all(&directory)?;
    let filename = format!(
        "usememo-backup-{}.age",
        Utc::now().format("%Y%m%d-%H%M%S-%3f")
    );
    let target = directory.join(filename);
    let encryptor = age::Encryptor::with_user_passphrase(passphrase);
    let output = fs::File::create(&target)?;
    let writer = encryptor
        .wrap_output(output)
        .map_err(|error| invalid(format!("could not initialize backup encryption: {error}")))?;
    let writer = write_backup_archive(&snapshot, &paths, &brand_id, writer)?;
    writer
        .finish()
        .map_err(|error| invalid(format!("could not finish backup encryption: {error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
    }
    let bytes = fs::metadata(&target)?.len();
    drop(temporary);
    tracing::info!(path = %target.display(), bytes, "created encrypted vault backup");
    Ok(BackupOutcome {
        path: target.to_string_lossy().into_owned(),
        bytes,
    })
}

#[tauri::command]
pub async fn list_encrypted_backups(
    state: State<'_, AppState>,
) -> AppResult<Vec<BackupFileRecord>> {
    let directory = backups_dir(&state.paths);
    tokio::task::spawn_blocking(move || {
        let mut records = Vec::new();
        if directory.is_dir() {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let Some(filename) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !filename.ends_with(".age") || !entry.file_type()?.is_file() {
                    continue;
                }
                let metadata = entry.metadata()?;
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
                    .unwrap_or(0);
                records.push(BackupFileRecord {
                    filename,
                    bytes: metadata.len(),
                    modified_at_ms: modified,
                });
            }
        }
        records.sort_by_key(|record| std::cmp::Reverse(record.modified_at_ms));
        Ok(records)
    })
    .await
    .map_err(|error| invalid(format!("backup listing task failed: {error}")))?
}

#[tauri::command]
pub async fn delete_encrypted_backup(
    state: State<'_, AppState>,
    filename: String,
) -> AppResult<()> {
    let backup_path = existing_backup_path(&state.paths, &filename)?;
    tokio::task::spawn_blocking(move || {
        fs::remove_file(&backup_path)?;
        tracing::info!(path = %backup_path.display(), "deleted encrypted vault backup");
        Ok(())
    })
    .await
    .map_err(|error| invalid(format!("backup deletion task failed: {error}")))?
}

#[tauri::command]
pub async fn open_backups_folder(state: State<'_, AppState>) -> AppResult<String> {
    let folder = backups_dir(&state.paths);
    tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&folder)?;
        #[cfg(target_os = "windows")]
        let mut command = std::process::Command::new("explorer");
        #[cfg(target_os = "macos")]
        let mut command = std::process::Command::new("open");
        #[cfg(all(target_os = "linux", not(target_os = "android")))]
        let mut command = std::process::Command::new("xdg-open");
        #[cfg(any(target_os = "android", target_os = "ios"))]
        return Err(invalid(
            "opening the backups folder is not supported on this platform",
        ));
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        command
            .arg(&folder)
            .spawn()
            .map_err(|error| invalid(format!("could not open backups folder: {error}")))?;
        Ok(folder.to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| invalid(format!("open backups task failed: {error}")))?
}

fn validate_backup_filename(filename: &str) -> AppResult<()> {
    let plain_name = Path::new(filename)
        .file_name()
        .and_then(|value| value.to_str())
        == Some(filename);
    if !plain_name || !filename.ends_with(".age") {
        return Err(invalid(
            "choose an encrypted backup file from the local backups folder",
        ));
    }
    Ok(())
}

fn existing_backup_path(paths: &BrandPaths, filename: &str) -> AppResult<PathBuf> {
    validate_backup_filename(filename)?;
    let path = backups_dir(paths).join(filename);
    if !path.is_file() {
        return Err(invalid(
            "the selected backup file does not exist in the backups folder",
        ));
    }
    Ok(path)
}

fn safe_archive_path(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

fn unpack_backup_archive(archive_path: &Path, destination: &Path) -> AppResult<()> {
    let input = fs::File::open(archive_path)?;
    let decoder = GzDecoder::new(input);
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let entry_type = entry.header().entry_type();
        if !(entry_type.is_file() || entry_type.is_dir()) || !safe_archive_path(&path) {
            return Err(invalid(format!(
                "backup archive contains an unsupported or unsafe entry: {}",
                path.display()
            )));
        }
        entry.unpack_in(destination)?;
    }
    Ok(())
}

fn read_manifest(staging: &Path, expected_brand: &str) -> AppResult<BackupManifest> {
    let bytes = fs::read(staging.join("manifest.json"))
        .map_err(|_| invalid("backup archive does not contain a manifest"))?;
    let manifest: BackupManifest = serde_json::from_slice(&bytes)?;
    if manifest.format_version != BACKUP_FORMAT_VERSION {
        return Err(invalid(format!(
            "backup format version {} is not supported by this app version",
            manifest.format_version
        )));
    }
    if manifest.brand_id != expected_brand {
        return Err(invalid(
            "this backup belongs to a different application brand",
        ));
    }
    let database = staging.join("vault.sqlite");
    if !database.is_file() {
        return Err(invalid("backup archive does not contain a vault database"));
    }
    let mut header = [0u8; 16];
    fs::File::open(&database)?
        .read_exact(&mut header)
        .map_err(|_| invalid("backup vault database is unreadable"))?;
    if &header != b"SQLite format 3\0" {
        return Err(invalid("backup vault database is not a SQLite database"));
    }
    Ok(manifest)
}

#[tauri::command]
pub async fn restore_encrypted_backup(
    state: State<'_, AppState>,
    filename: String,
    passphrase: String,
) -> AppResult<RestoreStageOutcome> {
    if state.recording.lock().await.is_some() {
        return Err(invalid(
            "stop the active recording before restoring a backup",
        ));
    }
    let backup_path = existing_backup_path(&state.paths, &filename)?;
    let paths = state.paths.clone();
    let brand_id = state.brand.manifest().brand_id.clone();
    tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&paths.data_dir)?;
        let temporary = tempfile::tempdir_in(&paths.data_dir)?;
        let encrypted = fs::File::open(&backup_path)?;
        let decryptor = age::Decryptor::new(encrypted)
            .map_err(|error| invalid(format!("could not read encrypted backup: {error}")))?;
        let identity = age::scrypt::Identity::new(SecretString::from(passphrase));
        let mut reader = decryptor
            .decrypt(std::iter::once(&identity as &_))
            .map_err(|error| {
                invalid(format!(
                    "could not decrypt backup; check the passphrase: {error}"
                ))
            })?;
        let archive_path = temporary.path().join("backup.tar.gz");
        let mut archive_file = fs::File::create(&archive_path)?;
        std::io::copy(&mut reader, &mut archive_file)
            .map_err(|_| invalid("could not decrypt backup; check the passphrase"))?;

        let staging = temporary.path().join("staging");
        fs::create_dir_all(&staging)?;
        unpack_backup_archive(&archive_path, &staging)?;
        read_manifest(&staging, &brand_id)?;

        let pending = paths.data_dir.join(PENDING_RESTORE_DIR);
        if pending.exists() {
            fs::remove_dir_all(&pending)?;
        }
        fs::create_dir_all(&paths.data_dir)?;
        fs::rename(&staging, &pending)?;
        Ok(RestoreStageOutcome {
            filename,
            restart_required: true,
        })
    })
    .await
    .map_err(|error| invalid(format!("backup restore task failed: {error}")))?
}

fn move_if_exists(source: &Path, target: &Path) -> AppResult<()> {
    if source.exists() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(source, target)?;
    }
    Ok(())
}

/// Apply a validated pending restore before opening SQLite. The pending
/// payload was already decrypted and validated by `restore_encrypted_backup`;
/// startup only moves files while no database connection exists.
pub fn apply_pending_restore(
    paths: &BrandPaths,
    expected_brand_id: &str,
) -> AppResult<Option<String>> {
    let pending = paths.data_dir.join(PENDING_RESTORE_DIR);
    if !pending.is_dir() {
        return Ok(None);
    }
    let manifest = read_manifest(&pending, expected_brand_id)?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let previous = paths.data_dir.join(format!("pre-restore-{stamp}"));
    fs::create_dir_all(&previous)?;

    let db_name = paths
        .db_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| invalid("vault database filename is invalid"))?;
    for suffix in ["", "-wal", "-shm"] {
        move_if_exists(
            &paths.data_dir.join(format!("{db_name}{suffix}")),
            &previous.join(format!("{db_name}{suffix}")),
        )?;
    }
    if paths.media_dir.exists() {
        move_if_exists(&paths.media_dir, &previous.join("media"))?;
    }
    move_if_exists(&pending.join("vault.sqlite"), &paths.db_path)?;
    if pending.join("media").is_dir() {
        move_if_exists(&pending.join("media"), &paths.media_dir)?;
    } else {
        fs::create_dir_all(&paths.media_dir)?;
    }
    fs::write(
        paths.data_dir.join(RESTORED_MEDIA_MARKER),
        manifest.media_dir.as_bytes(),
    )?;
    fs::remove_dir_all(&pending)?;
    tracing::warn!(backup = %previous.display(), "restored encrypted vault backup");
    Ok(Some(manifest.media_dir))
}

pub fn restored_media_rewrite(paths: &BrandPaths) -> AppResult<Option<String>> {
    let marker = paths.data_dir.join(RESTORED_MEDIA_MARKER);
    if !marker.is_file() {
        return Ok(None);
    }
    let value = fs::read_to_string(marker)?;
    if value.is_empty() {
        return Ok(None);
    }
    Ok(Some(value))
}

pub fn clear_restored_media_rewrite(paths: &BrandPaths) {
    let _ = fs::remove_file(paths.data_dir.join(RESTORED_MEDIA_MARKER));
}

#[tauri::command]
pub fn restart_app(app: AppHandle) {
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(root: &Path) -> BrandPaths {
        let data_dir = root.join("data");
        BrandPaths {
            media_dir: data_dir.join("media"),
            models_dir: data_dir.join("models"),
            exports_dir: data_dir.join("exports"),
            db_path: data_dir.join("usememo.sqlite"),
            brand_override_path: data_dir.join("brand.override.json"),
            cache_dir: root.join("cache"),
            data_dir,
        }
    }

    #[test]
    fn windows_media_paths_are_rewritten_with_host_separators() {
        let rewritten = crate::storage::remap_media_path(
            "C:\\Users\\Ada\\UseMemo\\media\\nested\\audio.wav",
            "C:\\Users\\Ada\\UseMemo\\media",
            Path::new("/home/ada/usememo/media"),
        )
        .unwrap();
        let expected = Path::new("/home/ada/usememo/media")
            .join("nested")
            .join("audio.wav");
        assert_eq!(rewritten, expected.to_string_lossy());
        assert!(crate::storage::remap_media_path(
            "C:\\Users\\Ada\\UseMemo\\media2\\audio.wav",
            "C:\\Users\\Ada\\UseMemo\\media",
            Path::new("/home/ada/usememo/media"),
        )
        .is_none());
    }

    #[test]
    fn backup_filenames_must_be_plain_age_files() {
        assert!(validate_backup_filename("usememo-backup-1.age").is_ok());
        assert!(validate_backup_filename("../usememo-backup-1.age").is_err());
        assert!(validate_backup_filename("folder/usememo-backup-1.age").is_err());
        assert!(validate_backup_filename("usememo-backup-1.tar").is_err());
    }

    #[test]
    fn archive_paths_reject_traversal_and_absolute_paths() {
        assert!(safe_archive_path(Path::new("media/a/b.png")));
        assert!(safe_archive_path(Path::new("vault.sqlite")));
        assert!(!safe_archive_path(Path::new("../outside")));
        assert!(!safe_archive_path(Path::new("media/../outside")));
        assert!(!safe_archive_path(Path::new("/tmp/outside")));
    }

    #[test]
    fn encrypted_archive_roundtrip_decrypts_and_unpacks() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = test_paths(temporary.path());
        fs::create_dir_all(&paths.media_dir).unwrap();
        fs::write(paths.media_dir.join("meeting.png"), b"slide").unwrap();
        let snapshot = temporary.path().join("vault.sqlite");
        fs::write(&snapshot, b"SQLite format 3\0snapshot").unwrap();
        let archive_path = temporary.path().join("backup.tar.gz");
        build_archive(&snapshot, &paths, "usememo", &archive_path).unwrap();

        let passphrase = SecretString::from("correct horse battery staple".to_string());
        let encryptor = age::Encryptor::with_user_passphrase(passphrase.clone());
        let input = fs::read(&archive_path).unwrap();
        let encrypted_path = temporary.path().join("backup.age");
        let output = fs::File::create(&encrypted_path).unwrap();
        let mut writer = encryptor.wrap_output(output).unwrap();
        writer.write_all(&input).unwrap();
        writer.finish().unwrap();

        let encrypted = fs::File::open(&encrypted_path).unwrap();
        let decryptor = age::Decryptor::new(encrypted).unwrap();
        let identity = age::scrypt::Identity::new(passphrase);
        let mut reader = decryptor.decrypt(std::iter::once(&identity as &_)).unwrap();
        let restored_archive = temporary.path().join("restored.tar.gz");
        let mut restored_file = fs::File::create(&restored_archive).unwrap();
        std::io::copy(&mut reader, &mut restored_file).unwrap();

        let staging = temporary.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        unpack_backup_archive(&restored_archive, &staging).unwrap();
        read_manifest(&staging, "usememo").unwrap();
        assert_eq!(
            fs::read(staging.join("vault.sqlite")).unwrap(),
            b"SQLite format 3\0snapshot"
        );
        assert_eq!(
            fs::read(staging.join("media/meeting.png")).unwrap(),
            b"slide"
        );
    }

    #[tokio::test]
    async fn database_snapshot_is_a_valid_sqlite_copy() {
        let temporary = tempfile::tempdir().unwrap();
        let database_path = temporary.path().join("usememo.sqlite");
        let database = crate::storage::Database::connect(&database_path)
            .await
            .unwrap();
        let target = temporary.path().join("snapshot.sqlite");
        database.snapshot_to(&target).await.unwrap();
        let mut header = [0u8; 16];
        fs::File::open(&target)
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_eq!(&header, b"SQLite format 3\0");
    }

    #[test]
    fn pending_restore_replaces_vault_and_preserves_previous_files() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = test_paths(temporary.path());
        fs::create_dir_all(&paths.media_dir).unwrap();
        fs::write(&paths.db_path, b"SQLite format 3\0old").unwrap();
        fs::write(paths.media_dir.join("old.png"), b"old").unwrap();

        let pending = paths.data_dir.join(PENDING_RESTORE_DIR);
        fs::create_dir_all(pending.join("media")).unwrap();
        fs::write(pending.join("vault.sqlite"), b"SQLite format 3\0new").unwrap();
        fs::write(pending.join("media/new.png"), b"new").unwrap();
        let manifest = serde_json::json!({
            "formatVersion": BACKUP_FORMAT_VERSION,
            "brandId": "usememo",
            "createdAt": "2026-12-03T00:00:00Z",
            "appVersion": "test",
            "mediaDir": paths.media_dir.to_string_lossy()
        });
        fs::write(
            pending.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        assert!(apply_pending_restore(&paths, "usememo").unwrap().is_some());
        assert_eq!(
            restored_media_rewrite(&paths).unwrap(),
            Some(paths.media_dir.to_string_lossy().into_owned())
        );
        assert_eq!(fs::read(&paths.db_path).unwrap(), b"SQLite format 3\0new");
        assert_eq!(fs::read(paths.media_dir.join("new.png")).unwrap(), b"new");
        assert!(!pending.exists());

        let backup_dir = fs::read_dir(&paths.data_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("pre-restore-"))
            })
            .expect("previous vault backup directory");
        assert_eq!(
            fs::read(backup_dir.join("usememo.sqlite")).unwrap(),
            b"SQLite format 3\0old"
        );
        assert_eq!(fs::read(backup_dir.join("media/old.png")).unwrap(), b"old");
    }

    #[test]
    fn pending_restore_rejects_wrong_brand_without_touching_vault() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = test_paths(temporary.path());
        fs::create_dir_all(&paths.data_dir).unwrap();
        fs::write(&paths.db_path, b"SQLite format 3\0old").unwrap();
        let pending = paths.data_dir.join(PENDING_RESTORE_DIR);
        fs::create_dir_all(&pending).unwrap();
        fs::write(pending.join("vault.sqlite"), b"SQLite format 3\0new").unwrap();
        let manifest = serde_json::json!({
            "formatVersion": BACKUP_FORMAT_VERSION,
            "brandId": "other-brand",
            "createdAt": "2026-12-03T00:00:00Z",
            "appVersion": "test",
            "mediaDir": paths.media_dir.to_string_lossy()
        });
        fs::write(
            pending.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        assert!(apply_pending_restore(&paths, "usememo").is_err());
        assert_eq!(fs::read(&paths.db_path).unwrap(), b"SQLite format 3\0old");
        assert!(pending.exists());
    }
}
