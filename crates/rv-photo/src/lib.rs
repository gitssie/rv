//! Local photo transformations. No UI, network, database, or device access.
mod metadata;
pub mod phone_metadata;
pub mod photo_time;
mod transform;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Image(#[from] image::ImageError),
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum OutputFormat {
    #[default]
    Keep,
    Jpeg,
    Png,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub metadata: bool,
    pub images: bool,
    pub rotation_min: f64,
    pub rotation_max: f64,
    pub crop_edges: bool,
    pub longest_edge: u32,
    pub format: OutputFormat,
    pub quality: u8,
    pub iso_min: u16,
    pub iso_max: u16,
    pub shutter_min: u32,
    pub shutter_max: u32,
    /// EXIF local wall time, YYYY-MM-DD HH:MM:SS; empty preserves timestamps.
    pub start_time: String,
    pub interval_seconds: u32,
    /// Explicit UTC offset; no implicit system/timezone fallback.
    pub utc_offset: String,
    pub coordinates: String,
    pub clean_gps: bool,
    pub clean_capture: bool,
    pub clean_xmp: bool,
    pub clean_c2pa: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            metadata: true,
            images: false,
            rotation_min: -15.,
            rotation_max: 15.,
            crop_edges: true,
            longest_edge: 2048,
            format: OutputFormat::Keep,
            quality: 95,
            iso_min: 80,
            iso_max: 200,
            shutter_min: 60,
            shutter_max: 100,
            start_time: String::new(),
            interval_seconds: 37,
            utc_offset: "+01:00".into(),
            coordinates: String::new(),
            clean_gps: false,
            clean_capture: false,
            clean_xmp: false,
            clean_c2pa: true,
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        if !self.rotation_min.is_finite()
            || !self.rotation_max.is_finite()
            || self.rotation_min < -15.
            || self.rotation_max > 15.
            || self.rotation_min > self.rotation_max
        {
            return Err(invalid("旋转范围仅限 -15° 至 15°，最小值不能大于最大值"));
        }
        if self.images && (self.longest_edge > 16384 || !(1..=100).contains(&self.quality)) {
            return Err(invalid("质量须为 1–100，最长边不超过 16384"));
        }
        if self.metadata
            && (self.iso_min == 0
                || self.iso_max < self.iso_min
                || self.shutter_min == 0
                || self.shutter_max < self.shutter_min)
        {
            return Err(invalid("ISO、快门须为正数且最小值不大于最大值"));
        }
        self.gps()?;
        Ok(())
    }
    pub fn normalize_saved_rotation(&mut self) {
        if !self.rotation_min.is_finite()
            || !self.rotation_max.is_finite()
            || self.rotation_min < -15.
            || self.rotation_max > 15.
            || self.rotation_min > self.rotation_max
        {
            self.rotation_min = -15.;
            self.rotation_max = 15.;
        }
    }
    pub fn gps(&self) -> Result<Option<(f64, f64)>> {
        if !self.metadata || self.coordinates.trim().is_empty() {
            return Ok(None);
        }
        let (a, b) = self
            .coordinates
            .split_once(',')
            .ok_or_else(|| invalid("坐标格式为 纬度,经度"))?;
        let a: f64 = a.trim().parse().map_err(|_| invalid("纬度无效"))?;
        let b: f64 = b.trim().parse().map_err(|_| invalid("经度无效"))?;
        if !a.is_finite() || !b.is_finite() || a.abs() > 90. || b.abs() > 180. {
            return Err(invalid("坐标超出范围"));
        }
        Ok(Some((a, b)))
    }
}
/// Environment identity is supplied by the session layer, never discovered here.
#[derive(Clone)]
pub struct Identity {
    pub idfv: String,
    pub model: String,
    pub software: String,
}
impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Identity([redacted])")
    }
}
#[derive(Clone, Debug)]
pub struct Resolved {
    pub angle: f64,
    pub iso: u16,
    pub shutter: u32,
    pub timestamp: Option<String>,
}
/// Resolve once for an immutable batch; retry the resulting file, not this plan.
pub fn resolve(settings: &Settings, seed: u64, timestamp: Option<String>) -> Resolved {
    let sample = |salt: u64| {
        let mut n = seed.wrapping_add(salt).wrapping_add(0x9e3779b97f4a7c15);
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
        (n ^ (n >> 31)) as f64 / u64::MAX as f64
    };
    Resolved {
        angle: if !settings.images {
            0.
        } else {
            settings.rotation_min + (settings.rotation_max - settings.rotation_min) * sample(0)
        },
        iso: settings.iso_min
            + (settings.iso_max.saturating_sub(settings.iso_min) as f64 * sample(1)).round() as u16,
        shutter: settings.shutter_min
            + (settings.shutter_max.saturating_sub(settings.shutter_min) as f64 * sample(2)).round()
                as u32,
        timestamp,
    }
}
pub fn output_extension(source: &Path, settings: &Settings) -> Result<&'static str> {
    let extension = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" | "png" => {}
        _ => return Err(invalid("处理仅支持 PNG/JPEG；HEIC/HEIF 请使用直接上传")),
    }
    Ok(
        match if settings.images {
            settings.format
        } else {
            OutputFormat::Keep
        } {
            OutputFormat::Jpeg => "jpg",
            OutputFormat::Png => "png",
            OutputFormat::Keep => {
                if extension == "png" {
                    "png"
                } else {
                    "jpg"
                }
            }
        },
    )
}
pub fn process(
    source: &Path,
    destination: &Path,
    settings: &Settings,
    identity: Option<&Identity>,
    resolved: &Resolved,
) -> Result<()> {
    settings.validate()?;
    if settings.images && (!resolved.angle.is_finite() || !(-15. ..=15.).contains(&resolved.angle))
    {
        return Err(invalid("实际旋转角度仅限 -15° 至 15°"));
    }
    output_extension(source, settings)?;
    if source == destination || destination.exists() {
        return Err(invalid("成品必须另存，不能覆盖已有文件"));
    }
    if std::fs::metadata(source)?.len() > 200 * 1024 * 1024 {
        return Err(invalid("图片超过 200 MB"));
    }
    let data = std::fs::read(source)?;
    if data.len() > 200 * 1024 * 1024 {
        return Err(invalid("图片超过 200 MB"));
    }
    let container = metadata::Container::read(&data)?;
    let encoded = if settings.images {
        transform::encode(&data, settings, resolved)?
    } else {
        data.clone()
    };
    let result = metadata::rewrite(&encoded, &container, settings, identity, resolved)?;
    // create_new also rejects a racing destination replacement/symlink.
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    if let Err(error) = file.write_all(&result).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(destination);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    fn image(path: &Path) {
        ImageBuffer::<Rgb<u8>, _>::from_fn(80, 60, |x, y| Rgb([x as u8, y as u8, 100]))
            .save(path)
            .unwrap();
    }
    #[test]
    fn metadata_only_preserves_pixels_and_removes_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.png");
        image(&src);
        let mut b = std::fs::read(&src).unwrap();
        let data = b"jumb-c2pa-test-manifest";
        let mut chunk = Vec::new();
        chunk.extend((data.len() as u32).to_be_bytes());
        chunk.extend(b"caBX");
        chunk.extend(data);
        let mut hash = crc32fast::Hasher::new();
        hash.update(b"caBX");
        hash.update(data);
        chunk.extend(hash.finalize().to_be_bytes());
        b.splice(33..33, chunk);
        std::fs::write(&src, &b).unwrap();
        let dst = dir.path().join("out.png");
        let s = Settings {
            clean_c2pa: true,
            coordinates: "44.9144886,-0.2418648".into(),
            ..Settings::default()
        };
        let id = Identity {
            idfv: "environment".into(),
            model: "iPhone 13".into(),
            software: "18.7.1".into(),
        };
        process(&src, &dst, &s, Some(&id), &resolve(&s, 42, None)).unwrap();
        assert_eq!(
            image::open(&src).unwrap().to_rgb8(),
            image::open(&dst).unwrap().to_rgb8()
        );
        assert_eq!(std::fs::read(&src).unwrap(), b);
        let out = std::fs::read(&dst).unwrap();
        assert!(!out.windows(4).any(|w| w == b"caBX"));
        assert!(out.windows(9).any(|w| w == b"iPhone 13"));
        assert!(!out.windows(11).any(|w| w == b"environment"));
    }
    #[test]
    fn rotation_is_repeatable_and_never_overwrites_source() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.jpg");
        image(&src);
        let original = std::fs::read(&src).unwrap();
        let s = Settings {
            metadata: false,
            images: true,
            rotation_min: -15.,
            rotation_max: 15.,
            format: OutputFormat::Jpeg,
            ..Settings::default()
        };
        let a = resolve(&s, 123, None);
        let b = resolve(&s, 123, None);
        assert_eq!(a.angle, b.angle);
        assert!((-15. ..=15.).contains(&a.angle));
        assert!(process(&src, &src, &s, None, &a).is_err());
        let dest = dir.path().join("out.jpg");
        process(&src, &dest, &s, None, &a).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), original);
        assert!(image::open(dest).unwrap().width() < 80);
    }
    #[test]
    fn transformed_images_keep_icc_profile_across_format_conversion() {
        use image::{ImageDecoder, ImageEncoder};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.png");
        let profile = vec![42; 128];
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        encoder.set_icc_profile(profile.clone()).unwrap();
        encoder
            .write_image(&[100; 16 * 12 * 3], 16, 12, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&src, bytes).unwrap();
        let s = Settings {
            metadata: false,
            images: true,
            rotation_min: 0.,
            rotation_max: 0.,
            format: OutputFormat::Jpeg,
            ..Settings::default()
        };
        let dest = dir.path().join("out.jpg");
        process(&src, &dest, &s, None, &resolve(&s, 1, None)).unwrap();
        let mut decoder = image::ImageReader::open(dest)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .into_decoder()
            .unwrap();
        assert_eq!(decoder.icc_profile().unwrap().unwrap(), profile);
    }
    #[test]
    fn disabled_groups_do_not_evaluate_invalid_rotation_or_overflow_ranges() {
        let s = Settings {
            metadata: false,
            images: false,
            iso_min: 200,
            iso_max: 80,
            shutter_min: 100,
            shutter_max: 60,
            rotation_min: f64::NAN,
            ..Settings::default()
        };
        assert!(s.validate().is_err());
        let r = resolve(&s, 1, None);
        assert_eq!(r.angle, 0.);
    }
    #[test]
    fn signed_rotation_defaults_and_samples_stay_within_fifteen_degrees() {
        let s = Settings {
            images: true,
            ..Settings::default()
        };
        assert_eq!((s.rotation_min, s.rotation_max), (-15., 15.));
        let mut negative = false;
        let mut positive = false;
        for seed in 0..4096 {
            let angle = resolve(&s, seed, None).angle;
            assert!((-15. ..=15.).contains(&angle));
            negative |= angle < 0.;
            positive |= angle > 0.;
        }
        assert!(negative && positive);
        for (min, max) in [(-15.01, 15.), (-15., 15.01), (10., -10.)] {
            assert!(
                Settings {
                    rotation_min: min,
                    rotation_max: max,
                    ..s.clone()
                }
                .validate()
                .is_err()
            );
        }
    }
    #[test]
    fn rejects_out_of_range_resolved_angle_even_with_valid_settings() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.png");
        image(&src);
        let s = Settings {
            metadata: false,
            images: true,
            ..Settings::default()
        };
        let mut r = resolve(&s, 123, None);
        for angle in [-16., 16., f64::NAN] {
            r.angle = angle;
            let target = dir.path().join("out.png");
            assert!(process(&src, &target, &s, None, &r).is_err());
            assert!(!target.exists());
        }
    }
    #[test]
    fn rejects_invalid_settings_and_unsupported_formats() {
        let mut s = Settings {
            images: true,
            ..Settings::default()
        };
        s.rotation_min = f64::NAN;
        assert!(s.validate().is_err());
        s.rotation_min = 46.;
        assert!(s.validate().is_err());
        s.images = false;
        s.coordinates = "NaN,0".into();
        assert!(s.validate().is_err());
        assert!(output_extension(Path::new("x.heic"), &Settings::default()).is_err());
    }
}
