use super::*;
use image::{ImageEncoder, ImageReader, Rgba, RgbaImage};
use std::io::Cursor;

pub(super) fn encode(data: &[u8], settings: &Settings, resolved: &Resolved) -> Result<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = image::ImageDecoder::orientation(&mut decoder)?;
    let icc = image::ImageDecoder::icc_profile(&mut decoder)?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    // Bound processing memory before arbitrary-angle resampling.
    if settings.longest_edge > 0 && image.width().max(image.height()) > settings.longest_edge {
        image = image.resize(
            settings.longest_edge,
            settings.longest_edge,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let pixels = rotate(&image.to_rgba8(), resolved.angle, settings.crop_edges);
    let image = image::DynamicImage::ImageRgba8(pixels);
    let mut bytes = Vec::new();
    let format = match settings.format {
        OutputFormat::Keep => {
            if data.starts_with(b"\x89PNG") {
                OutputFormat::Png
            } else {
                OutputFormat::Jpeg
            }
        }
        v => v,
    };
    match format {
        OutputFormat::Jpeg => {
            let mut rgb = image.to_rgb8();
            for (out, p) in rgb.pixels_mut().zip(image.to_rgba8().pixels()) {
                let a = p[3] as f32 / 255.;
                for c in 0..3 {
                    out[c] = (p[c] as f32 * a + 255. * (1. - a)).round() as u8;
                }
            }
            let mut encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, settings.quality);
            if let Some(profile) = icc.clone() {
                encoder
                    .set_icc_profile(profile)
                    .map_err(image::ImageError::Unsupported)?;
            }
            encoder.encode_image(&rgb)?;
        }
        _ => {
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            if let Some(profile) = icc {
                encoder
                    .set_icc_profile(profile)
                    .map_err(image::ImageError::Unsupported)?;
            }
            encoder.write_image(
                image.as_bytes(),
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgba8,
            )?;
        }
    }
    Ok(bytes)
}
fn rotate(source: &RgbaImage, degrees: f64, crop: bool) -> RgbaImage {
    if degrees.abs() < 0.000001 {
        return source.clone();
    }
    let a = degrees.to_radians();
    let (s, c) = a.sin_cos();
    let w = source.width() as f64;
    let h = source.height() as f64;
    let (ow, oh) = if crop {
        // Largest centered rectangle with original aspect ratio fully inside rotated bounds.
        let scale = (w / (w * c.abs() + h * s.abs())).min(h / (w * s.abs() + h * c.abs()));
        ((w * scale).floor().max(1.), (h * scale).floor().max(1.))
    } else {
        (
            (w * c.abs() + h * s.abs()).ceil(),
            (h * c.abs() + w * s.abs()).ceil(),
        )
    };
    RgbaImage::from_fn(ow as u32, oh as u32, |x, y| {
        let dx = x as f64 - (ow - 1.) / 2.;
        let dy = y as f64 - (oh - 1.) / 2.;
        let sx = c * dx + s * dy + (w - 1.) / 2.;
        let sy = -s * dx + c * dy + (h - 1.) / 2.;
        if sx < 0. || sy < 0. || sx > w - 1. || sy > h - 1. {
            return Rgba([255, 255, 255, 255]);
        }
        let x0 = sx.floor() as u32;
        let y0 = sy.floor() as u32;
        let fx = sx - x0 as f64;
        let fy = sy - y0 as f64;
        let mut v = [0; 4];
        for channel in 0..4 {
            let a = source.get_pixel(x0, y0)[channel] as f64;
            let b = source.get_pixel((x0 + 1).min(source.width() - 1), y0)[channel] as f64;
            let d = source.get_pixel(x0, (y0 + 1).min(source.height() - 1))[channel] as f64;
            let e = source.get_pixel(
                (x0 + 1).min(source.width() - 1),
                (y0 + 1).min(source.height() - 1),
            )[channel] as f64;
            v[channel] = ((a * (1. - fx) + b * fx) * (1. - fy) + (d * (1. - fx) + e * fx) * fy)
                .round() as u8;
        }
        Rgba(v)
    })
}
