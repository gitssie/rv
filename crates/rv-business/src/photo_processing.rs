//! Batch preparation and local SQLite history; no GPUI or phone transport.
use rusqlite::OptionalExtension;
use rv_core::{StoreError, StorePaths, workspace::WorkspaceStore};
pub use rv_photo::{Identity, Settings};
/// Current photo identity policy belongs to the Vinted workflow, not the UI/transport.
pub const ENVIRONMENT_BUNDLE: &str = "lt.manodrabuziai.fr";
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

fn schema(db: &rusqlite::Connection) -> Result<(), StoreError> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS photo_processing_settings(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS photo_processing_batches(id TEXT PRIMARY KEY,settings TEXT NOT NULL,status TEXT NOT NULL,created_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS photo_processing_outputs(batch_id TEXT NOT NULL,position INTEGER NOT NULL,source TEXT NOT NULL,output TEXT NOT NULL,sha256 TEXT NOT NULL,angle REAL NOT NULL,iso INTEGER NOT NULL,shutter INTEGER NOT NULL,PRIMARY KEY(batch_id,position));")?;
    Ok(())
}
pub fn load_settings(paths: &StorePaths) -> Result<Settings, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(schema)
        .map_err(|e| e.to_string())?;
    store
        .business_read(|db| {
            let value: Option<String> = db
                .query_row(
                    "SELECT settings FROM photo_processing_settings WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            value
                .map(|v| serde_json::from_str(&v).map_err(StoreError::from))
                .unwrap_or_else(|| Ok(Settings::default()))
        })
        .map(|mut settings| {
            settings.normalize_saved_rotation();
            settings
        })
        .map_err(|e| e.to_string())
}
pub fn save_settings(paths: &StorePaths, settings: &Settings) -> Result<(), String> {
    settings.validate().map_err(|e| e.to_string())?;
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{schema(db)?;db.execute("INSERT INTO photo_processing_settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",[serde_json::to_string(settings)?])?;Ok(())}).map_err(|e|e.to_string())
}
pub struct PreparedBatch {
    pub id: String,
    files: Vec<PathBuf>,
    paths: StorePaths,
    enqueued: bool,
}
impl PreparedBatch {
    pub fn into_files(mut self) -> Vec<PathBuf> {
        self.enqueued = true;
        std::mem::take(&mut self.files)
    }
}
impl Drop for PreparedBatch {
    fn drop(&mut self) {
        if !self.enqueued {
            let paths = self.paths.clone();
            let id = self.id.clone();
            // A receiver can be dropped on the UI thread; never do disk/SQLite I/O there.
            std::thread::spawn(move || {
                if let Err(error) = discard_id(&paths, &id) {
                    tracing::error!(%error,"unclaimed photo batch cleanup failed");
                }
            });
        }
    }
}

