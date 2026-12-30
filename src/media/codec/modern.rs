// SPDX-License-Identifier: MPL-2.0
//! Decode still images into a lossless metadata-free PNG fallback.
use super::*;
use image::{ColorType, ImageBuffer};
use std::io::{Read, Seek};
use zenavif_parse::{AvifParser, ColorInformation};

/// ISO BMFF FileTypeBox. AVIF may be a compatible brand rather than the major
/// brand. Never scan outside the box (including an image's compressed data).
pub fn is_avif(reader: impl Read) -> bool {
    has_brand(reader, &[*b"avif", *b"avis"])
}

fn has_brand(reader: impl Read, expected: &[[u8; 4]]) -> bool {
    let mut reader = BufReader::new(reader);
    let mut header = [0; 8];
    if reader.read_exact(&mut header).is_err() || &header[4..] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes(header[..4].try_into().unwrap());
    let payload = match size {
        1 if reader.read_exact(&mut header).is_ok() => u64::from_be_bytes(header).checked_sub(16),
        _ => u64::from(size).checked_sub(8),
    };
    let Some(bytes) = payload.filter(|n| *n >= 8 && n.is_multiple_of(4)) else {
        return false;
    };
    let mut brand = [0; 4];
    for i in 0..bytes / 4 {
        if reader.read_exact(&mut brand).is_err() {
            return false;
        }
        if i != 1 && expected.contains(&brand) {
            return true;
        }
    }
    false
}

struct Still {
    pixels: DynamicImage,
    icc: Option<Vec<u8>>,
    cicp: Option<[u8; 4]>,
}

fn webp(file: BufReader<File>) -> R<Still> {
    let input_bytes = file.get_ref().metadata()?.len();
    let mut decoder = image_webp::WebPDecoder::new(file)?;
    if decoder.is_animated() {
        return Err("animated WebP source".into());
    }
    let mut limits = image::Limits::default();
    let output_bytes = decoder
        .output_buffer_size()
        .ok_or("unaddressable WebP raster")?;
    limits.reserve_usize(output_bytes)?;
    // The image facade does not forward allocation limits to metadata reads.
    // A claimed EXIF or ICC chunk must also fit the actual file.
    decoder.set_memory_limit(
        input_bytes
            .min(limits.max_alloc.unwrap_or(u64::MAX))
            .try_into()?,
    );
    let metadata = decoder.exif_metadata()?;
    let orientation = metadata
        .as_deref()
        .and_then(|e| Orientation::from_exif_chunk(e.strip_prefix(b"Exif\0\0").unwrap_or(e)))
        .unwrap_or(Orientation::NoTransforms);
    drop(metadata);
    let icc = decoder.icc_profile()?;
    let (w, h) = decoder.dimensions();
    let mut bytes = alloc(output_bytes, 0u8)?;
    decoder.read_image(&mut bytes)?;
    let mut pixels = if decoder.has_alpha() {
        DynamicImage::ImageRgba8(
            ImageBuffer::from_raw(w, h, bytes).ok_or("invalid WebP RGBA raster")?,
        )
    } else {
        DynamicImage::ImageRgb8(
            ImageBuffer::from_raw(w, h, bytes).ok_or("invalid WebP RGB raster")?,
        )
    };
    pixels.apply_orientation(orientation);
    Ok(Still {
        pixels,
        icc,
        cicp: None,
    })
}

fn raster(decoded: avif_decode::Image) -> R<DynamicImage> {
    // ImgVec can have padded rows. Consume the exact contiguous allocation,
    // retaining native 16-bit samples for 10/12-bit sources.
    macro_rules! image {
        ($img:expr, $variant:ident) => {{
            let (data, w, h) = $img.into_contiguous_buf();
            let buffer =
                ImageBuffer::from_raw(w.try_into()?, h.try_into()?, rgb::bytemuck::cast_vec(data))
                    .ok_or("invalid AVIF pixel count")?;
            DynamicImage::$variant(buffer)
        }};
    }
    use avif_decode::Image::*;
    Ok(match decoded {
        Rgb8(img) => image!(img, ImageRgb8),
        Rgba8(img) => image!(img, ImageRgba8),
        Gray8(img) => image!(img, ImageLuma8),
        Rgb16(img) => image!(img, ImageRgb16),
        Rgba16(img) => image!(img, ImageRgba16),
        Gray16(img) => image!(img, ImageLuma16),
    })
}

// A clap crop is centered in the coded raster with rational offsets.
// Reject fractional sample boundaries instead of silently rounding the crop.
fn aperture(side: u32, n: u32, d: u32, offset: i32, denominator: u32) -> R<(u32, u32)> {
    if n == 0 || d == 0 || !n.is_multiple_of(d) || denominator == 0 {
        return Err("invalid AVIF clean aperture".into());
    }
    let size = n / d;
    let delta = side.checked_sub(size).ok_or("AVIF crop exceeds raster")?;
    let start = i128::from(delta) * i128::from(denominator) + 2 * i128::from(offset);
    let divisor = 2 * i128::from(denominator);
    if start < 0 || start % divisor != 0 || start / divisor > i128::from(delta) {
        return Err("invalid AVIF crop position".into());
    }
    Ok((u32::try_from(start / divisor)?, size))
}

