//! One calendar rule applied independently to existing capture timestamps.
use crate::{Result, invalid};
use chrono::{NaiveDate, NaiveDateTime};

#[derive(Clone, Copy, Debug)]
pub enum DateAdjustment {
    RelativeDays(i32),
    Specified(NaiveDate),
}
#[derive(Clone, Copy, Debug)]
pub struct TimeAdjustment {
    pub date: DateAdjustment,
    pub hours: i32,
    pub fallback: chrono::DateTime<chrono::FixedOffset>,
}
impl Default for TimeAdjustment {
    fn default() -> Self {
        Self {
            date: DateAdjustment::RelativeDays(-1),
            hours: 8,
            fallback: chrono::Local::now().fixed_offset(),
        }
    }
}
impl TimeAdjustment {
    pub fn apply(&self, original: NaiveDateTime) -> Result<NaiveDateTime> {
        let date = match self.date {
            DateAdjustment::RelativeDays(days) => original
                .date()
                .checked_add_signed(chrono::Duration::days(i64::from(days))),
            DateAdjustment::Specified(date) => Some(date),
        }
        .ok_or_else(|| invalid("调整后的日期超出范围"))?;
        let result = date
            .and_time(original.time())
            .checked_add_signed(chrono::Duration::hours(i64::from(self.hours)))
            .ok_or_else(|| invalid("调整后的拍摄时间超出范围"))?;
        if !(1..=9999).contains(&chrono::Datelike::year(&result)) {
            return Err(invalid("照片日期年份须为 1–9999"));
        }
        Ok(result)
    }
    pub(crate) fn exif(&self, stamp: &str) -> Result<String> {
        let original = NaiveDateTime::parse_from_str(stamp, "%Y:%m:%d %H:%M:%S")
            .unwrap_or_else(|_| self.fallback.naive_utc());
        Ok(self
            .apply(original)?
            .format("%Y:%m:%d %H:%M:%S")
            .to_string())
    }
    fn xml_fallback(&self) -> Result<String> {
        Ok(format!(
            "{}Z",
            self.apply(self.fallback.naive_utc())?
                .format("%Y-%m-%dT%H:%M:%S")
        ))
    }
    pub(crate) fn xml(&self, stamp: &str) -> Result<String> {
        // Keep fraction and UTC offset exactly as stored; this is a wall-clock edit.
        if stamp.len() < 19 || !stamp.is_ascii() {
            return self.xml_fallback();
        }
        let separator = stamp.as_bytes()[10];
        let format = match separator {
            b'T' => "%Y-%m-%dT%H:%M:%S",
            b' ' => "%Y-%m-%d %H:%M:%S",
            _ => return self.xml_fallback(),
        };
        let Ok(original) = NaiveDateTime::parse_from_str(&stamp[..19], format) else {
            return self.xml_fallback();
        };
        let suffix = &stamp[19..];
        let valid = regex::Regex::new(r"^(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})?$").unwrap();
        let has_zone = suffix.ends_with('Z') || suffix.contains('+') || suffix.contains('-');
        let zoned = format!("{}T{}{}", &stamp[..10], &stamp[11..19], suffix);
        if has_zone && chrono::DateTime::parse_from_rfc3339(&zoned).is_err() {
            return self.xml_fallback();
        }
        if !valid.is_match(suffix) {
            return self.xml_fallback();
        }
        Ok(format!(
            "{}{}",
            self.apply(original)?.format(format),
            suffix
        ))
    }
}

