//! Bounded JPEG/PNG container rewriting and classic TIFF/EXIF dictionaries.
use super::*;
use std::collections::BTreeMap;
#[derive(Clone)]
struct Field {
    kind: u16,
    count: u32,
    data: Vec<u8>,
}
type Fields = BTreeMap<u16, Field>;
#[derive(Default)]
struct Tiff {
    root: Fields,
    exif: Fields,
    gps: Fields,
    interop: Fields,
    thumbnail: Fields,
    thumbnail_bytes: Vec<u8>,
}
impl Tiff {
    fn read(bytes: &[u8], allow_clear_capture: bool) -> Result<Self> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let le = match bytes.get(..2) {
            Some(b"II") => true,
            Some(b"MM") => false,
            _ => return Err(invalid("EXIF 字节序无效")),
        };
        let u16at = |n: usize| -> Result<u16> {
            let a: [u8; 2] = bytes
                .get(n..n + 2)
                .ok_or_else(|| invalid("EXIF 越界"))?
                .try_into()
                .unwrap();
            Ok(if le {
                u16::from_le_bytes(a)
            } else {
                u16::from_be_bytes(a)
            })
        };
        let u32at = |n: usize| -> Result<u32> {
            let a: [u8; 4] = bytes
                .get(n..n + 4)
                .ok_or_else(|| invalid("EXIF 越界"))?
                .try_into()
                .unwrap();
            Ok(if le {
                u32::from_le_bytes(a)
            } else {
                u32::from_be_bytes(a)
            })
        };
        if u16at(2)? != 42 {
            return Err(invalid("不支持此 TIFF 格式"));
        }
        let directory = |offset: usize| -> Result<Fields> {
            let mut fields = Fields::new();
            if offset == 0 {
                return Ok(fields);
            }
            let count = u16at(offset)? as usize;
            if count > 1024 {
                return Err(invalid("EXIF 字段过多"));
            }
            for i in 0..count {
                let p = offset + 2 + 12 * i;
                let tag = u16at(p)?;
                let kind = u16at(p + 2)?;
                let count = u32at(p + 4)?;
                let width = match kind {
                    1 | 2 | 6 | 7 => 1,
                    3 | 8 => 2,
                    4 | 9 | 11 => 4,
                    5 | 10 | 12 => 8,
                    _ => return Err(invalid("EXIF 类型不支持")),
                };
                let len = (count as usize)
                    .checked_mul(width)
                    .filter(|n| *n <= 16 * 1024 * 1024)
                    .ok_or_else(|| invalid("EXIF 过大"))?;
                let start = if len <= 4 {
                    p + 8
                } else {
                    u32at(p + 8)? as usize
                };
                let mut data = bytes
                    .get(start..start + len)
                    .ok_or_else(|| invalid("EXIF 值越界"))?
                    .to_vec();
                if !le && kind != 2 && kind != 7 && width > 1 {
                    let unit = if kind == 5 || kind == 10 { 4 } else { width };
                    for part in data.chunks_mut(unit) {
                        part.reverse();
                    }
                }
                fields.insert(tag, Field { kind, count, data });
            }
            Ok(fields)
        };
        let mut root = directory(u32at(4)? as usize)?;
        let pointer = |f: Option<Field>| -> Result<usize> {
            match f {
                None => Ok(0),
                Some(f) if f.data.len() == 4 => {
                    Ok(u32::from_le_bytes(f.data.try_into().unwrap()) as usize)
                }
                _ => Err(invalid("EXIF 子目录指针无效")),
            }
        };
        let mut exif = directory(pointer(root.remove(&34665))?)?;
        let gps = directory(pointer(root.remove(&34853))?)?;
        if exif.contains_key(&37500) && !allow_clear_capture {
            return Err(invalid(
                "图片含不可安全重定位的 MakerNote；请保留原图直接上传，或选择清理拍摄参数",
            ));
        }
        exif.remove(&37500);
        let interop = directory(pointer(exif.remove(&40965))?)?;
        let root_offset = u32at(4)? as usize;
        let root_count = u16at(root_offset)? as usize;
        let next = u32at(root_offset + 2 + 12 * root_count)? as usize;
        let mut thumbnail = directory(next)?;
        let thumbnail_bytes = if let Some(offset) = thumbnail.remove(&513) {
            let start = pointer(Some(offset))?;
            let length = pointer(thumbnail.remove(&514))?;
            bytes
                .get(start..start + length)
                .ok_or_else(|| invalid("EXIF 缩略图越界"))?
                .to_vec()
        } else {
            Vec::new()
        };
        Ok(Self {
            root,
            exif,
            gps,
            interop,
            thumbnail,
            thumbnail_bytes,
        })
    }

    fn encode(mut self) -> Vec<u8> {
        let mut b = b"II\x2a\0\0\0\0\0".to_vec();
        fn directory(b: &mut Vec<u8>, fields: &Fields) -> u32 {
            if b.len() % 2 != 0 {
                b.push(0);
            }
            let start = b.len();
            b.extend((fields.len() as u16).to_le_bytes());
            b.resize(b.len() + 12 * fields.len() + 4, 0);
            for (i, (tag, f)) in fields.iter().enumerate() {
                let p = start + 2 + 12 * i;
                b[p..p + 2].copy_from_slice(&tag.to_le_bytes());
                b[p + 2..p + 4].copy_from_slice(&f.kind.to_le_bytes());
                b[p + 4..p + 8].copy_from_slice(&f.count.to_le_bytes());
                if f.data.len() <= 4 {
                    b[p + 8..p + 8 + f.data.len()].copy_from_slice(&f.data);
                } else {
                    if b.len() % 2 != 0 {
                        b.push(0);
                    }
                    let off = b.len() as u32;
                    b.extend(&f.data);
                    b[p + 8..p + 12].copy_from_slice(&off.to_le_bytes());
                }
            }
            start as u32
        }
        if !self.interop.is_empty() {
            let off = directory(&mut b, &self.interop);
            self.exif.insert(40965, long(off));
        }
        let thumbnail = if !self.thumbnail_bytes.is_empty() {
            let offset = b.len() as u32;
            let length = self.thumbnail_bytes.len() as u32;
            b.extend(&self.thumbnail_bytes);
            self.thumbnail.insert(513, long(offset));
            self.thumbnail.insert(514, long(length));
            Some(directory(&mut b, &self.thumbnail))
        } else {
            None
        };
        for (tag, fields) in [(34665, &self.exif), (34853, &self.gps)] {
            if !fields.is_empty() {
                let off = directory(&mut b, fields);
                self.root.insert(tag, long(off));
            }
        }
        let off = directory(&mut b, &self.root);
        if let Some(thumbnail) = thumbnail {
            let next = off as usize + 2 + self.root.len() * 12;
            b[next..next + 4].copy_from_slice(&thumbnail.to_le_bytes());
        }
        b[4..8].copy_from_slice(&off.to_le_bytes());
        b
    }
}
fn text(s: &str) -> Field {
    let mut data = s.as_bytes().to_vec();
    data.push(0);
    Field {
        kind: 2,
        count: data.len() as u32,
        data,
    }
}
fn short(v: u16) -> Field {
    Field {
        kind: 3,
        count: 1,
        data: v.to_le_bytes().to_vec(),
    }
}
fn long(v: u32) -> Field {
    Field {
        kind: 4,
        count: 1,
        data: v.to_le_bytes().to_vec(),
    }
}
fn rational(a: u32, b: u32) -> Field {
    Field {
        kind: 5,
        count: 1,
        data: [a.to_le_bytes(), b.to_le_bytes()].concat(),
    }
}
fn dms(v: f64) -> Field {
    let v = v.abs();
    let deg = v.floor();
    let min = ((v - deg) * 60.).floor();
    let sec = (((v - deg) * 60. - min) * 60. * 1_000_000.).round() as u32;
    Field {
        kind: 5,
        count: 3,
        data: [
            rational(deg as u32, 1).data,
            rational(min as u32, 1).data,
            rational(sec, 1_000_000).data,
        ]
        .concat(),
    }
}
#[derive(Clone)]
struct Part {
    kind: Vec<u8>,
    data: Vec<u8>,
    raw: Vec<u8>,
}
pub(super) struct Container {
    png: bool,
    parts: Vec<Part>,
    tail: Vec<u8>,
    tiff: Vec<u8>,
}
impl Container {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
        let mut parts = Vec::new();
        let mut tiff = Vec::new();
        let mut tail = Vec::new();
        if png {
            let mut i = 8;
            while i < bytes.len() {
                let n = u32::from_be_bytes(
                    bytes
                        .get(i..i + 4)
                        .ok_or_else(|| invalid("PNG 截断"))?
                        .try_into()
                        .unwrap(),
                ) as usize;
                let raw = bytes
                    .get(i..i + 12 + n)
                    .ok_or_else(|| invalid("PNG 数据越界"))?;
                let kind = raw[4..8].to_vec();
                let data = raw[8..8 + n].to_vec();
                if kind == b"eXIf" {
                    if !tiff.is_empty() {
                        return Err(invalid("图片有多个 EXIF 容器"));
                    }
                    tiff = data.clone();
                }
                parts.push(Part {
                    kind,
                    data,
                    raw: raw.to_vec(),
                });
                i += 12 + n;
            }
            if parts.last().is_none_or(|p| p.kind != b"IEND") {
                return Err(invalid("PNG 缺少结束标记"));
            }
        } else {
            if !bytes.starts_with(b"\xff\xd8") {
                return Err(invalid("仅支持 JPEG 和 PNG 文件内容"));
            }
            let mut i = 2;
            while i < bytes.len() {
                let start = i;
                if bytes[i] != 255 {
                    return Err(invalid("JPEG 标记无效"));
                }
                while bytes.get(i) == Some(&255) {
                    i += 1;
                }
                let marker = *bytes.get(i).ok_or_else(|| invalid("JPEG 截断"))?;
                i += 1;
                if marker == 0xda || marker == 0xd9 {
                    tail = bytes[start..].to_vec();
                    break;
                }
                let n = u16::from_be_bytes(
                    bytes
                        .get(i..i + 2)
                        .ok_or_else(|| invalid("JPEG 截断"))?
                        .try_into()
                        .unwrap(),
                ) as usize;
                if n < 2 {
                    return Err(invalid("JPEG 长度无效"));
                }
                let data = bytes
                    .get(i + 2..i + n)
                    .ok_or_else(|| invalid("JPEG 数据越界"))?
                    .to_vec();
                if marker == 0xe1 && data.starts_with(b"Exif\0\0") {
                    if !tiff.is_empty() {
                        return Err(invalid("图片有多个 EXIF 容器"));
                    }
                    tiff = data[6..].to_vec();
                }
                parts.push(Part {
                    kind: vec![marker],
                    data,
                    raw: bytes[start..i + n].to_vec(),
                });
                i += n;
            }
            if tail.is_empty() {
                return Err(invalid("JPEG 缺少图像数据"));
            }
        }
        Ok(Self {
            png,
            parts,
            tail,
            tiff,
        })
    }
}
fn contains(bytes: &[u8], s: &[u8]) -> bool {
    bytes.windows(s.len()).any(|w| w == s)
}
fn excluded(p: &Part, png: bool, s: &Settings) -> bool {
    if png {
        p.kind == b"eXIf"
            || (s.clean_c2pa && p.kind == b"caBX")
            || (s.clean_xmp
                && [b"iTXt".as_slice(), b"tEXt", b"zTXt"].contains(&p.kind.as_slice())
                && contains(&p.data, b"XML:com.adobe.xmp"))
    } else {
        (p.kind == [0xe1] && p.data.starts_with(b"Exif\0\0"))
            || (s.clean_c2pa && p.kind == [0xeb] && p.data.starts_with(b"JP"))
            || (s.clean_xmp
                && p.kind == [0xe1]
                && (p.data.starts_with(b"http://ns.adobe.com/xap/")
                    || p.data.starts_with(b"http://ns.adobe.com/xmp/")))
    }
}
pub(super) fn rewrite(
    encoded: &[u8],
    original: &Container,
    s: &Settings,
    identity: Option<&Identity>,
    r: &Resolved,
) -> Result<Vec<u8>> {
    let target = Container::read(encoded)?;
    if s.images && target.png != original.png {
        let has_c2pa = original
            .parts
            .iter()
            .any(|p| p.kind == b"caBX" || (p.kind == [0xeb] && p.data.starts_with(b"JP")));
        let has_xmp = original.parts.iter().any(|p| {
            contains(&p.data, b"XML:com.adobe.xmp")
                || p.data.starts_with(b"http://ns.adobe.com/xap/")
                || p.data.starts_with(b"http://ns.adobe.com/xmp/")
        });
        if has_c2pa && !s.clean_c2pa {
            return Err(invalid(
                "跨格式转换无法保留原 C2PA 容器；请选择保留原格式或清理 C2PA",
            ));
        }
        if has_xmp && !s.clean_xmp {
            return Err(invalid(
                "跨格式转换无法保留原 XMP 容器；请选择保留原格式或清理 XMP",
            ));
        }
        if original
            .parts
            .iter()
            .any(|p| p.kind == [0xed] && !p.data.is_empty())
        {
            return Err(invalid("此图片含 IPTC 附件，请保留原格式处理"));
        }
    }
    let unchanged_tiff = !s.metadata && !s.clean_gps && !s.clean_capture && !s.images;
    let mut t = if unchanged_tiff {
        Tiff::default()
    } else {
        Tiff::read(&original.tiff, s.clean_capture)?
    };
    if s.metadata {
        let id = identity.ok_or_else(|| invalid("未取得当前 Active 环境指纹"))?;
        if id.model.is_empty() || id.software.is_empty() || id.idfv.is_empty() {
            return Err(invalid("当前环境指纹不完整"));
        }
        t.root.insert(271, text("Apple"));
        t.root.insert(272, text(&id.model));
        t.root.insert(305, text(&id.software));
        // IDFV seeds batch resolution; it is not a camera identifier/EXIF field.
        t.exif.insert(34855, short(r.iso));
        t.exif.insert(33434, rational(1, r.shutter));
        t.exif.insert(37383, short(5));
        t.exif.insert(37385, short(16));
        t.exif.insert(41987, short(0));
        // Only this verified camera profile is currently defined; don't invent other lenses.
        if id.model == "iPhone 13" || id.model == "iPhone14,5" {
            t.exif.insert(33437, rational(8, 5));
            t.exif.insert(37386, rational(51, 10));
            t.exif.insert(41989, short(26));
            t.exif.insert(42035, text("Apple"));
            t.exif
                .insert(42036, text("iPhone 13 back dual wide camera 5.1mm f/1.6"));
        }
        if let Some(stamp) = &r.timestamp {
            t.root.insert(306, text(stamp));
            for tag in [36867, 36868] {
                t.exif.insert(tag, text(stamp));
            }
            for tag in [36880, 36881, 36882] {
                t.exif.insert(tag, text(&s.utc_offset));
            }
        }
        if let Some((lat, lon)) = s.gps()? {
            t.gps.clear();
            t.gps.insert(1, text(if lat < 0. { "S" } else { "N" }));
            t.gps.insert(2, dms(lat));
            t.gps.insert(3, text(if lon < 0. { "W" } else { "E" }));
            t.gps.insert(4, dms(lon));
        }
    }
    if s.clean_gps {
        t.gps.clear();
    }
    if s.clean_capture {
        t.exif.clear();
        t.interop.clear();
        for tag in [271, 272, 305, 306] {
            t.root.remove(&tag);
        }
    }
    if s.images {
        t.thumbnail.clear();
        t.thumbnail_bytes.clear();
        t.root.insert(274, short(1));
        let image = image::ImageReader::new(std::io::Cursor::new(encoded))
            .with_guessed_format()?
            .into_dimensions()?;
        t.exif.insert(40962, long(image.0));
        t.exif.insert(40963, long(image.1));
    }
    let tiff = if unchanged_tiff {
        original.tiff.clone()
    } else {
        t.encode()
    };
    let mut out = if target.png {
        b"\x89PNG\r\n\x1a\n".to_vec()
    } else {
        b"\xff\xd8".to_vec()
    };
    let insert = |out: &mut Vec<u8>| -> Result<()> {
        if tiff.is_empty() {
            return Ok(());
        }
        if target.png {
            out.extend((tiff.len() as u32).to_be_bytes());
            out.extend(b"eXIf");
            out.extend(&tiff);
            let mut h = crc32fast::Hasher::new();
            h.update(b"eXIf");
            h.update(&tiff);
            out.extend(h.finalize().to_be_bytes());
        } else {
            let n =
                u16::try_from(tiff.len() + 8).map_err(|_| invalid("EXIF 超过 JPEG 容器上限"))?;
            out.extend(b"\xff\xe1");
            out.extend(n.to_be_bytes());
            out.extend(b"Exif\0\0");
            out.extend(&tiff);
        }
        Ok(())
    };
    if !target.png {
        insert(&mut out)?;
    }
    let mut inserted = false;
    for p in &target.parts {
        if target.png && p.kind == b"IDAT" && !inserted {
            insert(&mut out)?;
            inserted = true;
        }
        if !excluded(p, target.png, s) {
            out.extend(&p.raw);
        }
    }
    if s.images && target.png == original.png {
        let preserved: Vec<_> = original
            .parts
            .iter()
            .filter(|p| {
                if target.png {
                    [b"iTXt".as_slice(), b"tEXt", b"zTXt", b"caBX"].contains(&p.kind.as_slice())
                } else {
                    p.kind
                        .first()
                        .is_some_and(|k| matches!(k, 0xe1 | 0xeb | 0xed | 0xfe))
                }
            })
            .filter(|p| !excluded(p, target.png, s))
            .collect();
        // Ancillary data must precede IDAT in PNG; JPEG metadata precedes SOS.
        if target.png && !preserved.is_empty() {
            let parsed = Container::read(&out)?;
            out = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut inserted = false;
            for p in parsed.parts {
                if p.kind == b"IDAT" && !inserted {
                    for extra in &preserved {
                        out.extend(&extra.raw);
                    }
                    inserted = true;
                }
                out.extend(&p.raw);
            }
        } else {
            for p in preserved {
                out.extend(&p.raw);
            }
        }
    }
    out.extend(&target.tail);
    // Re-encoding intentionally drops unsupported opaque attachments. For unchanged
    // images the original container parts survive except explicitly removed metadata.
    Ok(out)
}

