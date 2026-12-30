// SPDX-License-Identifier: MPL-2.0
//! Build only candidates that reduce bytes over an available larger choice.
//! Everything is staged in the caller's private per-attempt directory.
use super::*;
use fast_image_resize::{PixelComponentMapper, Resizer, create_srgb_mapper};
use image::ColorType;
use std::{fs, path::PathBuf, sync::LazyLock};

#[derive(Debug)]
pub struct Variant {
    pub path: PathBuf,
    pub format: Format,
    pub width: u32,
    pub height: u32,
}

impl Variant {
    fn new(dir: &Path, format: Format, pixels: &DynamicImage) -> Self {
        let width = pixels.width();
        Self {
            path: dir.join(format!("variant-{width}.{}", format.name())),
            format,
            width,
            height: pixels.height(),
        }
    }

    fn fallback(&self, pixels: &DynamicImage) -> R<u64> {
        let mut out = BufWriter::new(File::create_new(&self.path)?);
        if self.format == Format::Jpeg {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
                .encode_image(pixels)?;
        } else {
            image::codecs::png::PngEncoder::new(&mut out).write_image(
                pixels.as_bytes(),
                self.width,
                self.height,
                pixels.color().into(),
            )?;
        }
        out.flush()?;
        Ok(out.get_ref().metadata()?.len())
    }
}

fn eligible_png(path: &Path) -> R<bool> {
    let reader = png::Decoder::new(BufReader::new(File::open(path)?)).read_info()?;
    let info = reader.info();
    // APNG needs every frame. HDR, non-sRGB colorimetry and custom transfer
    // curves need matching output signaling. Keep their exact clean fallback.
    if info.animation_control.is_some()
        || info.content_light_level.is_some()
        || info.mastering_display_color_volume.is_some()
    {
        return Ok(false);
    }
    if let Some(c) = info.coding_independent_code_points {
        return Ok((
            c.color_primaries,
            c.transfer_function,
            c.matrix_coefficients,
            c.is_video_full_range_image,
        ) == (1, 13, 0, true));
    }
    Ok(info.srgb.is_some()
        || (info.gamma().is_none_or(|g| g.into_scaled() == 45455)
            && info.chromaticities().is_none_or(|c| {
                c == png::SourceChromaticities::new(
                    (0.3127, 0.329),
                    (0.64, 0.33),
                    (0.30, 0.60),
                    (0.15, 0.06),
                )
            })))
}

static SRGB: LazyLock<PixelComponentMapper> = LazyLock::new(create_srgb_mapper);

// The source is decoded once. Map into 16-bit linear light once for every
// requested width. Resizer handles premultiplication around convolution.
fn linear(pixels: DynamicImage) -> R<DynamicImage> {
    let color = match pixels.color() {
        ColorType::Rgb8 => ColorType::Rgb16,
        ColorType::Rgba8 => ColorType::Rgba16,
        ColorType::L8 => ColorType::L16,
        ColorType::La8 => ColorType::La16,
        _ => {
            let mut pixels = pixels;
            SRGB.forward_map_inplace(&mut pixels)?;
            return Ok(pixels);
        }
    };
    let mut result = DynamicImage::new(pixels.width(), pixels.height(), color);
    SRGB.forward_map(&pixels, &mut result)?;
    Ok(result)
}

fn smaller(
    resizer: &mut Resizer,
    linear: &DynamicImage,
    width: u32,
    color: ColorType,
) -> R<DynamicImage> {
    let h = (u64::from(width) * u64::from(linear.height()) + u64::from(linear.width() / 2))
        / u64::from(linear.width());
    let height = u32::try_from(h.max(1))?;
    let mut scaled = DynamicImage::new(width, height, linear.color());
    resizer.resize(linear, &mut scaled, None)?;
    if color == scaled.color() {
        SRGB.backward_map_inplace(&mut scaled)?;
        return Ok(scaled);
    }
    let mut result = DynamicImage::new(width, height, color);
    SRGB.backward_map(&scaled, &mut result)?;
    Ok(result)
}

