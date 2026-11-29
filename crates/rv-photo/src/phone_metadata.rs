//! Update metadata while keeping existing TIFF payloads at their byte offsets.
use crate::{Result, invalid};
use std::{collections::BTreeMap, io::Write, path::Path};

#[derive(Clone, Debug)]
pub struct PhoneMetadata {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
    pub software: String,
    pub timezone: Option<crate::photo_time::PhotoTimezone>,
    pub time_adjustment: Option<crate::photo_time::TimeAdjustment>,
}
impl PhoneMetadata {
    fn validate(&self) -> Result<()> {
        if !self.latitude.is_finite()
            || self.latitude.abs() > 90.
            || !self.longitude.is_finite()
            || self.longitude.abs() > 180.
            || !self.altitude.is_finite()
            || !(-12000. ..=10000.).contains(&self.altitude)
            || self.software.is_empty()
            || self.software.len() > 64
            || !self
                .software
                .bytes()
                .all(|c| c.is_ascii_digit() || c == b'.')
        {
            return Err(invalid("手机位置、海拔或系统版本无效"));
        }
        Ok(())
    }
}

pub fn update_in_place(path: &Path, info: &PhoneMetadata) -> Result<()> {
    info.validate()?;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > 200 * 1024 * 1024 {
        return Err(invalid("仅支持不超过 200 MB 的普通照片文件"));
    }
    let original = std::fs::read(path)?;
    let output = crate::metadata::enrich(&original, info)?;
    // No persistent output copy. Rename a flushed sibling to avoid partial originals.
    let mut staged = tempfile::Builder::new()
        .prefix(".rv-metadata-")
        .tempfile_in(path.parent().unwrap_or(Path::new(".")))?;
    staged.as_file().set_permissions(meta.permissions())?;
    staged.write_all(&output)?;
    staged.as_file().sync_all()?;
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() || std::fs::read(path)? != original
    {
        return Err(invalid("照片在处理期间已变化，未覆盖"));
    }
    staged
        .persist(path)
        .map_err(|e| crate::Error::Io(e.error))?;
    Ok(())
}