/// Preserve compressed pixels and all non-target metadata containers.
pub(crate) fn enrich(data: &[u8], info: &crate::phone_metadata::PhoneMetadata) -> Result<Vec<u8>> {
    let mut original = Container::read(data)?;
    if original
        .parts
        .iter()
        .any(|p| p.kind == [0xe2] && p.data.starts_with(b"MPF\0"))
    {
        return Err(invalid("暂不支持带 MPF 多图/HDR 附件的 JPEG 元数据更新"));
    }
    original.tiff = crate::phone_metadata::enrich_tiff(&original.tiff, info)?;
    let settings = Settings {
        metadata: false,
        images: false,
        clean_c2pa: false,
        ..Settings::default()
    };
    let output = rewrite(
        data,
        &original,
        &settings,
        None,
        &resolve(&settings, 0, None),
    )?;
    match &info.time_adjustment {
        Some(rule) => adjust_container_times(&output, rule),
        None => Ok(output),
    }
}

fn adjust_container_times(
    data: &[u8],
    rule: &crate::photo_time::TimeAdjustment,
) -> Result<Vec<u8>> {
    use std::io::{Read, Write};
    let container = Container::read(data)?;
    let mut out = if container.png {
        b"\x89PNG\r\n\x1a\n".to_vec()
    } else {
        b"\xff\xd8".to_vec()
    };
    for part in container.parts {
        let mut updated = part.data.clone();
        if !container.png && part.kind == [0xe1] {
            let header = b"http://ns.adobe.com/xap/1.0/\0";
            if let Some(xml) = part.data.strip_prefix(header) {
                updated = header.to_vec();
                updated.extend(crate::photo_time::adjust_xmp(xml, rule)?);
            }
        } else if !container.png && part.kind == [0xed] {
            updated = crate::photo_time::adjust_photoshop(&part.data, rule)?;
        } else if container.png && part.kind == b"iTXt" {
            let header = b"XML:com.adobe.xmp\0";
            if let Some(body) = part.data.strip_prefix(header) {
                // compression flag/method, language tag, translated keyword, XML.
                if body.len() >= 4 {
                    if let Some(language_end) =
                        body[2..].iter().position(|b| *b == 0).map(|n| n + 2)
                    {
                        if let Some(keyword_end) = body[language_end + 1..]
                            .iter()
                            .position(|b| *b == 0)
                            .map(|n| n + language_end + 1)
                        {
                            let start = keyword_end + 1;
                            let xml = if body[0] == 1 && body[1] == 0 {
                                let mut bytes = Vec::new();
                                let decoder = flate2::read::ZlibDecoder::new(&body[start..]);
                                if decoder
                                    .take(16 * 1024 * 1024 + 1)
                                    .read_to_end(&mut bytes)
                                    .is_ok()
                                    && bytes.len() <= 16 * 1024 * 1024
                                {
                                    Some(bytes)
                                } else {
                                    None
                                }
                            } else if body[0] == 0 {
                                Some(body[start..].to_vec())
                            } else {
                                None
                            };
                            if let Some(xml) = xml {
                                let xml = crate::photo_time::adjust_xmp(&xml, rule)?;
                                let encoded = if body[0] == 1 {
                                    let mut encoder = flate2::write::ZlibEncoder::new(
                                        Vec::new(),
                                        flate2::Compression::default(),
                                    );
                                    encoder.write_all(&xml)?;
                                    encoder.finish()?
                                } else {
                                    xml
                                };
                                updated = part.data[..header.len() + start].to_vec();
                                updated.extend(encoded);
                            }
                        }
                    }
                }
            }
        } else if container.png && part.kind == b"tIME" && part.data.len() == 7 {
            let b = &part.data;
            let stamp = chrono::NaiveDate::from_ymd_opt(
                i32::from(u16::from_be_bytes([b[0], b[1]])),
                u32::from(b[2]),
                u32::from(b[3]),
            )
            .and_then(|d| d.and_hms_opt(u32::from(b[4]), u32::from(b[5]), u32::from(b[6])))
            .unwrap_or_else(|| rule.fallback.naive_utc());
            let stamp = rule.apply(stamp)?;
            updated = (chrono::Datelike::year(&stamp) as u16)
                .to_be_bytes()
                .to_vec();
            updated.extend([
                chrono::Datelike::month(&stamp) as u8,
                chrono::Datelike::day(&stamp) as u8,
                chrono::Timelike::hour(&stamp) as u8,
                chrono::Timelike::minute(&stamp) as u8,
                chrono::Timelike::second(&stamp) as u8,
            ]);
        }
        if updated == part.data {
            out.extend(part.raw);
        } else if container.png {
            out.extend((updated.len() as u32).to_be_bytes());
            out.extend(&part.kind);
            out.extend(&updated);
            let mut crc = crc32fast::Hasher::new();
            crc.update(&part.kind);
            crc.update(&updated);
            out.extend(crc.finalize().to_be_bytes());
        } else {
            let length = u16::try_from(updated.len() + 2)
                .map_err(|_| invalid("时间元数据超过 JPEG 容器上限"))?;
            out.extend([255, part.kind[0]]);
            out.extend(length.to_be_bytes());
            out.extend(updated);
        }
    }
    out.extend(container.tail);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn location_timezone_writes_all_three_offsets_and_keeps_gps_utc() {
        for (date, expected, offset) in [
            ("2024:01:15", "2024:01:14 21:12:34", "+01:00"),
            ("2024:07:15", "2024:07:14 22:12:34", "+02:00"),
        ] {
            let timezone = crate::photo_time::PhotoTimezone::from_name("Europe/Paris");
            let mut t = Tiff::default();
            t.root.insert(306, text(&format!("{date} 20:12:34")));
            for tag in [36867, 36868] {
                t.exif.insert(tag, text(&format!("{date} 20:12:34")));
            }
            for tag in [36880, 36881, 36882] {
                t.exif.insert(tag, text("+08:00"));
            }
            t.gps.insert(29, text(date));
            t.gps.insert(
                7,
                Field {
                    kind: 5,
                    count: 3,
                    data: [
                        rational(12, 1).data,
                        rational(12, 1).data,
                        rational(34, 1).data,
                    ]
                    .concat(),
                },
            );
            let info = crate::phone_metadata::PhoneMetadata {
                latitude: 48.,
                longitude: 2.,
                altitude: 20.,
                software: "18.7".into(),
                timezone,
                time_adjustment: Some(crate::photo_time::TimeAdjustment {
                    timezone,
                    ..crate::photo_time::TimeAdjustment::default()
                }),
            };
            let parsed = Tiff::read(
                &crate::phone_metadata::enrich_tiff(&t.encode(), &info).unwrap(),
                false,
            )
            .unwrap();
            assert_eq!(parsed.root[&306].data, format!("{expected}\0").as_bytes());
            for tag in [36867, 36868] {
                assert_eq!(parsed.exif[&tag].data, format!("{expected}\0").as_bytes());
            }
            for tag in [36880, 36881, 36882] {
                assert_eq!(parsed.exif[&tag].data, format!("{offset}\0").as_bytes());
            }
            assert_eq!(&parsed.gps[&7].data[..8], rational(20, 1).data);
        }
    }
    #[test]
    fn png_compressed_xmp_and_modification_time_follow_rule_without_pixel_changes() {
        use std::io::{Read, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        image::RgbImage::new(8, 6).save(&path).unwrap();
        let data = std::fs::read(&path).unwrap();
        let xml =
            br#"<r xmlns:t="http://ns.adobe.com/xap/1.0/" t:CreateDate="2024-03-01T01:02:03Z"/>"#;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(xml).unwrap();
        let mut xmp = b"XML:com.adobe.xmp\0\x01\0\0\0".to_vec();
        xmp.extend(encoder.finish().unwrap());
        let chunk = |kind: &[u8], value: &[u8]| {
            let mut out = (value.len() as u32).to_be_bytes().to_vec();
            out.extend(kind);
            out.extend(value);
            let mut crc = crc32fast::Hasher::new();
            crc.update(kind);
            crc.update(value);
            out.extend(crc.finalize().to_be_bytes());
            out
        };
        let mut original = data[..data.len() - 12].to_vec();
        original.extend(chunk(b"iTXt", &xmp));
        original.extend(chunk(b"tIME", &[7, 232, 3, 1, 20, 12, 34]));
        original.extend(&data[data.len() - 12..]);
        let info = crate::phone_metadata::PhoneMetadata {
            latitude: 1.,
            longitude: 2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: Some(crate::photo_time::TimeAdjustment::default()),
        };
        let output = enrich(&original, &info).unwrap();
        assert_eq!(
            image::load_from_memory(&original).unwrap().to_rgb8(),
            image::load_from_memory(&output).unwrap().to_rgb8()
        );
        let parsed = Container::read(&output).unwrap();
        assert_eq!(
            parsed
                .parts
                .iter()
                .find(|p| p.kind == b"tIME")
                .unwrap()
                .data,
            [7, 232, 3, 1, 4, 12, 34]
        );
        let xmp = &parsed
            .parts
            .iter()
            .find(|p| p.kind == b"iTXt")
            .unwrap()
            .data;
        let mut xml = String::new();
        flate2::read::ZlibDecoder::new(&xmp[b"XML:com.adobe.xmp\0\x01\0\0\0".len()..])
            .read_to_string(&mut xml)
            .unwrap();
        assert!(xml.contains("2024-02-29T09:02:03Z"));
    }
    #[test]
    fn time_rule_updates_existing_fields_and_fills_missing_gps_from_computer_utc() {
        use crate::photo_time::TimeAdjustment;
        let fallback = chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap();
        let rule = TimeAdjustment {
            fallback,
            ..TimeAdjustment::default()
        };
        let mut info = crate::phone_metadata::PhoneMetadata {
            latitude: 48.,
            longitude: 2.,
            altitude: 100.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: Some(rule),
        };
        let mut t = Tiff::default();
        t.root.insert(306, text("2024:03:01 01:02:03"));
        t.exif.insert(36867, text("2024:03:01 20:04:05"));
        t.exif.insert(36868, text("invalid"));
        t.exif.insert(36881, text("+01:00"));
        t.exif.insert(37521, text("123"));
        t.exif.insert(
            37500,
            Field {
                kind: 7,
                count: 20,
                data: vec![99; 20],
            },
        );
        t.gps.insert(29, text("2020:01:01")); // Incomplete GPS pair must fall back, not abort.
        let old = t.encode();
        let updated = crate::phone_metadata::enrich_tiff(&old, &info).unwrap();
        assert_eq!(&updated[8..old.len()], &old[8..]);
        let parsed = Tiff::read(&updated, true).unwrap();
        assert_eq!(parsed.root[&306].data, b"2024:02:29 09:02:03\0");
        assert_eq!(parsed.exif[&36867].data, b"2024:03:01 04:04:05\0");
        assert_eq!(parsed.exif[&36868].data, b"2025:12:31 02:13:14\0");
        assert_eq!(parsed.exif[&36882].data, b"+00:00\0");
        assert_eq!(parsed.exif[&36881].data, b"+01:00\0");
        assert_eq!(parsed.exif[&37521].data, b"123\0");
        assert_eq!(parsed.gps[&29].data, b"2025:12:31\0");
        assert_eq!(&parsed.gps[&7].data[..8], rational(2, 1).data);
        let empty = crate::phone_metadata::enrich_tiff(&[], &info).unwrap();
        let parsed = Tiff::read(&empty, false).unwrap();
        for tag in [36867, 36868] {
            assert_eq!(parsed.exif[&tag].data, b"2025:12:31 02:13:14\0");
        }
        for tag in [36880, 36881, 36882] {
            assert_eq!(parsed.exif[&tag].data, b"+00:00\0");
        }
        info.time_adjustment = None;
        let unchanged = crate::phone_metadata::enrich_tiff(&old, &info).unwrap();
        assert_eq!(
            Tiff::read(&unchanged, true).unwrap().root[&306].data,
            b"2024:03:01 01:02:03\0"
        );
    }
    #[test]
    fn gps_existing_utc_time_uses_same_rule_and_keeps_fractional_seconds() {
        let mut t = Tiff::default();
        t.gps.insert(29, text("2024:03:01"));
        t.gps.insert(
            7,
            Field {
                kind: 5,
                count: 3,
                data: [
                    rational(20, 1).data,
                    rational(12, 1).data,
                    rational(345, 10).data,
                ]
                .concat(),
            },
        );
        let info = crate::phone_metadata::PhoneMetadata {
            latitude: 1.,
            longitude: 2.,
            altitude: 3.,
            software: "18.7".into(),
            timezone: None,
            time_adjustment: Some(crate::photo_time::TimeAdjustment::default()),
        };
        let parsed = Tiff::read(
            &crate::phone_metadata::enrich_tiff(&t.encode(), &info).unwrap(),
            false,
        )
        .unwrap();
        assert_eq!(parsed.gps[&29].data, b"2024:03:01\0");
        assert_eq!(&parsed.gps[&7].data[..8], rational(4, 1).data);
        assert_eq!(&parsed.gps[&7].data[16..], rational(345, 10).data);
    }
    #[test]
    fn phone_update_keeps_makernote_offsets_pixels_and_capture_fields() {
        let mut t = Tiff::default();
        t.root.insert(272, text("Original camera"));
        t.exif.insert(
            37500,
            Field {
                kind: 7,
                count: 20,
                data: vec![42; 20],
            },
        );
        t.exif.insert(34855, short(640));
        t.exif.insert(36867, text("2024:01:02 03:04:05"));
        t.thumbnail_bytes = b"original thumbnail".to_vec();
        t.gps.insert(
            0,
            Field {
                kind: 1,
                count: 4,
                data: vec![2, 2, 0, 0],
            },
        );
        let old = t.encode();
        let info = crate::phone_metadata::PhoneMetadata {
            latitude: -33.9,
            longitude: 151.2,
            altitude: -12.34,
            software: "18.7.8".into(),
            timezone: None,
            time_adjustment: None,
        };
        let updated = crate::phone_metadata::enrich_tiff(&old, &info).unwrap();
        assert_eq!(&updated[8..old.len()], &old[8..]);
        let parsed = Tiff::read(&updated, true).unwrap();
        assert_eq!(parsed.root[&272].data, b"Original camera\0");
        assert_eq!(parsed.root[&305].data, b"18.7.8\0");
        assert_eq!(parsed.exif[&34855].data, 640u16.to_le_bytes());
        assert_eq!(parsed.exif[&36867].data, b"2024:01:02 03:04:05\0");
        assert_eq!(parsed.thumbnail_bytes, b"original thumbnail");
        assert_eq!(parsed.gps[&5].data, [1]);
        assert_eq!(parsed.gps[&0].data, [2, 2, 0, 0]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        image::RgbImage::new(12, 8).save(&path).unwrap();
        let data = std::fs::read(&path).unwrap();
        let result = enrich(&data, &info).unwrap();
        let before = Container::read(&data).unwrap();
        let after = Container::read(&result).unwrap();
        assert_eq!(before.tail, after.tail);
        let parts = |c: Container| {
            c.parts
                .into_iter()
                .filter(|p| !(p.kind == [0xe1] && p.data.starts_with(b"Exif\0\0")))
                .map(|p| p.raw)
                .collect::<Vec<_>>()
        };
        assert_eq!(parts(before), parts(after));
    }
    #[test]
    fn relocating_standard_directories_preserves_thumbnail_and_interop() {
        let mut t = Tiff::default();
        t.root.insert(271, text("Apple"));
        t.exif.insert(34855, short(125));
        t.interop.insert(1, text("R98"));
        t.thumbnail.insert(259, short(6));
        t.thumbnail_bytes = b"thumbnail-resource".to_vec();
        let bytes = t.encode();
        let restored = Tiff::read(&bytes, false).unwrap();
        assert_eq!(restored.thumbnail_bytes, b"thumbnail-resource");
        assert_eq!(restored.interop.get(&1).unwrap().data, b"R98\0");
        assert_eq!(
            restored.exif.get(&34855).unwrap().data,
            125u16.to_le_bytes()
        );
    }
    #[test]
    fn opaque_makernote_is_never_silently_relocated() {
        let mut t = Tiff::default();
        t.exif.insert(
            37500,
            Field {
                kind: 7,
                count: 4,
                data: vec![1, 2, 3, 4],
            },
        );
        let bytes = t.encode();
        assert!(Tiff::read(&bytes, false).is_err());
        assert!(Tiff::read(&bytes, true).unwrap().exif.get(&37500).is_none());
    }
}