fn alternative(pixels: &DynamicImage, format: Format, quality: u8) -> R<Vec<u8>> {
    let (w, h) = (pixels.width(), pixels.height());
    let alpha = pixels.color().has_alpha();
    let rgb = match pixels.color() {
        ColorType::Rgb8 | ColorType::Rgba8 => Cow::Borrowed(pixels.as_bytes()),
        _ if alpha => Cow::Owned(pixels.to_rgba8().into_raw()),
        _ => Cow::Owned(pixels.to_rgb8().into_raw()),
    };
    let quality = f32::from(quality);
    if format == Format::Webp {
        let encoder = if alpha {
            webp::Encoder::from_rgba(&rgb, w, h)
        } else {
            webp::Encoder::from_rgb(&rgb, w, h)
        };
        return Ok(encoder
            .encode_simple(false, quality)
            .map_err(|e| format!("WebP encode: {e:?}"))?
            .to_vec());
    }
    // A fast still-image preset; no scheduler or encoder-level parallel pool.
    let encoder = ravif::Encoder::new()
        .with_speed(8)
        .with_quality(quality)
        .with_bit_depth(ravif::BitDepth::Eight)
        .with_alpha_quality(100.);
    let (w, h) = (w as usize, h as usize);
    let encoded = if alpha {
        encoder.encode_rgba(ravif::Img::new(rgb::bytemuck::cast_slice(&rgb), w, h))?
    } else {
        encoder.encode_rgb(ravif::Img::new(rgb::bytemuck::cast_slice(&rgb), w, h))?
    };
    Ok(encoded.avif_file)
}

pub fn variants(
    fallback: &Path,
    format: Format,
    widths: &[u32],
    webp_quality: Option<u8>,
    avif_quality: Option<u8>,
    dir: &Path,
) -> R<Vec<Variant>> {
    if format == Format::Svg {
        return Ok(Vec::new());
    }
    if !matches!(format, Format::Png | Format::Jpeg)
        || widths.contains(&0)
        || [webp_quality, avif_quality]
            .into_iter()
            .flatten()
            .any(|q| !(1..=100).contains(&q))
    {
        return Err("invalid responsive profile or fallback".into());
    }
    let modern = webp_quality.is_some() || avif_quality.is_some();
    if (!modern && widths.is_empty()) || (format == Format::Png && !eligible_png(fallback)?) {
        return Ok(Vec::new());
    }
    let reader = ImageReader::open(fallback)?.with_guessed_format()?;
    let mut source = reader.decode()?;
    let intrinsic = source.width();
    let color = source.color();
    let mut requested: Vec<_> = widths.iter().copied().filter(|w| *w < intrinsic).collect();
    requested.sort_unstable_by(|a, b| b.cmp(a));
    requested.dedup();
    if modern {
        requested.insert(0, intrinsic);
    }
    let mut result = Vec::new();
    let mut base_bytes = fs::metadata(fallback)?.len();
    let mut webp_bytes = u64::MAX;
    let mut avif_bytes = u64::MAX;
    let mut resizer = Resizer::new();
    let mut mapped = false;
    for width in requested {
        let resized;
        let pixels = if width == intrinsic {
            &source
        } else {
            if !mapped {
                source = linear(source)?;
                mapped = true;
            }
            resized = smaller(&mut resizer, &source, width, color)?;
            let variant = Variant::new(dir, format, &resized);
            let bytes = variant.fallback(&resized)?;
            if bytes < base_bytes {
                base_bytes = bytes;
                result.push(variant);
            } else {
                fs::remove_file(&variant.path)?;
            }
            &resized
        };
        // libwebp's maximum dimension is 16383; AV1 uses 16-bit size fields.
        if let Some(quality) = webp_quality
            && width.max(pixels.height()) <= 16383
        {
            let data = alternative(pixels, Format::Webp, quality)?;
            if (data.len() as u64) < base_bytes.min(webp_bytes) {
                let variant = Variant::new(dir, Format::Webp, pixels);
                File::create_new(&variant.path)?.write_all(&data)?;
                webp_bytes = data.len() as u64;
                result.push(variant);
            }
        }
        if let Some(quality) = avif_quality
            && width.max(pixels.height()) <= 65536
        {
            let data = alternative(pixels, Format::Avif, quality)?;
            if (data.len() as u64) < base_bytes.min(webp_bytes).min(avif_bytes) {
                let variant = Variant::new(dir, Format::Avif, pixels);
                File::create_new(&variant.path)?.write_all(&data)?;
                avif_bytes = data.len() as u64;
                result.push(variant);
            }
        }
    }
    Ok(result)
}