/// Resolve XMP properties by namespace; preserve all bytes outside changed values.
pub(crate) fn adjust_xmp(bytes: &[u8], rule: &TimeAdjustment) -> Result<Vec<u8>> {
    use quick_xml::{events::Event, name::ResolveResult, reader::NsReader};
    let Ok(xml) = std::str::from_utf8(bytes) else {
        return Ok(bytes.to_vec());
    };
    fn selected(namespace: ResolveResult<'_>, local: &str) -> bool {
        let ResolveResult::Bound(namespace) = namespace else {
            return false;
        };
        match namespace.as_ref() {
            "http://ns.adobe.com/xap/1.0/" => {
                matches!(local, "CreateDate" | "ModifyDate" | "MetadataDate")
            }
            "http://ns.adobe.com/exif/1.0/" => matches!(
                local,
                "DateTimeOriginal" | "DateTimeDigitized" | "GPSDateTime"
            ),
            "http://ns.adobe.com/tiff/1.0/" => local == "DateTime",
            "http://ns.adobe.com/photoshop/1.0/" => local == "DateCreated",
            _ => false,
        }
    }
    let mut reader = NsReader::from_str(xml);
    let mut stack = Vec::new();
    let mut patches: Vec<(usize, usize, String)> = Vec::new();
    loop {
        let before = reader.buffer_position() as usize;
        let Ok(event) = reader.read_event() else {
            return Ok(bytes.to_vec());
        };
        let after = reader.buffer_position() as usize;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let (ns, local) = reader.resolver().resolve_element(element.name());
                let target = selected(ns, local.as_ref());
                for attr in element.attributes() {
                    let Ok(attr) = attr else {
                        return Ok(bytes.to_vec());
                    };
                    let (ns, local) = reader.resolver().resolve_attribute(attr.key);
                    if selected(ns, local.as_ref()) {
                        let raw = attr.value.as_ref();
                        let base = xml.as_ptr() as usize;
                        let ptr = raw.as_ptr() as usize;
                        if let Some(start) = ptr
                            .checked_sub(base)
                            .filter(|start| *start + raw.len() <= xml.len())
                        {
                            let value = quick_xml::escape::unescape(raw)
                                .map(|v| v.into_owned())
                                .unwrap_or_default();
                            patches.push((start, start + raw.len(), rule.xml(value.trim())?));
                        }
                    }
                }
                if matches!(event, Event::Start(_)) {
                    stack.push((target, after));
                } else if target {
                    let name = element.name().as_ref().to_string();
                    let tag = &xml[before..after];
                    if let Some(head) = tag.strip_suffix("/>") {
                        patches.push((before, after, format!("{head}>{}</{name}>", rule.xml("")?)));
                    }
                }
            }
            Event::End(_) => {
                if let Some((true, start)) = stack.pop() {
                    let raw = &xml[start..before];
                    let trimmed = raw.trim();
                    let value = if let Some(cdata) = trimmed
                        .strip_prefix("<![CDATA[")
                        .and_then(|v| v.strip_suffix("]]>"))
                    {
                        Some(cdata.to_string())
                    } else if raw.contains('<') {
                        None
                    } else {
                        Some(
                            quick_xml::escape::unescape(raw)
                                .map(|v| v.into_owned())
                                .unwrap_or_default(),
                        )
                    };
                    if let Some(value) = value {
                        patches.push((start, before, rule.xml(value.trim())?));
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    patches.sort_by_key(|p| p.0);
    let mut out = String::new();
    let mut previous = 0;
    for (start, end, value) in patches {
        if start < previous {
            continue;
        }
        out.push_str(&xml[previous..start]);
        out.push_str(&value);
        previous = end;
    }
    out.push_str(&xml[previous..]);
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_rule_handles_leap_dates_rollover_and_custom_dates() {
        let rule = TimeAdjustment::default();
        assert_eq!(
            rule.exif("2024:03:01 01:12:34").unwrap(),
            "2024:02:29 09:12:34"
        );
        assert_eq!(
            rule.exif("2026:01:01 20:12:34").unwrap(),
            "2026:01:01 04:12:34"
        );
        let rule = TimeAdjustment {
            date: DateAdjustment::Specified(NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()),
            hours: 8,
            ..TimeAdjustment::default()
        };
        assert_eq!(
            rule.exif("2024:03:01 20:12:34").unwrap(),
            "2026:01:01 04:12:34"
        );
        assert_eq!(
            rule.exif("2024:02:30 12:00:00").unwrap(),
            rule.apply(rule.fallback.naive_utc())
                .unwrap()
                .format("%Y:%m:%d %H:%M:%S")
                .to_string()
        );
    }
    #[test]
    fn xmp_updates_capture_fields_but_keeps_offsets_fractions_and_other_content() {
        let xml=br#"<rdf:Description xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmp:CreateDate="2024-03-01T20:12:34.123+01:00" dc:title="keep"><exif:DateTimeOriginal>2024-03-01T01:02:03Z</exif:DateTimeOriginal></rdf:Description>"#;
        let result =
            String::from_utf8(adjust_xmp(xml, &TimeAdjustment::default()).unwrap()).unwrap();
        assert!(result.contains("2024-03-01T04:12:34.123+01:00"));
        assert!(result.contains("2024-02-29T09:02:03Z"));
        assert!(result.contains("dc:title=\"keep\""));
    }
}

/// IPTC IIM creation and digital-creation date/time pairs inside Photoshop APP13.
pub(crate) fn adjust_photoshop(data: &[u8], rule: &TimeAdjustment) -> Result<Vec<u8>> {
    if !data.starts_with(b"Photoshop 3.0\0") {
        return Ok(data.to_vec());
    }
    fn iim(data: &[u8], rule: &TimeAdjustment) -> Option<Vec<u8>> {
        let mut records = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            if data.get(pos) != Some(&0x1c) {
                return None;
            }
            let header = data.get(pos..pos + 5)?;
            let length = u16::from_be_bytes(header[3..5].try_into().ok()?);
            if length & 0x8000 != 0 {
                return None;
            }
            let end = pos + 5 + usize::from(length);
            records.push((header[1], header[2], data.get(pos + 5..end)?.to_vec()));
            pos = end;
        }
        for (date_tag, time_tag) in [(55, 60), (62, 63)] {
            if !records
                .iter()
                .any(|r| r.0 == 2 && (r.1 == date_tag || r.1 == time_tag))
            {
                continue;
            }
            let date = records
                .iter()
                .find(|r| r.0 == 2 && r.1 == date_tag)
                .and_then(|r| std::str::from_utf8(&r.2).ok());
            let time = records
                .iter()
                .find(|r| r.0 == 2 && r.1 == time_tag)
                .and_then(|r| std::str::from_utf8(&r.2).ok());
            let parsed = date.zip(time).and_then(|(d, t)| {
                let date = NaiveDate::parse_from_str(d, "%Y%m%d").ok()?;
                if !t.is_ascii() || t.len() < 6 {
                    return None;
                }
                let time = chrono::NaiveTime::parse_from_str(&t[..6], "%H%M%S").ok()?;
                if t.len() != 6
                    && chrono::DateTime::parse_from_str(
                        &format!("{}{t}", date.format("%Y%m%d")),
                        "%Y%m%d%H%M%S%z",
                    )
                    .is_err()
                {
                    return None;
                }
                Some((date.and_time(time), t[6..].to_string()))
            });
            let (original, zone) =
                parsed.unwrap_or_else(|| (rule.fallback.naive_utc(), "+0000".into()));
            let adjusted = rule.apply(original).ok()?;
            let date = adjusted.format("%Y%m%d").to_string().into_bytes();
            let time = format!("{}{zone}", adjusted.format("%H%M%S")).into_bytes();
            for (tag, value) in [(date_tag, date), (time_tag, time)] {
                let mut found = false;
                for record in &mut records {
                    if record.0 == 2 && record.1 == tag {
                        record.2 = value.clone();
                        found = true;
                    }
                }
                if !found {
                    records.push((2, tag, value));
                }
            }
        }
        let mut out = Vec::new();
        for (record, tag, value) in records {
            out.extend([0x1c, record, tag]);
            out.extend(u16::try_from(value.len()).ok()?.to_be_bytes());
            out.extend(value);
        }
        Some(out)
    }
    let mut out = data[..14].to_vec();
    let mut pos = 14;
    while pos < data.len() {
        let start = pos;
        if data.get(pos..pos + 4) != Some(b"8BIM") {
            return Ok(data.to_vec());
        }
        let Some(id) = data.get(pos + 4..pos + 6) else {
            return Ok(data.to_vec());
        };
        let Some(&name_len) = data.get(pos + 6) else {
            return Ok(data.to_vec());
        };
        let name_size = (usize::from(name_len) + 2) & !1;
        let length_at = pos + 6 + name_size;
        let Some(length) = data.get(length_at..length_at + 4) else {
            return Ok(data.to_vec());
        };
        let length = u32::from_be_bytes(length.try_into().unwrap()) as usize;
        let body = length_at + 4;
        let end = body + length;
        let Some(value) = data.get(body..end) else {
            return Ok(data.to_vec());
        };
        let padded = end + (length % 2);
        if padded > data.len() {
            return Ok(data.to_vec());
        }
        if id == [4, 4] {
            let updated = iim(value, rule).unwrap_or_else(|| value.to_vec());
            out.extend(&data[start..length_at]);
            out.extend((updated.len() as u32).to_be_bytes());
            out.extend(&updated);
            if updated.len() % 2 != 0 {
                out.push(0);
            }
        } else {
            out.extend(&data[start..padded]);
        }
        pos = padded;
    }
    Ok(out)
}

#[cfg(test)]
mod utc_fallback_tests {
    use super::*;
    #[test]
    fn missing_and_invalid_time_first_use_utc_then_apply_rule() {
        let rule = TimeAdjustment {
            fallback: chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap(),
            ..TimeAdjustment::default()
        };
        for missing in ["", "invalid", "2025:02:30 12:00:00"] {
            assert_eq!(rule.exif(missing).unwrap(), "2025:12:31 02:13:14");
        }
        assert_eq!(rule.xml("").unwrap(), "2025-12-31T02:13:14Z");
        assert_eq!(rule.xml("bad").unwrap(), "2025-12-31T02:13:14Z");
    }
    #[test]
    fn iptc_date_time_pairs_follow_rule_and_keep_other_records() {
        let mut iim = Vec::new();
        for (tag, data) in [
            (55, b"20240301".as_slice()),
            (60, b"201234+0100"),
            (5, b"title"),
        ] {
            iim.extend([0x1c, 2, tag]);
            iim.extend((data.len() as u16).to_be_bytes());
            iim.extend(data);
        }
        let mut photoshop = b"Photoshop 3.0\0".to_vec();
        photoshop.extend(b"8BIM\x04\x04\0\0");
        photoshop.extend((iim.len() as u32).to_be_bytes());
        photoshop.extend(&iim);
        if iim.len() % 2 != 0 {
            photoshop.push(0);
        }
        let out = adjust_photoshop(&photoshop, &TimeAdjustment::default()).unwrap();
        assert!(out.windows(8).any(|v| v == b"20240301"));
        assert!(out.windows(11).any(|v| v == b"041234+0100"));
        assert!(out.windows(5).any(|v| v == b"title"));
    }
}

#[cfg(test)]
mod xmp_namespace_tests {
    use super::*;
    #[test]
    fn namespace_aliases_change_but_comments_cdata_and_unrelated_names_do_not() {
        let xml =
            br#"<r xmlns:a="http://ns.adobe.com/xap/1.0/" xmlns:other="https://example.invalid/">
<!-- a:CreateDate="2024-03-01T20:12:34Z" -->
<![CDATA[a:CreateDate="2024-03-01T20:12:34Z"]]>
<a:CreateDate>2024-03-01T20:12:34Z</a:CreateDate>
<item a:ModifyDate="2024-03-01T01:02:03Z" other:CreateDate="keep"/>
</r>"#;
        let result =
            String::from_utf8(adjust_xmp(xml, &TimeAdjustment::default()).unwrap()).unwrap();
        assert!(result.contains("<a:CreateDate>2024-03-01T04:12:34Z</a:CreateDate>"));
        assert!(result.contains("a:ModifyDate=\"2024-02-29T09:02:03Z\""));
        assert!(result.contains("<!-- a:CreateDate=\"2024-03-01T20:12:34Z\" -->"));
        assert!(result.contains("<![CDATA[a:CreateDate=\"2024-03-01T20:12:34Z\"]]>"));
        assert!(result.contains("other:CreateDate=\"keep\""));
    }
    #[test]
    fn invalid_xmp_zone_uses_batch_utc_fallback() {
        let rule = TimeAdjustment {
            fallback: chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap(),
            ..TimeAdjustment::default()
        };
        assert_eq!(
            rule.xml("2024-03-01T20:12:34+99:99").unwrap(),
            "2025-12-31T02:13:14Z"
        );
    }
}

#[cfg(test)]
mod malformed_iptc_tests {
    use super::*;
    #[test]
    fn invalid_iptc_zone_uses_computer_utc_before_shifting() {
        let rule = TimeAdjustment {
            fallback: chrono::DateTime::parse_from_rfc3339("2026-01-01T02:13:14+08:00").unwrap(),
            ..TimeAdjustment::default()
        };
        let mut iim = Vec::new();
        for (tag, value) in [(55, b"20240301".as_slice()), (60, b"201234garbage")] {
            iim.extend([0x1c, 2, tag]);
            iim.extend((value.len() as u16).to_be_bytes());
            iim.extend(value);
        }
        let mut data = b"Photoshop 3.0\0".to_vec();
        data.extend(b"8BIM\x04\x04\0\0");
        data.extend((iim.len() as u32).to_be_bytes());
        data.extend(&iim);
        if iim.len() % 2 != 0 {
            data.push(0);
        }
        let out = adjust_photoshop(&data, &rule).unwrap();
        assert!(out.windows(8).any(|v| v == b"20251231"));
        assert!(out.windows(11).any(|v| v == b"021314+0000"));
    }
}
