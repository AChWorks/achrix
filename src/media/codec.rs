// SPDX-License-Identifier: MPL-2.0
//! Clean same-format image representations. The original is never changed.
//! Keep meaningful numeric color signals, not arbitrary source metadata.
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, metadata::Orientation};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::Path,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Png,
    Jpeg,
}
impl Format {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "png" => Some(Self::Png),
            "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
}
type R<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub fn recognize(path: &Path) -> R<Format> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    match reader.format() {
        Some(image::ImageFormat::Png) => Ok(Format::Png),
        Some(image::ImageFormat::Jpeg) => Ok(Format::Jpeg),
        _ => Err("unrecognized PNG/JPEG source".into()),
    }
}
pub fn clean(source: &Path, destination: &Path, format: Format) -> R<ImageInfo> {
    match format {
        Format::Jpeg => jpeg(source, destination),
        Format::Png => png(source, destination),
    }
}

fn jpeg(source: &Path, destination: &Path) -> R<ImageInfo> {
    let mut reader = ImageReader::open(source)?.with_guessed_format()?;
    reader.limits(image::Limits::default());
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let icc = decoder.icc_profile()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let (w, h) = (image.width(), image.height());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        BufWriter::new(File::create(destination)?),
        95,
    );
    if let Some(icc) = icc {
        let profile = ColorProfile::new_from_slice(&icc)?;
        let rgb = ColorProfile::new_srgb();
        // Do not apply a CMYK ICC profile to already-converted RGB samples.
        // Preserve the source and report an unavailable representation if the
        // decoder cannot supply the required source layout.
        let pixels = match profile.color_space {
            DataColorSpace::Rgb => {
                let source = image.to_rgb8();
                transform8(&profile, Layout::Rgb, Layout::Rgb, source.as_raw(), w, h)?
            }
            DataColorSpace::Gray if matches!(image.color(), image::ColorType::L8) => {
                let source = image.to_luma8();
                transform8(&profile, Layout::Gray, Layout::Rgb, source.as_raw(), w, h)?
            }
            _ => return Err("JPEG ICC source layout is not available from the decoder".into()),
        };
        encoder.set_icc_profile(rgb.encode()?)?;
        encoder.write_image(&pixels, w, h, image::ExtendedColorType::Rgb8)?;
    } else {
        // Unprofiled JPEG follows its decoder's normal color interpretation.
        let pixels = image.to_rgb8();
        encoder.write_image(pixels.as_raw(), w, h, image::ExtendedColorType::Rgb8)?;
    }
    Ok(ImageInfo {
        width: w,
        height: h,
    })
}

fn layout(color: png::ColorType) -> R<Layout> {
    match color {
        png::ColorType::Grayscale => Ok(Layout::Gray),
        png::ColorType::GrayscaleAlpha => Ok(Layout::GrayAlpha),
        png::ColorType::Rgb => Ok(Layout::Rgb),
        png::ColorType::Rgba => Ok(Layout::Rgba),
        _ => Err("unexpanded PNG palette".into()),
    }
}
fn channels(layout: Layout) -> usize {
    match layout {
        Layout::Gray => 1,
        Layout::GrayAlpha => 2,
        Layout::Rgb => 3,
        Layout::Rgba => 4,
        _ => unreachable!("qualified layouts"),
    }
}
fn bytes_len(width: u32, height: u32, channels: usize) -> R<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(channels))
        .ok_or_else(|| "image size exceeds addressable memory".into())
}
fn alloc<T: Clone>(length: usize, value: T) -> R<Vec<T>> {
    let mut data = Vec::new();
    data.try_reserve_exact(length)?;
    data.resize(length, value);
    Ok(data)
}
fn transform8(
    profile: &ColorProfile,
    source: Layout,
    dest: Layout,
    pixels: &[u8],
    w: u32,
    h: u32,
) -> R<Vec<u8>> {
    let rgb = ColorProfile::new_srgb();
    let transform =
        profile.create_transform_8bit(source, &rgb, dest, TransformOptions::default())?;
    let mut out = alloc(bytes_len(w, h, channels(dest))?, 0u8)?;
    for (src, dst) in pixels
        .chunks_exact(w as usize * channels(source))
        .zip(out.chunks_exact_mut(w as usize * channels(dest)))
    {
        transform.transform(src, dst)?;
    }
    Ok(out)
}
fn transform16(
    profile: &ColorProfile,
    source: Layout,
    dest: Layout,
    pixels: &[u8],
    w: u32,
    h: u32,
) -> R<Vec<u8>> {
    let rgb = ColorProfile::new_srgb();
    let transform =
        profile.create_transform_16bit(source, &rgb, dest, TransformOptions::default())?;
    let mut out = alloc(bytes_len(w, h, channels(dest) * 2)?, 0u8)?;
    let mut row = alloc(w as usize * channels(source), 0u16)?;
    let mut result = alloc(w as usize * channels(dest), 0u16)?;
    for (src, dst) in pixels
        .chunks_exact(row.len() * 2)
        .zip(out.chunks_exact_mut(result.len() * 2))
    {
        for (sample, bytes) in row.iter_mut().zip(src.as_chunks::<2>().0.iter()) {
            *sample = u16::from_be_bytes([bytes[0], bytes[1]]);
        }
        transform.transform(&row, &mut result)?;
        for (sample, bytes) in result.iter().zip(dst.as_chunks_mut::<2>().0.iter_mut()) {
            bytes.copy_from_slice(&sample.to_be_bytes());
        }
    }
    Ok(out)
}

