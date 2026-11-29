//! One calendar rule applied independently to existing capture timestamps.
use crate::{Result, invalid};
use chrono::{NaiveDate, NaiveDateTime, Offset, TimeZone};

#[derive(Clone, Copy, Debug)]
pub enum PhotoTimezone {
    Named(chrono_tz::Tz),
    Fixed(chrono::FixedOffset),
}
impl PhotoTimezone {
    pub fn from_name(name: &str) -> Option<Self> {
        name.parse().ok().map(Self::Named)
    }
    pub fn from_seconds(seconds: i32) -> Option<Self> {
        chrono::FixedOffset::east_opt(seconds).map(Self::Fixed)
    }
    fn at_utc(self, utc: NaiveDateTime) -> chrono::DateTime<chrono::FixedOffset> {
        match self {
            Self::Named(tz) => tz.from_utc_datetime(&utc).fixed_offset(),
            Self::Fixed(tz) => tz.from_utc_datetime(&utc),
        }
    }
    fn at_local(self, local: NaiveDateTime) -> Result<chrono::DateTime<chrono::FixedOffset>> {
        match self {
            Self::Fixed(tz) => Ok(tz.from_local_datetime(&local).single().unwrap()),
            Self::Named(tz) => {
                if let Some(value) = tz.from_local_datetime(&local).earliest() {
                    return Ok(value.fixed_offset());
                }
                // A spring-forward gap: advance by its offset change, preserving minutes/seconds.
                for minutes in 1..=180 {
                    let before = local.checked_sub_signed(chrono::Duration::minutes(minutes));
                    let after = local.checked_add_signed(chrono::Duration::minutes(minutes));
                    if let Some((before, after)) = before
                        .and_then(|v| tz.from_local_datetime(&v).latest())
                        .zip(after.and_then(|v| tz.from_local_datetime(&v).earliest()))
                    {
                        let gap = after.offset().fix().local_minus_utc()
                            - before.offset().fix().local_minus_utc();
                        if let Some(value) = local
                            .checked_add_signed(chrono::Duration::seconds(i64::from(gap)))
                            .and_then(|v| tz.from_local_datetime(&v).earliest())
                        {
                            return Ok(value.fixed_offset());
                        }
                    }
                }
                // Unusual historical transitions: UTC interpretation is deterministic and usable.
                Ok(tz.from_utc_datetime(&local).fixed_offset())
            }
        }
    }
}
pub(crate) fn parse_offset(value: &str) -> Option<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(&format!("2000-01-01T00:00:00{value}"))
        .ok()
        .map(|v| *v.offset())
}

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
    pub timezone: Option<PhotoTimezone>,
}
impl Default for TimeAdjustment {
    fn default() -> Self {
        Self {
            date: DateAdjustment::RelativeDays(-1),
            hours: 8,
            fallback: chrono::Local::now().fixed_offset(),
            timezone: None,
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
    pub(crate) fn capture(
        &self,
        original: Option<NaiveDateTime>,
        offset: Option<chrono::FixedOffset>,
    ) -> Result<chrono::DateTime<chrono::FixedOffset>> {
        match (self.timezone, original) {
            (Some(zone), Some(original)) => match offset {
                Some(offset) => {
                    let utc = offset
                        .from_local_datetime(&original)
                        .single()
                        .unwrap()
                        .naive_utc();
                    Ok(zone.at_utc(self.apply(utc)?))
                }
                None => zone.at_local(self.apply(original)?),
            },
            (Some(zone), None) => Ok(zone.at_utc(self.apply(self.fallback.naive_utc())?)),
            (None, original) => {
                let offset = if original.is_some() { offset } else { None }
                    .unwrap_or_else(|| chrono::FixedOffset::east_opt(0).unwrap());
                Ok(offset
                    .from_local_datetime(
                        &self.apply(original.unwrap_or_else(|| self.fallback.naive_utc()))?,
                    )
                    .single()
                    .unwrap())
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn exif(&self, stamp: &str) -> Result<String> {
        Ok(self
            .capture(
                NaiveDateTime::parse_from_str(stamp, "%Y:%m:%d %H:%M:%S").ok(),
                None,
            )?
            .format("%Y:%m:%d %H:%M:%S")
            .to_string())
    }
    fn xml_fallback(&self) -> Result<String> {
        let stamp = self.capture(None, None)?;
        Ok(stamp.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    }
    pub(crate) fn xml(&self, stamp: &str) -> Result<String> {
        if stamp.len() < 19 || !stamp.is_ascii() {
            return self.xml_fallback();
        }
        let format = match stamp.as_bytes()[10] {
            b'T' => "%Y-%m-%dT%H:%M:%S",
            b' ' => "%Y-%m-%d %H:%M:%S",
            _ => return self.xml_fallback(),
        };
        let Ok(original) = NaiveDateTime::parse_from_str(&stamp[..19], format) else {
            return self.xml_fallback();
        };
        let suffix = &stamp[19..];
        let valid = regex::Regex::new(r"^(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})?$").unwrap();
        if !valid.is_match(suffix) {
            return self.xml_fallback();
        }
        let has_zone = suffix.ends_with('Z') || suffix.contains('+') || suffix.contains('-');
        let zoned = format!("{}T{}{}", &stamp[..10], &stamp[11..19], suffix);
        let offset = if has_zone {
            match chrono::DateTime::parse_from_rfc3339(&zoned) {
                Ok(v) => Some(*v.offset()),
                Err(_) => return self.xml_fallback(),
            }
        } else {
            None
        };
        let adjusted = self.capture(Some(original), offset)?;
        let ending = if self.timezone.is_some() {
            let fraction = suffix.split(['Z', '+', '-']).next().unwrap_or("");
            format!("{fraction}{}", adjusted.format("%:z"))
        } else {
            suffix.to_string()
        };
        Ok(format!("{}{ending}", adjusted.format(format)))
    }
    fn xml_gps(&self, stamp: &str) -> Result<String> {
        let mut utc = *self;
        utc.timezone = PhotoTimezone::from_seconds(0);
        let value = utc.xml(stamp)?;
        Ok(value
            .strip_suffix("+00:00")
            .map(|head| format!("{head}Z"))
            .unwrap_or(value))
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
                "DateTimeOriginal" | "DateTimeDigitized" | "GPSDateTime" | "GPSTimeStamp"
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
                            patches.push((
                                start,
                                start + raw.len(),
                                if matches!(local.as_ref(), "GPSDateTime" | "GPSTimeStamp") {
                                    rule.xml_gps(value.trim())?
                                } else {
                                    rule.xml(value.trim())?
                                },
                            ));
                        }
                    }
                }
                if matches!(event, Event::Start(_)) {
                    stack.push((
                        target,
                        matches!(local.as_ref(), "GPSDateTime" | "GPSTimeStamp"),
                        after,
                    ));
                } else if target {
                    let name = element.name().as_ref().to_string();
                    let tag = &xml[before..after];
                    if let Some(head) = tag.strip_suffix("/>") {
                        patches.push((
                            before,
                            after,
                            format!(
                                "{head}>{}</{name}>",
                                if matches!(local.as_ref(), "GPSDateTime" | "GPSTimeStamp") {
                                    rule.xml_gps("")?
                                } else {
                                    rule.xml("")?
                                }
                            ),
                        ));
                    }
                }
            }
            Event::End(_) => {
                if let Some((true, gps, start)) = stack.pop() {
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
                        patches.push((
                            start,
                            before,
                            if gps {
                                rule.xml_gps(value.trim())?
                            } else {
                                rule.xml(value.trim())?
                            },
                        ));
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
            let (original, zone) = match parsed {
                Some((time, zone)) => (Some(time), zone),
                None => (None, "+0000".into()),
            };
            let offset = if zone.len() == 5 {
                parse_offset(&format!("{}:{}", &zone[..3], &zone[3..]))
            } else {
                None
            };
            let adjusted = rule.capture(original, offset).ok()?;
            let zone = if rule.timezone.is_some() {
                adjusted.format("%z").to_string()
            } else {
                zone
            };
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

#[cfg(test)]
mod destination_timezone_tests {
    use super::*;
    #[test]
    fn fallback_converts_computer_utc_then_uses_offsets_at_photo_date() {
        for (fallback, expected) in [
            ("2024-01-15T18:12:34Z", "2024-01-15T03:12:34+01:00"),
            ("2024-07-15T18:12:34Z", "2024-07-15T04:12:34+02:00"),
        ] {
            let rule = TimeAdjustment {
                fallback: chrono::DateTime::parse_from_rfc3339(fallback).unwrap(),
                timezone: PhotoTimezone::from_name("Europe/Paris"),
                ..TimeAdjustment::default()
            };
            assert_eq!(rule.xml("").unwrap(), expected);
            assert!(rule.xml_gps("").unwrap().ends_with("02:12:34Z"));
        }
    }
    #[test]
    fn known_source_offset_is_converted_with_time_and_fraction_preserved() {
        let rule = TimeAdjustment {
            timezone: PhotoTimezone::from_name("Europe/Paris"),
            ..TimeAdjustment::default()
        };
        assert_eq!(
            rule.xml("2024-07-15T12:23:34.123+08:00").unwrap(),
            "2024-07-14T14:23:34.123+02:00"
        );
        assert_eq!(
            rule.xml_gps("2024-07-15T04:23:34.123Z").unwrap(),
            "2024-07-14T12:23:34.123Z"
        );
        let xmp=br#"<r xmlns:e="http://ns.adobe.com/exif/1.0/" e:GPSTimeStamp="2024-07-15T04:23:34Z"/>"#;
        let result = String::from_utf8(adjust_xmp(xmp, &rule).unwrap()).unwrap();
        assert!(result.contains("2024-07-14T12:23:34Z"));
        let adjusted = rule
            .capture(
                Some(
                    NaiveDateTime::parse_from_str("2024:07:15 12:23:34", "%Y:%m:%d %H:%M:%S")
                        .unwrap(),
                ),
                None,
            )
            .unwrap();
        assert_eq!(adjusted.to_rfc3339(), "2024-07-14T20:23:34+02:00");
    }
    #[test]
    fn dst_gap_and_fold_do_not_abort_and_keep_minutes_seconds() {
        let rule = TimeAdjustment {
            timezone: PhotoTimezone::from_name("Europe/Paris"),
            ..TimeAdjustment::default()
        };
        assert_eq!(
            rule.xml("2024-03-31T18:30:05").unwrap(),
            "2024-03-31T03:30:05+02:00"
        );
        assert_eq!(
            rule.xml("2024-10-27T18:30:05").unwrap(),
            "2024-10-27T02:30:05+02:00"
        );
    }
}