pub(crate) fn enrich_tiff(bytes: &[u8], info: &PhoneMetadata) -> Result<Vec<u8>> {
    info.validate()?;
    let mut out = if bytes.is_empty() {
        b"II\x2a\0\0\0\0\0".to_vec()
    } else {
        bytes.to_vec()
    };
    let le = match out.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return Err(invalid("EXIF 字节序无效")),
    };
    let word = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let long = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let read32 = |b: &[u8]| -> Result<u32> {
        let a = b.try_into().map_err(|_| invalid("EXIF 越界"))?;
        Ok(if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        })
    };
    if out.get(2..4) != Some(word(42).as_slice()) {
        return Err(invalid("不支持此 TIFF 格式"));
    }
    let directory = |offset: u32| -> Result<(BTreeMap<u16, Vec<u8>>, [u8; 4])> {
        if offset == 0 {
            return Ok((BTreeMap::new(), [0; 4]));
        }
        let start = offset as usize;
        let a: [u8; 2] = out
            .get(start..start + 2)
            .ok_or_else(|| invalid("EXIF 目录越界"))?
            .try_into()
            .unwrap();
        let count = if le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        } as usize;
        if count > 1024 {
            return Err(invalid("EXIF 字段过多"));
        }
        let raw = out
            .get(start + 2..start + 2 + count * 12 + 4)
            .ok_or_else(|| invalid("EXIF 目录越界"))?;
        let mut entries = BTreeMap::new();
        for e in raw[..count * 12].chunks_exact(12) {
            let a = e[..2].try_into().unwrap();
            let tag = if le {
                u16::from_le_bytes(a)
            } else {
                u16::from_be_bytes(a)
            };
            if entries.insert(tag, e.to_vec()).is_some() {
                return Err(invalid("EXIF 字段重复"));
            }
        }
        Ok((entries, raw[count * 12..].try_into().unwrap()))
    };
    let (mut root, mut next) = directory(read32(
        out.get(4..8).ok_or_else(|| invalid("EXIF 头无效"))?,
    )?)?;
    let gps_offset = match root.get(&34853) {
        Some(e) if e[2..4] == word(4) && e[4..8] == long(1) => read32(&e[8..12])?,
        Some(_) => return Err(invalid("GPS 目录指针无效")),
        None => 0,
    };
    let (mut gps, gps_next) = directory(gps_offset)?;
    let pointer = |entry: Option<&Vec<u8>>| -> Result<u32> {
        match entry {
            Some(e) if e[2..4] == word(4) && e[4..8] == long(1) => read32(&e[8..12]),
            Some(_) => Err(invalid("EXIF 子目录指针无效")),
            None => Ok(0),
        }
    };
    let (mut exif, exif_next) = if info.time_adjustment.is_some() {
        directory(pointer(root.get(&34665))?)?
    } else {
        (BTreeMap::new(), [0; 4])
    };
    let (mut thumbnail, thumbnail_next) = if info.time_adjustment.is_some() {
        directory(read32(&next)?)?
    } else {
        (BTreeMap::new(), [0; 4])
    };
    let value = |entry: &Vec<u8>, kind: u16, width: usize| -> Result<Vec<u8>> {
        if entry[2..4] != word(kind) {
            return Err(invalid("照片时间字段类型无效"));
        }
        let count = read32(&entry[4..8])? as usize;
        let len = count
            .checked_mul(width)
            .filter(|n| *n <= 1024)
            .ok_or_else(|| invalid("照片时间字段过长"))?;
        let start = if len <= 4 {
            None
        } else {
            Some(read32(&entry[8..12])? as usize)
        };
        Ok(match start {
            None => entry[8..8 + len].to_vec(),
            Some(start) => out
                .get(start..start + len)
                .ok_or_else(|| invalid("照片时间字段越界"))?
                .to_vec(),
        })
    };
    let ascii = |entry: &Vec<u8>| -> Result<String> {
        let raw = value(entry, 2, 1)?;
        Ok(std::str::from_utf8(&raw)
            .map_err(|_| invalid("照片时间字符无效"))?
            .trim_end_matches('\0')
            .to_string())
    };
    let mut time_values = Vec::new();
    let mut gps_time = None;
    let mut time_offsets = Vec::new();
    if let Some(rule) = &info.time_adjustment {
        for (group, entries, tags) in [
            (0, &root, vec![306]),
            (1, &exif, vec![36867, 36868]),
            (2, &thumbnail, vec![306]),
        ] {
            for tag in tags {
                if group == 2 && !entries.contains_key(&tag) {
                    continue;
                }
                let original = entries
                    .get(&tag)
                    .and_then(|entry| ascii(entry).ok())
                    .unwrap_or_default();
                let offset_tag = match (group, tag) {
                    (0, 306) => Some(36880),
                    (1, 36867) => Some(36881),
                    (1, 36868) => Some(36882),
                    _ => None,
                };
                let source_offset = offset_tag
                    .or_else(|| (group == 2).then_some(36880))
                    .and_then(|tag| exif.get(&tag))
                    .and_then(|e| ascii(e).ok())
                    .and_then(|v| crate::photo_time::parse_offset(&v));
                let adjusted = rule.capture(
                    chrono::NaiveDateTime::parse_from_str(&original, "%Y:%m:%d %H:%M:%S").ok(),
                    source_offset,
                )?;
                if let Some(tag) = offset_tag {
                    time_offsets.push((tag, adjusted.format("%:z").to_string()));
                }
                time_values.push((group, tag, adjusted.format("%Y:%m:%d %H:%M:%S").to_string()));
            }
        }
        let original_gps = (|| -> Option<(chrono::NaiveDateTime, Vec<u8>)> {
            let date = gps.get(&29)?;
            let time = gps.get(&7)?;
            let date = chrono::NaiveDate::parse_from_str(&ascii(date).ok()?, "%Y:%m:%d").ok()?;
            let raw = value(time, 5, 8).ok()?;
            if raw.len() != 24 {
                return None;
            }
            let mut components = Vec::new();
            for v in raw.chunks_exact(8) {
                let n = read32(&v[..4]).ok()?;
                let d = read32(&v[4..]).ok()?;
                if d == 0 {
                    return None;
                }
                components.push(f64::from(n) / f64::from(d));
            }
            if components[0].fract() != 0.
                || components[1].fract() != 0.
                || !(0. ..60.).contains(&components[2])
            {
                return None;
            }
            let stamp = date.and_hms_opt(
                components[0] as u32,
                components[1] as u32,
                components[2].floor() as u32,
            )?;
            Some((stamp, raw[16..24].to_vec()))
        })();
        let (stamp, seconds) = original_gps.unwrap_or_else(|| {
            let fallback = rule.fallback.naive_utc();
            let mut seconds = Vec::new();
            seconds.extend(long(chrono::Timelike::second(&fallback)));
            seconds.extend(long(1));
            (fallback, seconds)
        });
        let adjusted = rule.apply(stamp)?;
        let mut time = Vec::new();
        for number in [
            chrono::Timelike::hour(&adjusted),
            chrono::Timelike::minute(&adjusted),
        ] {
            time.extend(long(number));
            time.extend(long(1));
        }
        time.extend(seconds);
        gps_time = Some((adjusted.format("%Y:%m:%d").to_string(), time));
    }

    // Only append new values/directories; MakerNotes, thumbnails and EXIF remain in place.
    let field = |out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, data: Vec<u8>| {
        let mut e = Vec::new();
        e.extend(word(tag));
        e.extend(word(kind));
        e.extend(long(count));
        if data.len() <= 4 {
            e.extend(&data);
            e.resize(12, 0);
        } else {
            if out.len() % 2 != 0 {
                out.push(0);
            }
            e.extend(long(out.len() as u32));
            out.extend(data);
        }
        e
    };
    let rational = |value: f64| {
        let mut b = Vec::new();
        b.extend(long((value * 1_000_000.).round() as u32));
        b.extend(long(1_000_000));
        b
    };
    let dms = |v: f64| {
        let v = v.abs();
        let d = v.floor();
        let m = ((v - d) * 60.).floor();
        let sec = ((v - d) * 60. - m) * 60.;
        let mut b = Vec::new();
        for n in [d, m, sec] {
            b.extend(rational(n));
        }
        b
    };
    for (tag, value) in [
        (1, if info.latitude < 0. { "S" } else { "N" }),
        (3, if info.longitude < 0. { "W" } else { "E" }),
    ] {
        gps.insert(
            tag,
            field(&mut out, tag, 2, 2, vec![value.as_bytes()[0], 0]),
        );
    }
    for (tag, value) in [(2, info.latitude), (4, info.longitude)] {
        gps.insert(tag, field(&mut out, tag, 5, 3, dms(value)));
    }
    gps.entry(0)
        .or_insert_with(|| field(&mut out, 0, 1, 4, vec![2, 3, 0, 0]));
    gps.insert(
        5,
        field(&mut out, 5, 1, 1, vec![u8::from(info.altitude < 0.)]),
    );
    // Centimetre precision with sufficient numerator range for terrain elevations.
    let mut altitude = Vec::new();
    altitude.extend(long((info.altitude.abs() * 100.).round() as u32));
    altitude.extend(long(100));
    gps.insert(6, field(&mut out, 6, 5, 1, altitude));
    let append =
        |out: &mut Vec<u8>, entries: BTreeMap<u16, Vec<u8>>, next: [u8; 4]| -> Result<u32> {
            if entries.len() > 1024 {
                return Err(invalid("EXIF 字段过多"));
            }
            if out.len() % 2 != 0 {
                out.push(0);
            }
            let offset = out.len() as u32;
            out.extend(word(entries.len() as u16));
            for e in entries.into_values() {
                out.extend(e);
            }
            out.extend(next);
            Ok(offset)
        };
    if info.time_adjustment.is_some() {
        for (group, tag, stamp) in time_values {
            let mut data = stamp.into_bytes();
            data.push(0);
            let entry = field(&mut out, tag, 2, data.len() as u32, data);
            match group {
                0 => {
                    root.insert(tag, entry);
                }
                1 => {
                    exif.insert(tag, entry);
                }
                _ => {
                    thumbnail.insert(tag, entry);
                }
            }
        }
        for (tag, offset) in time_offsets {
            let mut data = offset.into_bytes();
            data.push(0);
            exif.insert(tag, field(&mut out, tag, 2, data.len() as u32, data));
        }
        if let Some((date, time)) = gps_time {
            let mut date = date.into_bytes();
            date.push(0);
            gps.insert(29, field(&mut out, 29, 2, date.len() as u32, date));
            gps.insert(7, field(&mut out, 7, 5, 3, time));
        }
        if !exif.is_empty() {
            let offset = append(&mut out, exif, exif_next)?;
            root.insert(34665, field(&mut out, 34665, 4, 1, long(offset).to_vec()));
        }
        if !thumbnail.is_empty() {
            next = long(append(&mut out, thumbnail, thumbnail_next)?);
        }
    }
    let gps_offset = append(&mut out, gps, gps_next)?;
    root.insert(
        34853,
        field(&mut out, 34853, 4, 1, long(gps_offset).to_vec()),
    );
    let mut software = info.software.as_bytes().to_vec();
    software.push(0);
    root.insert(
        305,
        field(&mut out, 305, 2, software.len() as u32, software),
    );
    let offset = append(&mut out, root, next)?;
    out[4..8].copy_from_slice(&long(offset));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_original_without_leaving_outputs_and_rejects_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        image::RgbImage::new(10, 8).save(&path).unwrap();
        let pixels = image::open(&path).unwrap().to_rgb8();
        let mut info = PhoneMetadata {
            latitude: 48.,
            longitude: 2.,
            altitude: 120.,
            software: "18.7.8".into(),
            timezone: None,
            time_adjustment: None,
        };
        update_in_place(&path, &info).unwrap();
        assert_eq!(image::open(&path).unwrap().to_rgb8(), pixels);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let before = std::fs::read(&path).unwrap();
        info.latitude = f64::NAN;
        assert!(update_in_place(&path, &info).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    #[test]
    fn preserves_big_endian_root_and_existing_payload() {
        let bytes = b"MM\0\x2a\0\0\0\x08\0\0\0\0\0\0";
        let info = PhoneMetadata {
            latitude: 1.,
            longitude: -2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: None,
        };
        let updated = enrich_tiff(bytes, &info).unwrap();
        assert_eq!(&updated[..4], &bytes[..4]);
        assert_eq!(&updated[8..bytes.len()], &bytes[8..]);
        let root = u32::from_be_bytes(updated[4..8].try_into().unwrap()) as usize;
        assert_eq!(
            u16::from_be_bytes(updated[root..root + 2].try_into().unwrap()),
            2
        );
    }
}