fn avif(mut file: BufReader<File>) -> R<Still> {
    // Sequence files can also have a perfectly valid still poster.
    if has_brand(&mut file, &[*b"avis"]) {
        return Err("animated AVIF source".into());
    }
    file.rewind()?;
    // avif-decode handles pixels and alpha but not container transforms.
    // Validate both coded channels before invoking the full-frame decoder.
    let mut limits = image::Limits::default();
    limits.reserve(file.get_ref().metadata()?.len())?;
    let parser = AvifParser::from_reader(&mut file)?;
    if parser.animation_info().is_some() {
        return Err("animated AVIF source".into());
    }
    let frame = parser.primary_metadata()?;
    let size = (frame.max_frame_width.get(), frame.max_frame_height.get());
    let alpha = parser.alpha_metadata().transpose()?;
    if alpha
        .as_ref()
        .is_some_and(|a| (a.max_frame_width.get(), a.max_frame_height.get()) != size)
    {
        return Err("AVIF alpha dimensions disagree with color".into());
    }
    let bytes = if frame.bit_depth > 8 { 2 } else { 1 };
    limits.reserve_usize(bytes_len(
        size.0,
        size.1,
        bytes * (3 + usize::from(alpha.is_some())),
    )?)?;
    let (icc, cicp) = match parser.color_info() {
        Some(ColorInformation::IccProfile(profile)) => (Some(profile.clone()), None),
        color => {
            let (primaries, transfer) = match color {
                Some(ColorInformation::Nclx {
                    color_primaries,
                    transfer_characteristics,
                    ..
                }) => (
                    u8::try_from(*color_primaries)?,
                    u8::try_from(*transfer_characteristics)?,
                ),
                _ => (frame.color_primaries, frame.transfer_characteristics),
            };
            // The decoder already converted matrix and range to full-range RGB.
            let tag = if matches!(primaries, 1 | 2) && matches!(transfer, 2 | 13) {
                None
            } else {
                Some([primaries, transfer, 0, 1])
            };
            (None, tag)
        }
    };
    let crop = parser.clean_aperture().copied();
    let rotate = parser.rotation().map(|r| r.angle);
    let mirror = parser.mirror().map(|m| m.axis);
    let orientation = match rotate {
        Some(90) => Orientation::Rotate270,
        Some(180) => Orientation::Rotate180,
        Some(270) => Orientation::Rotate90,
        None if mirror.is_none() => parser
            .exif()
            .transpose()?
            .as_deref()
            .and_then(Orientation::from_exif_chunk)
            .unwrap_or(Orientation::NoTransforms),
        _ => Orientation::NoTransforms,
    };
    drop(parser);
    file.rewind()?;
    let mut pixels = raster(avif_decode::Decoder::from_reader(&mut file)?.to_image()?)?;
    if let Some(c) = crop {
        let (x, w) = aperture(
            pixels.width(),
            c.width_n,
            c.width_d,
            c.horiz_off_n,
            c.horiz_off_d,
        )?;
        let (y, h) = aperture(
            pixels.height(),
            c.height_n,
            c.height_d,
            c.vert_off_n,
            c.vert_off_d,
        )?;
        pixels = pixels.crop_imm(x, y, w, h);
    }
    pixels.apply_orientation(orientation);
    if let Some(axis) = mirror {
        pixels.apply_orientation(if axis == 0 {
            Orientation::FlipVertical
        } else {
            Orientation::FlipHorizontal
        });
    }
    Ok(Still { pixels, icc, cicp })
}

pub(super) fn clean(source: &Path, destination: &Path, format: Format) -> R<ImageInfo> {
    let file = BufReader::new(File::open(source)?);
    let Still { pixels, icc, cicp } = if format == Format::Webp {
        webp(file)?
    } else {
        avif(file)?
    };
    let (width, height) = (pixels.width(), pixels.height());
    let mut info = png::Info::with_size(width, height);
    info.color_type = match pixels.color() {
        ColorType::L8 | ColorType::L16 => png::ColorType::Grayscale,
        ColorType::Rgb8 | ColorType::Rgb16 => png::ColorType::Rgb,
        ColorType::Rgba8 | ColorType::Rgba16 => png::ColorType::Rgba,
        _ => return Err("unsupported decoded channels".into()),
    };
    let depth16 = pixels.color().bits_per_pixel() > 8 * u16::from(pixels.color().channel_count());
    info.bit_depth = if depth16 {
        png::BitDepth::Sixteen
    } else {
        png::BitDepth::Eight
    };
    let input = layout(info.color_type)?;
    let profile = icc
        .as_deref()
        .map(ColorProfile::new_from_slice)
        .transpose()?;
    if profile.is_some() {
        info.icc_profile = Some(clean_profile(ColorProfile::new_srgb())?.into());
        if info.color_type == png::ColorType::Grayscale {
            info.color_type = png::ColorType::Rgb;
        }
    }
    let mut transform = PixelTransform::new(
        profile.as_ref(),
        input,
        layout(info.color_type)?,
        info.bit_depth,
    )?;
    let mut output = BufWriter::new(File::create(destination)?);
    let mut writer = png::Encoder::with_info(&mut output, info)?.write_header()?;
    if let Some(c) = cicp {
        writer.write_chunk(png::chunk::cICP, &c)?;
    }
    let mut stream = writer.stream_writer()?;
    let mut big_endian = Vec::new();
    for row in pixels.as_bytes().chunks_exact(bytes_len(
        width,
        1,
        pixels.color().bytes_per_pixel().into(),
    )?) {
        let bytes = if depth16 && cfg!(target_endian = "little") {
            big_endian.clear();
            big_endian.extend(row.as_chunks::<2>().0.iter().flat_map(|v| [v[1], v[0]]));
            big_endian.as_slice()
        } else {
            row
        };
        stream.write_all(transform.pixels(bytes, width, 1)?)?;
    }
    stream.finish()?;
    writer.finish()?;
    output.flush()?;
    Ok(ImageInfo { width, height })
}