/// Map coordinates and dimensions for the same EXIF orientation as JPEG.
/// For animation use the full canvas to map the exact subframe rectangle;
/// disposal/blend semantics remain unchanged.
fn oriented_size(w: u32, h: u32, o: Orientation) -> (u32, u32) {
    match o {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    }
}
fn point(x: u32, y: u32, w: u32, h: u32, o: Orientation) -> (u32, u32) {
    match o {
        Orientation::NoTransforms => (x, y),
        Orientation::Rotate90 => (h - 1 - y, x),
        Orientation::Rotate180 => (w - 1 - x, h - 1 - y),
        Orientation::Rotate270 => (y, w - 1 - x),
        Orientation::FlipHorizontal => (w - 1 - x, y),
        Orientation::FlipVertical => (x, h - 1 - y),
        Orientation::Rotate90FlipH => (y, x),
        Orientation::Rotate270FlipH => (h - 1 - y, w - 1 - x),
    }
}
fn orient(pixels: Vec<u8>, w: u32, h: u32, bytes_per_pixel: usize, o: Orientation) -> R<Vec<u8>> {
    if o == Orientation::NoTransforms {
        return Ok(pixels);
    }
    let (dw, dh) = oriented_size(w, h, o);
    let mut result = alloc(bytes_len(dw, dh, bytes_per_pixel)?, 0u8)?;
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = point(x, y, w, h, o);
            let from = (y as usize * w as usize + x as usize) * bytes_per_pixel;
            let to = (dy as usize * dw as usize + dx as usize) * bytes_per_pixel;
            result[to..to + bytes_per_pixel].copy_from_slice(&pixels[from..from + bytes_per_pixel]);
        }
    }
    Ok(result)
}
fn oriented_offset(frame: png::FrameControl, w: u32, h: u32, o: Orientation) -> (u32, u32) {
    let a = point(frame.x_offset, frame.y_offset, w, h, o);
    let b = point(
        frame.x_offset + frame.width - 1,
        frame.y_offset + frame.height - 1,
        w,
        h,
        o,
    );
    (a.0.min(b.0), a.1.min(b.1))
}
fn png(source: &Path, destination: &Path) -> R<ImageInfo> {
    use png::{BitDepth, ColorType, Transformations};
    let mut decoder = png::Decoder::new(BufReader::new(File::open(source)?));
    // Expand palette/transparency without stripping 16-bit precision.
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let info = reader.info().clone();
    let orientation = info
        .exif_metadata
        .as_deref()
        .and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms);
    let (width, height) = oriented_size(info.width, info.height, orientation);
    let (source_color, depth) = reader.output_color_type();
    let source_layout = layout(source_color)?;
    let profile = info
        .icc_profile
        .as_deref()
        .map(ColorProfile::new_from_slice)
        .transpose()?;
    // An explicitly signaled CICP color space takes precedence over ICC/gAMA.
    // The encoder supports writing a new numeric cICP chunk, but simultaneous
    // arbitrary ICC/HDR transformation needs separate color qualification.
    if info.coding_independent_code_points.is_some() && profile.is_some() {
        return Err(
            "combined PNG CICP and ICC color interpretation needs a qualified transform".into(),
        );
    }
    let dest_color = if profile.is_some() {
        match source_color {
            ColorType::GrayscaleAlpha | ColorType::Rgba => ColorType::Rgba,
            _ => ColorType::Rgb,
        }
    } else {
        source_color
    };
    let dest_layout = layout(dest_color)?;
    let mut output_info = png::Info::with_size(width, height);
    output_info.color_type = dest_color;
    output_info.bit_depth = depth;
    if profile.is_some() {
        output_info.icc_profile = Some(ColorProfile::new_srgb().encode()?.into());
    } else {
        output_info.source_gamma = info.gamma();
        output_info.source_chromaticities = info.chromaticities();
        output_info.srgb = info.srgb;
    }
    let mut encoder =
        png::Encoder::with_info(BufWriter::new(File::create(destination)?), output_info)?;
    let separate = info.animation_control.is_some() && info.frame_control.is_none();
    if let Some(animation) = info.animation_control {
        encoder.set_animated(animation.num_frames, animation.num_plays)?;
        encoder.set_sep_def_img(separate)?;
    }
    let mut writer = encoder.write_header()?;
    // Rebuild numeric CICP rather than copying arbitrary metadata. The
    // input's original ICC/text/EXIF bytes are never attached.
    if let Some(c) = info.coding_independent_code_points {
        writer.write_chunk(
            png::chunk::cICP,
            &[
                c.color_primaries,
                c.transfer_function,
                c.matrix_coefficients,
                u8::from(c.is_video_full_range_image),
            ],
        )?;
    }
    if let Some(c) = info.content_light_level {
        let mut data = Vec::with_capacity(8);
        data.extend_from_slice(&c.max_content_light_level.to_be_bytes());
        data.extend_from_slice(&c.max_frame_average_light_level.to_be_bytes());
        writer.write_chunk(png::chunk::cLLI, &data)?;
    }
    if let Some(m) = info.mastering_display_color_volume {
        // PNG mastering-display chromaticities use 0.00002 units (unlike
        // cHRM's 0.00001). Serialize only the parsed numeric values.
        let mut data = Vec::with_capacity(24);
        for pair in [
            m.chromaticities.red,
            m.chromaticities.green,
            m.chromaticities.blue,
            m.chromaticities.white,
        ] {
            for v in [pair.0, pair.1] {
                let scaled = u16::try_from(v.into_scaled() / 2)?;
                data.extend_from_slice(&scaled.to_be_bytes());
            }
        }
        data.extend_from_slice(&m.max_luminance.to_be_bytes());
        data.extend_from_slice(&m.min_luminance.to_be_bytes());
        writer.write_chunk(png::chunk::mDCV, &data)?;
    }
    let frames = info
        .animation_control
        .map_or(1, |a| u64::from(a.num_frames) + u64::from(separate));
    let mut buffer = alloc(
        reader
            .output_buffer_size()
            .ok_or("unaddressable PNG frame")?,
        0u8,
    )?;
    for _ in 0..frames {
        let frame = reader.next_frame(&mut buffer)?;
        let control = reader.info().frame_control;
        let pixels = &buffer[..frame.buffer_size()];
        let data = if let Some(profile) = &profile {
            match depth {
                BitDepth::Eight => transform8(
                    profile,
                    source_layout,
                    dest_layout,
                    pixels,
                    frame.width,
                    frame.height,
                )?,
                BitDepth::Sixteen => transform16(
                    profile,
                    source_layout,
                    dest_layout,
                    pixels,
                    frame.width,
                    frame.height,
                )?,
                _ => return Err("unsupported unexpanded PNG depth".into()),
            }
        } else {
            pixels.to_vec()
        };
        let bytes_per_pixel =
            channels(dest_layout) * (if depth == BitDepth::Sixteen { 2 } else { 1 });
        let data = orient(
            data,
            frame.width,
            frame.height,
            bytes_per_pixel,
            orientation,
        )?;
        if let Some(c) = control {
            let (fw, fh) = oriented_size(c.width, c.height, orientation);
            let (x, y) = oriented_offset(c, info.width, info.height, orientation);
            writer.reset_frame_position()?;
            writer.set_frame_dimension(fw, fh)?;
            writer.set_frame_position(x, y)?;
            writer.set_frame_delay(c.delay_num, c.delay_den)?;
            writer.set_dispose_op(c.dispose_op)?;
            writer.set_blend_op(c.blend_op)?;
        }
        writer.write_image_data(&data)?;
    }
    reader.finish()?;
    writer.finish()?;
    Ok(ImageInfo { width, height })
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;
