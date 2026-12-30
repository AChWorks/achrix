// SPDX-License-Identifier: MPL-2.0
//! Clean public image representations. The original is never changed.
//! Keep meaningful numeric color signals, not arbitrary source metadata.
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, metadata::Orientation};
use moxcms::{
    ColorProfile, DataColorSpace, Layout, Transform8BitExecutor, Transform16BitExecutor,
    TransformOptions,
};
use std::{
    borrow::Cow,
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::Path,
    sync::Arc,
};

mod modern;
mod responsive;
pub use modern::is_avif;
pub use responsive::{Variant, variants};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Png,
    Jpeg,
    Webp,
    Avif,
    Svg,
}
impl Format {
    pub fn fallback(self) -> Self {
        match self {
            Self::Webp | Self::Avif => Self::Png,
            other => other,
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "png" => Some(Self::Png),
            "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            "avif" => Some(Self::Avif),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::Svg => "svg",
            Self::Jpeg => "jpeg",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
            Self::Svg => "image/svg+xml",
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
        Some(image::ImageFormat::WebP) => Ok(Format::Webp),
        _ if is_avif(File::open(path)?) => Ok(Format::Avif),
        _ if super::vector::recognize(path) => Ok(Format::Svg),
        _ => Err("unrecognized image source".into()),
    }
}
pub fn clean(source: &Path, destination: &Path, format: Format) -> R<ImageInfo> {
    match format {
        Format::Jpeg => jpeg(source, destination),
        Format::Png => png(source, destination),
        Format::Webp | Format::Avif => modern::clean(source, destination, format),
        Format::Svg => super::vector::clean(source, destination),
    }
}

// The selected ICC encoder writes wall-clock creation time regardless of
// the profile's creation_date_time field. Canonicalize only newly generated
// standard profiles, never input profiles. ICC header bytes 24..36 encode
// six big-endian u16 date/time fields. A fixed valid synthetic profile date
// is not the image/content date. The encoder leaves the profile ID zero.
fn clean_profile(mut profile: ColorProfile) -> R<Vec<u8>> {
    // The generated RGB matrix/TRCs carry the signal. Do not attach the
    // library's conflicting default limited-range/nonidentity CICP tag.
    profile.cicp = None;
    let mut bytes = profile.encode()?;
    if bytes.get(36..40) != Some(b"acsp") || bytes.get(84..100) != Some(&[0u8; 16]) {
        return Err("Unexpected generated ICC header".into());
    }
    let date = bytes
        .get_mut(24..36)
        .ok_or("Incomplete generated ICC header")?;
    date.copy_from_slice(&[0x07, 0xD0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
    Ok(bytes)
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
        let source_layout = match profile.color_space {
            DataColorSpace::Rgb => Layout::Rgb,
            DataColorSpace::Gray if matches!(image.color(), image::ColorType::L8) => Layout::Gray,
            _ => return Err("JPEG ICC source layout is not available from the decoder".into()),
        };
        let mut transform = PixelTransform::new(
            Some(&profile),
            source_layout,
            Layout::Rgb,
            png::BitDepth::Eight,
        )?;
        // Consume the decoder-owned buffer instead of cloning it in the
        // common RGB case. Do not invent CMYK samples from converted RGB.
        let source = match source_layout {
            Layout::Gray => image.into_luma8().into_raw(),
            _ => image.into_rgb8().into_raw(),
        };
        let pixels = transform.pixels(&source, w, h)?;
        encoder.set_icc_profile(clean_profile(rgb)?)?;
        encoder.write_image(pixels, w, h, image::ExtendedColorType::Rgb8)?;
    } else {
        // Unprofiled JPEG follows its decoder's normal color interpretation.
        let pixels = image.into_rgb8();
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
fn resize<T: Clone>(data: &mut Vec<T>, length: usize, value: T) -> R<()> {
    if length > data.len() {
        data.try_reserve_exact(length - data.len())?;
    }
    data.resize(length, value);
    Ok(())
}
fn alloc<T: Clone>(length: usize, value: T) -> R<Vec<T>> {
    let mut data = Vec::new();
    resize(&mut data, length, value)?;
    Ok(data)
}

enum Conversion {
    Identity,
    Eight(Arc<Transform8BitExecutor>),
    Sixteen {
        executor: Arc<Transform16BitExecutor>,
        source_row: Vec<u16>,
        result_row: Vec<u16>,
    },
}

/// Reuse the native color transform and its scratch buffers across rows
/// and animation frames. Identity conversion borrows the decoded bytes.
/// This is also the same conversion used by JPEG; the only difference is
/// the PNG byte order for 16-bit samples.
struct PixelTransform {
    source_channels: usize,
    dest_channels: usize,
    conversion: Conversion,
    output: Vec<u8>,
}
impl PixelTransform {
    fn new(
        profile: Option<&ColorProfile>,
        source: Layout,
        dest: Layout,
        depth: png::BitDepth,
    ) -> R<Self> {
        let conversion = if let Some(profile) = profile {
            let rgb = ColorProfile::new_srgb();
            match depth {
                png::BitDepth::Eight => Conversion::Eight(profile.create_transform_8bit(
                    source,
                    &rgb,
                    dest,
                    TransformOptions::default(),
                )?),
                png::BitDepth::Sixteen => Conversion::Sixteen {
                    executor: profile.create_transform_16bit(
                        source,
                        &rgb,
                        dest,
                        TransformOptions::default(),
                    )?,
                    source_row: Vec::new(),
                    result_row: Vec::new(),
                },
                _ => return Err("unsupported unexpanded PNG depth".into()),
            }
        } else {
            Conversion::Identity
        };
        Ok(Self {
            source_channels: channels(source),
            dest_channels: channels(dest),
            conversion,
            output: Vec::new(),
        })
    }
    fn pixels<'a>(&'a mut self, pixels: &'a [u8], w: u32, h: u32) -> R<&'a [u8]> {
        let (source, dest) = (self.source_channels, self.dest_channels);
        match &mut self.conversion {
            Conversion::Identity => return Ok(pixels),
            Conversion::Eight(executor) => {
                if pixels.len() != bytes_len(w, h, source)? {
                    return Err("invalid decoded image size".into());
                }
                resize(&mut self.output, bytes_len(w, h, dest)?, 0)?;
                for (src, dst) in pixels
                    .chunks_exact(w as usize * source)
                    .zip(self.output.chunks_exact_mut(w as usize * dest))
                {
                    executor.transform(src, dst)?;
                }
            }
            Conversion::Sixteen {
                executor,
                source_row,
                result_row,
            } => {
                if pixels.len() != bytes_len(w, h, source * 2)? {
                    return Err("invalid decoded image size".into());
                }
                resize(&mut self.output, bytes_len(w, h, dest * 2)?, 0)?;
                resize(source_row, bytes_len(w, 1, source)?, 0)?;
                resize(result_row, bytes_len(w, 1, dest)?, 0)?;
                for (src, dst) in pixels
                    .chunks_exact(source_row.len() * 2)
                    .zip(self.output.chunks_exact_mut(result_row.len() * 2))
                {
                    for (sample, bytes) in source_row.iter_mut().zip(src.as_chunks::<2>().0) {
                        *sample = u16::from_be_bytes(*bytes);
                    }
                    executor.transform(source_row, result_row)?;
                    for (sample, bytes) in result_row.iter().zip(dst.as_chunks_mut::<2>().0) {
                        *bytes = sample.to_be_bytes();
                    }
                }
            }
        }
        Ok(&self.output)
    }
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
fn orient(
    pixels: &[u8],
    w: u32,
    h: u32,
    bytes_per_pixel: usize,
    o: Orientation,
) -> R<Cow<'_, [u8]>> {
    if o == Orientation::NoTransforms {
        return Ok(Cow::Borrowed(pixels));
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
    Ok(Cow::Owned(result))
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
/// Canonical full-range SDR fallback for the PNG 3 standard sRGB and
/// Display P3 signals. Do not guess a fallback for other transfer/range
/// combinations, grayscale layouts or HDR. Original ICC bytes stay private.
fn cicp_fallback(c: png::CodingIndependentCodePoints, color: png::ColorType) -> R<ColorProfile> {
    let profile = match (
        c.color_primaries,
        c.transfer_function,
        c.matrix_coefficients,
        c.is_video_full_range_image,
        color,
    ) {
        (1, 13, 0, true, png::ColorType::Rgb | png::ColorType::Rgba) => ColorProfile::new_srgb(),
        (12, 13, 0, true, png::ColorType::Rgb | png::ColorType::Rgba) => {
            ColorProfile::new_display_p3()
        }
        _ => {
            return Err(
                "combined PNG CICP and ICC fallback is not qualified for this color signal".into(),
            );
        }
    };
    Ok(profile)
}

fn png(source: &Path, destination: &Path) -> R<ImageInfo> {
    use png::{BitDepth, ColorType, Transformations};
    let mut decoder = png::Decoder::new(BufReader::new(File::open(source)?));
    // Expand palette/transparency without stripping 16-bit precision.
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    let (canvas_w, canvas_h) = (info.width, info.height);
    let interlaced = info.interlaced;
    let orientation = info
        .exif_metadata
        .as_deref()
        .and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms);
    let (width, height) = oriented_size(canvas_w, canvas_h, orientation);
    let (source_color, depth) = reader.output_color_type();
    let source_layout = layout(source_color)?;
    // PNG 3 section 4.3 and 11.3.2: cICP is authoritative when
    // understood. Preserve those samples and regenerate an equivalent
    // standard fallback rather than transform under the lower-priority
    // source ICC or copy its potentially private metadata.
    let fallback = match (
        info.coding_independent_code_points,
        info.icc_profile.is_some(),
    ) {
        (Some(c), true) => Some(cicp_fallback(c, source_color)?),
        _ => None,
    };
    let profile = if fallback.is_some() {
        None
    } else {
        info.icc_profile
            .as_deref()
            .map(ColorProfile::new_from_slice)
            .transpose()?
    };
    let dest_color = if profile.is_some() {
        match source_color {
            ColorType::GrayscaleAlpha | ColorType::Rgba => ColorType::Rgba,
            _ => ColorType::Rgb,
        }
    } else {
        source_color
    };
    let dest_layout = layout(dest_color)?;
    let mut transform = PixelTransform::new(profile.as_ref(), source_layout, dest_layout, depth)?;
    let mut output_info = png::Info::with_size(width, height);
    output_info.color_type = dest_color;
    output_info.bit_depth = depth;
    if let Some(fallback) = fallback {
        output_info.icc_profile = Some(clean_profile(fallback)?.into());
    } else if profile.is_some() {
        output_info.icc_profile = Some(clean_profile(ColorProfile::new_srgb())?.into());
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
    // Straight non-interlaced still images have no cross-row dependency
    // in the public raster. Stream even color-managed 16-bit samples;
    // retain the full-frame path only for actual reordering/animation.
    if frames == 1
        && info.animation_control.is_none()
        && !interlaced
        && orientation == Orientation::NoTransforms
    {
        let line_size = reader
            .output_line_size(canvas_w)
            .ok_or("unaddressable PNG row")?;
        let mut row = alloc(line_size, 0u8)?;
        let mut stream = writer.stream_writer()?;
        let mut rows = 0;
        while reader.read_row(&mut row)?.is_some() {
            stream.write_all(transform.pixels(&row, canvas_w, 1)?)?;
            rows += 1;
        }
        if rows != canvas_h {
            return Err("incomplete PNG rows".into());
        }
        reader.finish()?;
        stream.finish()?;
        writer.finish()?;
        return Ok(ImageInfo { width, height });
    }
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
        let data = transform.pixels(pixels, frame.width, frame.height)?;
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
            let (x, y) = oriented_offset(c, canvas_w, canvas_h, orientation);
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