fn timestamp(s: &Settings, index: usize) -> Result<Option<String>, String> {
    if !s.metadata || s.start_time.trim().is_empty() {
        return Ok(None);
    }
    let time = chrono::NaiveDateTime::parse_from_str(&s.start_time, "%Y-%m-%d %H:%M:%S")
        .map_err(|_| "起始时间格式须为 YYYY-MM-DD HH:MM:SS")?;
    let offset =
        chrono::DateTime::parse_from_rfc3339(&format!("2000-01-01T00:00:00{}", s.utc_offset));
    if offset.is_err() {
        return Err("时区须为 UTC 偏移，例如 +01:00".into());
    }
    let time = time
        .checked_add_signed(chrono::Duration::seconds(
            (index as i64)
                .checked_mul(s.interval_seconds as i64)
                .ok_or("拍摄时间溢出")?,
        ))
        .ok_or("拍摄时间超出范围")?;
    Ok(Some(time.format("%Y:%m:%d %H:%M:%S").to_string()))
}
/// All-or-nothing preparation. A failure never submits a partial batch to Photos.
/// Fresh identity comes from a transport adapter; it is deliberately not persisted
/// in the reusable settings or written into EXIF as an IDFV field.
pub fn prepare(
    paths: &StorePaths,
    sources: &[PathBuf],
    settings: &Settings,
    identity_provider: impl Fn() -> Result<Identity, String>,
    cancel: &AtomicBool,
    progress: impl Fn(usize, usize),
) -> Result<PreparedBatch, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消图片处理，未上传".into());
    }
    settings.validate().map_err(|e| e.to_string())?;
    if sources.is_empty() {
        return Err("没有可处理图片".into());
    }
    for (i, source) in sources.iter().enumerate() {
        rv_photo::output_extension(source, settings)
            .map_err(|e| format!("{}：{e}", source.display()))?;
        timestamp(settings, i)?;
    }
    let identity = if settings.metadata {
        Some(identity_provider()?)
    } else {
        None
    };
    save_settings(paths, settings)?;
    let batch = uuid::Uuid::new_v4().to_string();
    let directory = paths.root.join("photo-batches").join(&batch);
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let result = (|| {
        let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
        store
            .business_transaction(|db| {
                schema(db)?;
                db.execute(
                    "INSERT INTO photo_processing_batches VALUES(?1,?2,'preparing',unixepoch())",
                    rusqlite::params![batch, serde_json::to_string(settings)?],
                )?;
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消图片处理，未上传".into());
            }
            let seed = Sha256::digest(format!(
                "{}:{}:{}",
                batch,
                identity.as_ref().map(|i| i.idfv.as_str()).unwrap_or(""),
                index
            ));
            let resolved = rv_photo::resolve(
                settings,
                u64::from_le_bytes(seed[..8].try_into().unwrap()),
                timestamp(settings, index)?,
            );
            let stem = source
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("photo");
            let image_dir = directory.join(format!("{:04}", index + 1));
            std::fs::create_dir(&image_dir).map_err(|e| e.to_string())?;
            let target = image_dir.join(format!(
                "{}.{}",
                stem,
                rv_photo::output_extension(source, settings).map_err(|e| e.to_string())?
            ));
            rv_photo::process(source, &target, settings, identity.as_ref(), &resolved)
                .map_err(|e| format!("{}：{e}", source.display()))?;
            let digest = format!(
                "{:x}",
                Sha256::digest(std::fs::read(&target).map_err(|e| e.to_string())?)
            );
            store
                .business_transaction(|db| {
                    db.execute(
                        "INSERT INTO photo_processing_outputs VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                        rusqlite::params![
                            batch,
                            index as i64,
                            source.to_string_lossy(),
                            target.to_string_lossy(),
                            digest,
                            resolved.angle,
                            resolved.iso,
                            resolved.shutter
                        ],
                    )?;
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
            files.push(target);
            progress(index + 1, sources.len());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消图片处理，未上传".into());
        }
        if let Some(original) = identity {
            let current = identity_provider()?;
            if current.idfv != original.idfv
                || current.model != original.model
                || current.software != original.software
            {
                return Err("处理期间 Active 环境已变化，未上传，请重新处理".into());
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消图片处理，未上传".into());
        }
        store
            .business_transaction(|db| {
                db.execute(
                    "UPDATE photo_processing_batches SET status='ready' WHERE id=?1",
                    [&batch],
                )?;
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(PreparedBatch {
            id: batch.clone(),
            files,
            paths: paths.clone(),
            enqueued: false,
        })
    })();
    if result.is_err() {
        let cleanup = std::fs::remove_dir_all(&directory);
        if let Ok(mut store) = WorkspaceStore::open(paths) {
            let _ = store.business_transaction(|db| {
                db.execute(
                    "DELETE FROM photo_processing_outputs WHERE batch_id=?1",
                    [&batch],
                )?;
                db.execute(
                    "UPDATE photo_processing_batches SET status='failed' WHERE id=?1",
                    [&batch],
                )?;
                Ok(())
            });
        }
        if let Err(e) = cleanup {
            return Err(format!("{}；临时文件清理失败：{e}", result.err().unwrap()));
        }
    }
    result
}

/// Called when a completed preparation cannot be delivered to its UI owner.
fn discard_id(paths: &StorePaths, id: &str) -> Result<(), String> {
    let dir = paths.root.join("photo-batches").join(id);
    if uuid::Uuid::parse_str(id).is_err() {
        return Err("批次标识无效".into());
    }
    std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(|db| {
            db.execute(
                "DELETE FROM photo_processing_outputs WHERE batch_id=?1",
                [id],
            )?;
            db.execute(
                "UPDATE photo_processing_batches SET status='cancelled' WHERE id=?1",
                [id],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Edits local originals only. Completed files remain updated if a later file fails.
pub fn update_metadata_in_place(
    sources: &[PathBuf],
    info: &rv_photo::phone_metadata::PhoneMetadata,
    cancel: &AtomicBool,
    progress: impl Fn(usize),
) -> Result<usize, String> {
    // Freeze one batch clock; only fallback timestamps advance, never real capture times.
    let mut fallback_seconds = 0i64;
    progress(0);
    for (done, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!("已停止，已更新 {done} 张"));
        }
        let mut per_photo = info.clone();
        if let Some(rule) = &mut per_photo.time_adjustment {
            rule.timezone = info.timezone;
            rule.fallback += chrono::Duration::seconds(fallback_seconds);
        }
        rv_photo::phone_metadata::update_in_place(source, &per_photo)
            .map_err(|e| format!("已更新 {done} 张；{}：{e}", source.display()))?;
        progress(done + 1);
        // Match the established capture interval: a fresh 20–60 seconds between photos.
        if done + 1 < sources.len() {
            let random = uuid::Uuid::new_v4();
            fallback_seconds += 20 + (random.as_u128() % 41) as i64;
        }
    }
    Ok(sources.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fallback_batch_times_increase_and_progress_tracks_committed_originals() {
        let directory = tempfile::tempdir().unwrap();
        let sources = (0..4)
            .map(|i| {
                let path = directory.path().join(format!("photo-{i}.png"));
                image::RgbImage::new(8, 6).save(&path).unwrap();
                path
            })
            .collect::<Vec<_>>();
        let rule = rv_photo::photo_time::TimeAdjustment {
            fallback: chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap(),
            ..rv_photo::photo_time::TimeAdjustment::default()
        };
        let info = rv_photo::phone_metadata::PhoneMetadata {
            latitude: 1.,
            longitude: 2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: Some(rule),
        };
        let progress = std::cell::RefCell::new(Vec::new());
        assert_eq!(
            update_metadata_in_place(&sources, &info, &AtomicBool::new(false), |done| progress
                .borrow_mut()
                .push(done))
            .unwrap(),
            4
        );
        assert_eq!(*progress.borrow(), vec![0, 1, 2, 3, 4]);
        let stamps = sources
            .iter()
            .map(|path| {
                let data = std::fs::read(path).unwrap();
                let timestamps = data
                    .windows(19)
                    .filter_map(|value| std::str::from_utf8(value).ok())
                    .filter_map(|value| {
                        chrono::NaiveDateTime::parse_from_str(value, "%Y:%m:%d %H:%M:%S").ok()
                    })
                    .collect::<std::collections::BTreeSet<_>>();
                assert_eq!(
                    timestamps.len(),
                    1,
                    "all fallback EXIF timestamps in one photo must agree"
                );
                *timestamps.first().unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(stamps[0].to_string(), "2025-12-31 02:13:14");
        for pair in stamps.windows(2) {
            assert!((20..=60).contains(&(pair[1] - pair[0]).num_seconds()));
        }
        assert_eq!(
            std::fs::read_dir(directory.path()).unwrap().count(),
            sources.len()
        );
    }
    #[test]
    fn batch_uses_phone_location_timezone_instead_of_computer_offset() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("photo.png");
        image::RgbImage::new(8, 6).save(&path).unwrap();
        let info = rv_photo::phone_metadata::PhoneMetadata {
            latitude: 1.,
            longitude: 2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: rv_photo::photo_time::PhotoTimezone::from_name("Europe/Paris"),
            time_adjustment: Some(rv_photo::photo_time::TimeAdjustment {
                fallback: chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap(),
                ..rv_photo::photo_time::TimeAdjustment::default()
            }),
        };
        update_metadata_in_place(&[path.clone()], &info, &AtomicBool::new(false), |_| {}).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(
            bytes
                .windows(19)
                .filter(|v| *v == b"2025:12:31 03:13:14")
                .count(),
            3
        );
        assert_eq!(bytes.windows(6).filter(|v| *v == b"+01:00").count(), 3);
    }

    #[test]
    fn failed_photo_does_not_advance_completed_progress() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("invalid.png");
        std::fs::write(&path, b"invalid image").unwrap();
        let info = rv_photo::phone_metadata::PhoneMetadata {
            latitude: 1.,
            longitude: 2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: Some(rv_photo::photo_time::TimeAdjustment::default()),
        };
        let progress = std::cell::RefCell::new(Vec::new());
        assert!(
            update_metadata_in_place(&[path.clone()], &info, &AtomicBool::new(false), |done| {
                progress.borrow_mut().push(done)
            })
            .is_err()
        );
        assert_eq!(*progress.borrow(), vec![0]);
        assert_eq!(std::fs::read(path).unwrap(), b"invalid image");
    }

    fn identity() -> Result<Identity, String> {
        Ok(Identity {
            idfv: "test-environment".into(),
            model: "iPhone 13".into(),
            software: "18.7.1".into(),
        })
    }
    #[test]
    fn unconsumed_result_is_cleaned_when_receiver_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let source = dir.path().join("image.png");
        image::RgbImage::new(16, 12).save(&source).unwrap();
        let batch = prepare(
            &paths,
            &[source],
            &Settings::default(),
            identity,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let destination = paths.root.join("photo-batches").join(&batch.id);
        assert!(destination.exists());
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(batch).ok().unwrap();
        drop(rx);
        for _ in 0..200 {
            if !destination.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("unclaimed result leaked output directory");
    }
    #[test]
    fn legacy_rotation_is_reset_on_load_but_new_out_of_range_settings_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        load_settings(&paths).unwrap();
        let mut store = WorkspaceStore::open(&paths).unwrap();
        store.business_transaction(|db| {db.execute("INSERT INTO photo_processing_settings VALUES(1,?1)",[r#"{"images":true,"rotation_min":15.0,"rotation_max":45.0,"direction":"Clockwise"}"#])?;Ok(())}).unwrap();
        let restored = load_settings(&paths).unwrap();
        assert_eq!((restored.rotation_min, restored.rotation_max), (-15., 15.));
        let invalid = Settings {
            images: true,
            rotation_max: 16.,
            ..restored
        };
        assert!(save_settings(&paths, &invalid).is_err());
    }
    #[test]
    fn settings_persist_without_environment_identity() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let settings = Settings {
            rotation_min: -10.,
            coordinates: "40,-2".into(),
            ..Settings::default()
        };
        save_settings(&paths, &settings).unwrap();
        let restored = load_settings(&paths).unwrap();
        assert_eq!(restored.rotation_min, -10.);
        assert_eq!(restored.coordinates, "40,-2");
    }
    #[test]
    fn cancellation_during_final_identity_read_does_not_publish_ready_batch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let source = dir.path().join("image.png");
        image::RgbImage::new(16, 12).save(&source).unwrap();
        let cancel = AtomicBool::new(false);
        let calls = std::cell::Cell::new(0);
        let provider = || {
            let n = calls.get();
            calls.set(n + 1);
            if n == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
            identity()
        };
        assert!(
            prepare(
                &paths,
                &[source],
                &Settings::default(),
                provider,
                &cancel,
                |_, _| {}
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read_dir(paths.root.join("photo-batches"))
                .unwrap()
                .count(),
            0
        );
    }
    #[test]
    fn changed_active_identity_cleans_all_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let source = dir.path().join("image.png");
        image::RgbImage::new(16, 12).save(&source).unwrap();
        let calls = std::cell::Cell::new(0);
        let provider = || {
            let n = calls.get();
            calls.set(n + 1);
            let mut id = identity()?;
            if n > 0 {
                id.idfv = "different".into();
            }
            Ok(id)
        };
        assert!(
            prepare(
                &paths,
                &[source.clone()],
                &Settings::default(),
                provider,
                &AtomicBool::new(false),
                |_, _| {}
            )
            .is_err()
        );
        assert!(source.exists());
        assert_eq!(
            std::fs::read_dir(paths.root.join("photo-batches"))
                .unwrap()
                .count(),
            0
        );
    }
    #[test]
    fn malformed_time_prevents_identity_access_and_partial_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let source = dir.path().join("image.png");
        image::RgbImage::new(16, 12).save(&source).unwrap();
        let s = Settings {
            start_time: "invalid".into(),
            ..Settings::default()
        };
        assert!(
            prepare(
                &paths,
                &[source],
                &s,
                || panic!("must validate before network"),
                &AtomicBool::new(false),
                |_, _| {}
            )
            .is_err()
        );
        assert!(!paths.root.join("photo-batches").exists());
    }
}
