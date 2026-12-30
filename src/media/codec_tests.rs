// SPDX-License-Identifier: MPL-2.0
//! Exercise the actual production codec with generated, known samples.
//! Decode the output independently of the production coordinate routine.
use super::*;
use png::{BitDepth, BlendOp, ColorType, DisposeOp};

fn exif(orientation: u8) -> Vec<u8> {
    // Little-endian TIFF, one orientation IFD entry.
    let mut bytes = vec![
        b'I',
        b'I',
        42,
        0,
        8,
        0,
        0,
        0,
        1,
        0,
        0x12,
        1,
        3,
        0,
        1,
        0,
        0,
        0,
        orientation,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    bytes.extend(b"private synthetic metadata");
    bytes
}

#[test]
fn png_precision_orientation_and_metadata() -> R<()> {
    let work = tempfile::tempdir()?;
    let source = work.path().join("source.png");
    let clean_path = work.path().join("clean.png");
    let pixels: Vec<[u16; 4]> = (1..=6u16)
        .map(|n| [n * 4321, 65535 - n * 1777, n * 293, 65535 - n * 3210])
        .collect();
    let serialize = |samples: &[[u16; 4]]| {
        samples
            .iter()
            .flatten()
            .flat_map(|n| n.to_be_bytes())
            .collect::<Vec<_>>()
    };
    let gamma = png::ScaledFloat::new(0.42);
    let chroma =
        png::SourceChromaticities::new((0.3127, 0.329), (0.64, 0.33), (0.30, 0.60), (0.15, 0.06));
    let mut info = png::Info::with_size(3, 2);
    info.color_type = ColorType::Rgba;
    info.bit_depth = BitDepth::Sixteen;
    info.source_gamma = Some(gamma);
    info.source_chromaticities = Some(chroma);
    info.exif_metadata = Some(exif(6).into());
    let mut encoder = png::Encoder::with_info(File::create(&source)?, info)?;
    encoder.add_text_chunk("Description".into(), "private synthetic metadata".into())?;
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&serialize(&pixels))?;
    writer.finish()?;
    let before = std::fs::read(&source)?;
    let size = clean(&source, &clean_path, Format::Png)?;
    assert_eq!((size.width, size.height), (2, 3));
    assert_eq!(std::fs::read(&source)?, before);
    let mut reader = png::Decoder::new(BufReader::new(File::open(&clean_path)?)).read_info()?;
    assert_eq!(reader.info().bit_depth, BitDepth::Sixteen);
    assert_eq!(reader.info().color_type, ColorType::Rgba);
    assert_eq!(reader.info().gamma(), Some(gamma));
    assert_eq!(reader.info().chromaticities(), Some(chroma));
    assert!(reader.info().exif_metadata.is_none());
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let f = reader.next_frame(&mut buffer)?;
    let expected = [
        pixels[3], pixels[0], pixels[4], pixels[1], pixels[5], pixels[2],
    ];
    assert_eq!(&buffer[..f.buffer_size()], serialize(&expected));
    reader.finish()?;
    assert!(reader.info().uncompressed_latin1_text.is_empty());
    assert!(
        !std::fs::read(&clean_path)?
            .windows(17)
            .any(|s| s == b"private synthetic")
    );
    Ok(())
}

#[test]
fn apng_preserves_frames_timing_blend_disposal_and_default_image() -> R<()> {
    for separate in [false, true] {
        let work = tempfile::tempdir()?;
        let source = work.path().join("source.png");
        let clean_path = work.path().join("clean.png");
        let mut info = png::Info::with_size(3, 2);
        info.color_type = ColorType::Rgba;
        info.exif_metadata = Some(exif(6).into());
        let mut encoder = png::Encoder::with_info(File::create(&source)?, info)?;
        encoder.set_animated(2, 3)?;
        encoder.set_sep_def_img(separate)?;
        encoder.add_text_chunk("Description".into(), "private synthetic metadata".into())?;
        let mut writer = encoder.write_header()?;
        if separate {
            writer.write_image_data(&[9; 24])?;
        }
        let first = [
            1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255, 13, 14, 15, 255, 16, 17, 18,
            255,
        ];
        writer.set_frame_delay(1, 5)?;
        writer.write_image_data(&first)?;
        writer.set_frame_dimension(2, 1)?;
        writer.set_frame_position(1, 1)?;
        writer.set_frame_delay(7, 100)?;
        writer.set_blend_op(BlendOp::Over)?;
        writer.set_dispose_op(DisposeOp::Previous)?;
        writer.write_image_data(&[40, 41, 42, 128, 50, 51, 52, 64])?;
        writer.finish()?;
        let before = std::fs::read(&source)?;
        let size = clean(&source, &clean_path, Format::Png)?;
        assert_eq!((size.width, size.height), (2, 3));
        assert_eq!(std::fs::read(&source)?, before);
        let mut reader = png::Decoder::new(BufReader::new(File::open(&clean_path)?)).read_info()?;
        assert!(
            variants(
                &clean_path,
                Format::Png,
                &[1],
                Some(82),
                Some(76),
                work.path()
            )?
            .is_empty()
        );
        let animation = reader.info().animation_control.unwrap();
        assert_eq!((animation.num_frames, animation.num_plays), (2, 3));
        assert_eq!(reader.info().frame_control.is_none(), separate);
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        if separate {
            let f = reader.next_frame(&mut bytes)?;
            assert_eq!(&bytes[..f.buffer_size()], &[9; 24]);
            assert!(reader.info().frame_control.is_none());
        }
        let f = reader.next_frame(&mut bytes)?;
        assert_eq!((f.width, f.height), (2, 3));
        assert_eq!(
            &bytes[..f.buffer_size()],
            &[
                10, 11, 12, 255, 1, 2, 3, 255, 13, 14, 15, 255, 4, 5, 6, 255, 16, 17, 18, 255, 7,
                8, 9, 255
            ]
        );
        let control = reader.info().frame_control.unwrap();
        assert_eq!((control.delay_num, control.delay_den), (1, 5));
        let f = reader.next_frame(&mut bytes)?;
        assert_eq!((f.width, f.height), (1, 2));
        assert_eq!(
            &bytes[..f.buffer_size()],
            &[40, 41, 42, 128, 50, 51, 52, 64]
        );
        let c = reader.info().frame_control.unwrap();
        assert_eq!((c.x_offset, c.y_offset, c.width, c.height), (0, 1, 1, 2));
        assert_eq!(
            (c.delay_num, c.delay_den, c.dispose_op, c.blend_op),
            (7, 100, DisposeOp::Previous, BlendOp::Over)
        );
        reader.finish()?;
        assert!(reader.info().exif_metadata.is_none());
        assert!(reader.info().uncompressed_latin1_text.is_empty());
    }
    Ok(())
}

#[test]
fn jpeg_color_orientation_and_private_original() -> R<()> {
    let work = tempfile::tempdir()?;
    let source = work.path().join("source.jpg");
    let output = work.path().join("clean.jpg");
    let profile = ColorProfile::new_display_p3();
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(File::create(&source)?, 100);
    encoder.set_exif_metadata(exif(6))?;
    encoder.set_icc_profile(profile.encode()?)?;
    let mut pixels = Vec::new();
    for _y in 0..32 {
        for x in 0..48 {
            pixels.extend(if x < 24 {
                [180u8, 90, 60]
            } else {
                [70, 140, 190]
            });
        }
    }
    encoder.write_image(&pixels, 48, 32, image::ExtendedColorType::Rgb8)?;
    let before = std::fs::read(&source)?;
    let size = clean(&source, &output, Format::Jpeg)?;
    assert_eq!((size.width, size.height), (32, 48));
    assert_eq!(std::fs::read(&source)?, before);
    let mut decoder = ImageReader::open(&output)?
        .with_guessed_format()?
        .into_decoder()?;
    assert!(decoder.exif_metadata()?.is_none());
    assert_eq!(
        decoder.icc_profile()?.unwrap(),
        clean_profile(ColorProfile::new_srgb())?
    );
    let image = DynamicImage::from_decoder(decoder)?.to_rgb8();
    // Compare representative interior pixels after wide-gamut conversion.
    // JPEG is lossy, so allow a small codec tolerance rather than bit equality.
    let transform = profile.create_transform_8bit(
        Layout::Rgb,
        &ColorProfile::new_srgb(),
        Layout::Rgb,
        TransformOptions::default(),
    )?;
    let mut expected = [0; 6];
    transform.transform(&[180, 90, 60, 70, 140, 190], &mut expected)?;
    for (position, target) in [((16, 12), &expected[..3]), ((16, 36), &expected[3..])] {
        let p = image.get_pixel(position.0, position.1);
        assert!(
            p.0.iter().zip(target).all(|(a, b)| a.abs_diff(*b) <= 4),
            "{p:?} versus {target:?}"
        );
    }
    Ok(())
}

/// Run separately with /usr/bin/time -v (or the host's equivalent). The
/// synthetic source and independent output verification both stream rows,
/// so the measured peak reflects the production clean-image path.
#[test]
#[ignore = "optional representative large-image resource sample"]
fn large_png_resource_sample() -> R<()> {
    use std::io::Write;
    use std::time::Instant;
    let work = tempfile::tempdir()?;
    let source = work.path().join("large.png");
    let output = work.path().join("clean.png");
    let (w, h) = (3072u32, 2048u32);
    let samples = |y: u32| {
        (0..w)
            .flat_map(|x| {
                let n = (x * 97 + y * 53) as u16;
                [n, n.wrapping_mul(3), n.rotate_left(5), 65535 - n]
                    .into_iter()
                    .flat_map(u16::to_be_bytes)
            })
            .collect::<Vec<_>>()
    };
    let gamma = png::ScaledFloat::new(0.42);
    let mut info = png::Info::with_size(w, h);
    info.color_type = ColorType::Rgba;
    info.bit_depth = BitDepth::Sixteen;
    info.source_gamma = Some(gamma);
    let mut encoder = png::Encoder::with_info(BufWriter::new(File::create(&source)?), info)?;
    encoder.add_text_chunk("Description".into(), "private fixture".into())?;
    let mut writer = encoder.write_header()?;
    {
        let mut stream = writer.stream_writer()?;
        for y in 0..h {
            stream.write_all(&samples(y))?;
        }
        stream.finish()?;
    }
    writer.finish()?;
    let bytes_before = std::fs::read(&source)?;
    let start = Instant::now();
    let info = clean(&source, &output, Format::Png)?;
    let elapsed = start.elapsed();
    assert_eq!((info.width, info.height), (w, h));
    assert_eq!(std::fs::read(&source)?, bytes_before);
    let mut reader = png::Decoder::new(BufReader::new(File::open(&output)?)).read_info()?;
    assert_eq!(reader.info().bit_depth, BitDepth::Sixteen);
    assert_eq!(reader.info().color_type, ColorType::Rgba);
    assert_eq!(reader.info().gamma(), Some(gamma));
    for y in 0..h {
        assert_eq!(reader.next_row()?.expect("retained row").data(), samples(y));
    }
    assert!(reader.next_row()?.is_none());
    reader.finish()?;
    assert!(reader.info().uncompressed_latin1_text.is_empty());
    println!(
        "large PNG: {w}x{h}, decoded_bytes={}, input_bytes={}, output_bytes={}, clean_ms={}",
        u64::from(w) * u64::from(h) * 8,
        bytes_before.len(),
        std::fs::metadata(&output)?.len(),
        elapsed.as_millis()
    );
    Ok(())
}

#[test]
fn streamed_png_palette_alpha_and_truncated_source() -> R<()> {
    let work = tempfile::tempdir()?;
    let source = work.path().join("palette.png");
    let output = work.path().join("clean.png");
    let mut encoder = png::Encoder::new(File::create(&source)?, 4, 2);
    encoder.set_color(ColorType::Indexed);
    encoder.set_depth(BitDepth::Two);
    encoder.set_palette(vec![12, 34, 56, 78, 90, 123, 144, 167, 190, 211, 222, 233]);
    encoder.set_trns(vec![0, 64, 128, 255]);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[0b00_01_10_11, 0b11_10_01_00])?;
    writer.finish()?;
    clean(&source, &output, Format::Png)?;
    let mut reader = png::Decoder::new(BufReader::new(File::open(&output)?)).read_info()?;
    assert_eq!(
        reader.output_color_type(),
        (ColorType::Rgba, BitDepth::Eight)
    );
    let expected = [
        [12, 34, 56, 0],
        [78, 90, 123, 64],
        [144, 167, 190, 128],
        [211, 222, 233, 255],
    ];
    assert_eq!(reader.next_row()?.unwrap().data(), expected.as_flattened());
    let reversed = [expected[3], expected[2], expected[1], expected[0]];
    assert_eq!(reader.next_row()?.unwrap().data(), reversed.as_flattened());
    assert!(reader.next_row()?.is_none());
    reader.finish()?;
    let original = std::fs::read(&source)?;
    // A truncated final IDAT must not produce a successful clean raster.
    std::fs::write(&source, &original[..original.len() / 2])?;
    assert!(clean(&source, &output, Format::Png).is_err());
    Ok(())
}

#[test]
fn streamed_and_rotated_png_icc_preserve_precision_and_alpha() -> R<()> {
    for gray in [false, true] {
        for depth in [BitDepth::Eight, BitDepth::Sixteen] {
            let profile = if gray {
                ColorProfile::new_gray_with_gamma(2.2)
            } else {
                ColorProfile::new_display_p3()
            };
            // The actual admitted ICC is its serialized profile, whose
            // fixed-point encoding can round the generated floating values.
            let encoded_profile = profile.encode()?;
            let profile = ColorProfile::new_from_slice(&encoded_profile)?;
            let src_layout = if gray {
                Layout::GrayAlpha
            } else {
                Layout::Rgba
            };
            let samples = if gray {
                vec![3000u16, 7000, 22000, 30000, 45000, 50000, 60000, 65535]
            } else {
                vec![
                    12000, 26000, 50000, 7000, 40000, 24000, 12000, 30000, 18000, 48000, 27000,
                    50000, 55000, 30000, 42000, 65535,
                ]
            };
            let native = if depth == BitDepth::Sixteen {
                samples
                    .iter()
                    .flat_map(|n| n.to_be_bytes())
                    .collect::<Vec<_>>()
            } else {
                samples.iter().map(|n| (n / 257) as u8).collect::<Vec<_>>()
            };
            let expected = if depth == BitDepth::Sixteen {
                let mut result = [0u16; 16];
                profile
                    .create_transform_16bit(
                        src_layout,
                        &ColorProfile::new_srgb(),
                        Layout::Rgba,
                        TransformOptions::default(),
                    )?
                    .transform(&samples, &mut result)?;
                for (sample, out) in samples
                    .chunks_exact(channels(src_layout))
                    .zip(result.as_chunks::<4>().0)
                {
                    assert_eq!(sample.last(), out.last());
                }
                result
                    .iter()
                    .flat_map(|n| n.to_be_bytes())
                    .collect::<Vec<_>>()
            } else {
                let mut result = [0u8; 16];
                profile
                    .create_transform_8bit(
                        src_layout,
                        &ColorProfile::new_srgb(),
                        Layout::Rgba,
                        TransformOptions::default(),
                    )?
                    .transform(&native, &mut result)?;
                for (sample, out) in native
                    .chunks_exact(channels(src_layout))
                    .zip(result.as_chunks::<4>().0)
                {
                    assert_eq!(sample.last(), out.last());
                }
                result.to_vec()
            };
            let work = tempfile::tempdir()?;
            for rotation in [1, 6] {
                let source = work.path().join(format!("{rotation}-source.png"));
                let output = work.path().join(format!("{rotation}-clean.png"));
                let mut info = png::Info::with_size(2, 2);
                info.color_type = if gray {
                    ColorType::GrayscaleAlpha
                } else {
                    ColorType::Rgba
                };
                info.bit_depth = depth;
                info.icc_profile = Some(encoded_profile.clone().into());
                info.exif_metadata = Some(exif(rotation).into());
                let mut encoder = png::Encoder::with_info(File::create(&source)?, info)?;
                encoder.add_text_chunk("Description".into(), "private fixture".into())?;
                let mut writer = encoder.write_header()?;
                writer.write_image_data(&native)?;
                writer.finish()?;
                let original = std::fs::read(&source)?;
                clean(&source, &output, Format::Png)?;
                let bytes = std::fs::read(&output)?;
                clean(&source, &output, Format::Png)?;
                assert_eq!(std::fs::read(&output)?, bytes, "same source determinism");
                assert_eq!(std::fs::read(&source)?, original);
                let mut reader =
                    png::Decoder::new(BufReader::new(File::open(&output)?)).read_info()?;
                assert_eq!(reader.output_color_type(), (ColorType::Rgba, depth));
                assert_eq!(
                    reader.info().icc_profile.as_deref(),
                    Some(clean_profile(ColorProfile::new_srgb())?.as_slice())
                );
                assert!(reader.info().exif_metadata.is_none());
                let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
                let frame = reader.next_frame(&mut decoded)?;
                let stride = if depth == BitDepth::Sixteen { 8 } else { 4 };
                let pixels = expected.chunks_exact(stride).collect::<Vec<_>>();
                let wanted = if rotation == 1 {
                    expected.clone()
                } else {
                    [pixels[2], pixels[0], pixels[3], pixels[1]].concat()
                };
                assert_eq!(&decoded[..frame.buffer_size()], wanted);
                reader.finish()?;
                assert!(reader.info().uncompressed_latin1_text.is_empty());
            }
        }
    }
    Ok(())
}

#[test]
fn combined_png_cicp_preserves_sdr_samples_and_rebuilds_fallback() -> R<()> {
    use moxcms::{LocalizableString, ProfileText};
    for primaries in [1u8, 12] {
        for depth in [BitDepth::Eight, BitDepth::Sixteen] {
            let work = tempfile::tempdir()?;
            let source = work.path().join("source.png");
            let output = work.path().join("clean.png");
            // Deliberately conflicting lower-priority fallback with private
            // metadata. It must neither recolor cICP samples nor be copied.
            let mut old = ColorProfile::new_adobe_rgb();
            old.description = Some(ProfileText::Localizable(vec![LocalizableString::new(
                "en".into(),
                "US".into(),
                "private source profile".into(),
            )]));
            let mut info = png::Info::with_size(2, 1);
            info.color_type = ColorType::Rgba;
            info.bit_depth = depth;
            info.icc_profile = Some(old.encode()?.into());
            let mut encoder = png::Encoder::with_info(File::create(&source)?, info)?;
            encoder.add_text_chunk("Private".into(), "private original text".into())?;
            let mut writer = encoder.write_header()?;
            writer.write_chunk(png::chunk::cICP, &[primaries, 13, 0, 1])?;
            let pixels = if depth == BitDepth::Eight {
                vec![24, 51, 98, 128, 200, 120, 32, 255]
            } else {
                [24u16, 5100, 9800, 12800, 20000, 12000, 3200, 65535]
                    .iter()
                    .flat_map(|n| n.to_be_bytes())
                    .collect()
            };
            writer.write_image_data(&pixels)?;
            writer.finish()?;
            let before = std::fs::read(&source)?;
            let size = clean(&source, &output, Format::Png)?;
            assert_eq!((size.width, size.height), (2, 1));
            assert_eq!(std::fs::read(&source)?, before);
            let mut reader = png::Decoder::new(BufReader::new(File::open(&output)?)).read_info()?;
            assert_eq!(reader.info().bit_depth, depth);
            let c = reader.info().coding_independent_code_points.unwrap();
            assert_eq!(
                (
                    c.color_primaries,
                    c.transfer_function,
                    c.matrix_coefficients,
                    c.is_video_full_range_image
                ),
                (primaries, 13, 0, true)
            );
            let expected = if primaries == 1 {
                ColorProfile::new_srgb()
            } else {
                ColorProfile::new_display_p3()
            };
            let parsed =
                ColorProfile::new_from_slice(reader.info().icc_profile.as_deref().unwrap())?;
            assert!(parsed.cicp.is_none());
            let transform = |profile: &ColorProfile| -> R<Vec<u8>> {
                let mut result = vec![0u8; 12];
                profile
                    .create_transform_8bit(
                        Layout::Rgb,
                        &ColorProfile::new_srgb(),
                        Layout::Rgb,
                        TransformOptions::default(),
                    )?
                    .transform(
                        &[25, 51, 98, 200, 120, 32, 128, 128, 128, 255, 0, 0],
                        &mut result,
                    )?;
                Ok(result)
            };
            for (a, b) in transform(&parsed)?.iter().zip(transform(&expected)?) {
                assert!(a.abs_diff(b) <= 1);
            }
            assert!(!format!("{:?}", parsed.description).contains("private source profile"));
            let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut buffer)?;
            assert_eq!(buffer, pixels);
            reader.finish()?;
            assert!(reader.info().uncompressed_latin1_text.is_empty());
        }
    }
    Ok(())
}

#[test]
fn generated_icc_profile_is_independent_of_wall_clock() -> R<()> {
    let first = clean_profile(ColorProfile::new_srgb())?;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = clean_profile(ColorProfile::new_srgb())?;
    assert_eq!(first, second);
    let parsed = ColorProfile::new_from_slice(&second)?;
    assert_eq!(
        parsed.creation_date_time,
        moxcms::ColorDateTime {
            year: 2000,
            month: 1,
            day_of_the_month: 1,
            hours: 0,
            minutes: 0,
            seconds: 0,
        }
    );
    assert!(parsed.cicp.is_none());
    Ok(())
}

#[test]
fn webp_and_avif_fallbacks_keep_orientation_alpha_and_not_private_metadata() -> R<()> {
    use ravif::{BitDepth as Depth, Encoder, Img};
    let work = tempfile::tempdir()?;
    let (w, h) = (41u32, 23u32);
    let image = image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([
            (120 + x * 2) as u8,
            (145 + y * 3) as u8,
            95,
            (15 + x * 6) as u8,
        ])
    });
    for (format, depth16) in [
        (Format::Webp, false),
        (Format::Avif, false),
        (Format::Avif, true),
    ] {
        let source = work.path().join("source");
        let path = work.path().join("clean.png");
        if format == Format::Webp {
            let mut encoder =
                image::codecs::webp::WebPEncoder::new_lossless(File::create(&source)?);
            encoder.set_exif_metadata(exif(6))?;
            encoder.set_icc_profile(clean_profile(ColorProfile::new_srgb())?)?;
            encoder.write_image(&image, w, h, image::ExtendedColorType::Rgba8)?;
        } else {
            let data = Encoder::new()
                .with_speed(8)
                .with_bit_depth(if depth16 { Depth::Ten } else { Depth::Eight })
                .with_quality(95.)
                .with_alpha_quality(100.)
                .with_exif(exif(6))
                .encode_rgba(Img::new(
                    rgb::bytemuck::cast_slice(&image),
                    w as usize,
                    h as usize,
                ))?;
            std::fs::write(&source, data.avif_file)?;
        }
        let input = std::fs::read(&source)?;
        assert_eq!(recognize(&source)?, format);
        assert_eq!(format.fallback(), Format::Png);
        assert_eq!(Format::from_name(format.name()), Some(format));
        assert_eq!(format.mime(), format!("image/{}", format.name()));
        let info = clean(&source, &path, format)?;
        assert_eq!((info.width, info.height), (h, w));
        assert_eq!(std::fs::read(&source)?, input);
        let clean_data = std::fs::read(&path)?;
        assert!(!clean_data.windows(17).any(|s| s == b"private synthetic"));
        let decoded = image::load_from_memory(&clean_data)?;
        assert_eq!(
            decoded.color(),
            if depth16 {
                image::ColorType::Rgba16
            } else {
                image::ColorType::Rgba8
            }
        );
        let rotated = decoded.into_rgba8();
        for (x, y, pixel) in image.enumerate_pixels() {
            let actual = rotated.get_pixel(h - y - 1, x);
            assert!(
                actual[3].abs_diff(pixel[3]) <= 1,
                "alpha {:?} != {:?}",
                actual,
                pixel
            );
            assert!(
                actual[0].abs_diff(pixel[0]) < 15,
                "color {:?} != {:?}",
                actual,
                pixel
            );
        }
    }
    Ok(())
}

#[test]
fn recognize_brands_and_decline_malformed_or_animated_modern_sources() -> R<()> {
    let work = tempfile::tempdir()?;
    let path = work.path().join("input");
    let out = work.path().join("fallback");
    for header in [
        &b"\0\0\0\x14ftypmif1\0\0\0\0avif"[..],
        b"\0\0\0\x10ftypavis\0\0\0\0",
    ] {
        assert!(is_avif(header));
        std::fs::write(&path, header)?;
        assert_eq!(recognize(&path)?, Format::Avif);
        let failure = clean(&path, &out, Format::Avif).unwrap_err();
        if &header[8..12] == b"avis" {
            assert!(failure.to_string().contains("animated"));
        }
        assert!(!out.exists());
    }
    assert!(!is_avif(&b"\0\0\0\x10ftypmif1avifavis"[..]));
    std::fs::write(&path, b"RIFF\0\0\0\0WEBP")?;
    assert!(clean(&path, &out, Format::Webp).is_err());
    let config = webp::WebPConfig::new().unwrap();
    let mut encoder = webp::AnimEncoder::new(8, 8, &config);
    encoder.add_frame(webp::AnimFrame::from_rgb(&[0; 8 * 8 * 3], 8, 8, 0));
    encoder.add_frame(webp::AnimFrame::from_rgb(&[255; 8 * 8 * 3], 8, 8, 100));
    std::fs::write(&path, &*encoder.encode())?;
    assert_eq!(recognize(&path)?, Format::Webp);
    assert!(
        clean(&path, &out, Format::Webp)
            .unwrap_err()
            .to_string()
            .contains("animated")
    );
    assert!(!out.exists());
    Ok(())
}

#[test]
fn variants_use_actual_sizes_and_preserve_geometry_without_upscaling() -> R<()> {
    let work = tempfile::tempdir()?;
    let path = work.path().join("base.png");
    let base = image::RgbaImage::from_fn(151, 99, |x, y| {
        let p = x * 171 + y * 313 + x * y * 241;
        image::Rgba([p as u8, (p >> 3) as u8, (p >> 6) as u8, (x + 64) as u8])
    });
    base.save(&path)?;
    let widths = [83, 83, 151, 301, 39];
    let variants_out = variants(&path, Format::Png, &widths, Some(82), Some(76), work.path())?;
    let mut seen = std::collections::HashSet::new();
    let mut fallback_bytes = std::fs::metadata(&path)?.len();
    for v in &variants_out {
        assert!(seen.insert((v.format.name(), v.width)));
        assert_eq!(recognize(&v.path)?, v.format);
        assert!([39, 83, 151].contains(&v.width));
        assert_eq!(v.height, (v.width * 99 + 75) / 151);
        let len = std::fs::metadata(&v.path)?.len();
        assert!(len < fallback_bytes);
        if v.format == Format::Png {
            assert!(v.width < 151);
            fallback_bytes = len;
        }
        let decoded = work.path().join("check.png");
        let info = clean(&v.path, &decoded, v.format)?;
        assert_eq!((info.width, info.height), (v.width, v.height));
        assert!(image::open(&decoded)?.color().has_alpha());
    }
    assert!(seen.contains(&("png", 83)) && seen.contains(&("png", 39)));
    assert!(seen.contains(&("webp", 151)));
    assert!(variants(&path, Format::Png, &[], Some(0), None, work.path()).is_err());
    assert!(variants(&path, Format::Png, &[0], None, None, work.path()).is_err());
    assert!(variants(&path, Format::Svg, &widths, Some(80), Some(80), work.path())?.is_empty());
    Ok(())
}

#[test]
fn resize_filters_linear_light_and_premultiplied_alpha() -> R<()> {
    for alpha in [false, true] {
        let work = tempfile::tempdir()?;
        let path = work.path().join("base.png");
        let source = image::RgbaImage::from_fn(256, 64, |x, y| {
            image::Rgba(match (alpha, x % 2) {
                (false, 0) => [0, 0, 0, 255],
                (false, _) => [255, 255, 255, 255],
                (true, 0) => [255, 0, 0, 255],
                (true, _) => [0, y as u8, 255, 0],
            })
        });
        source.save(&path)?;
        let choices = variants(&path, Format::Png, &[64], None, None, work.path())?;
        assert_eq!(choices.len(), 1);
        let scaled = image::open(&choices[0].path)?.into_rgba8();
        let sample = scaled.get_pixel(32, 8);
        if alpha {
            assert!(
                sample[0] > 250 && sample[2] < 3 && sample[3].abs_diff(128) <= 1,
                "{sample:?}"
            );
        } else {
            assert!(
                sample[0].abs_diff(188) <= 1 && sample[3] == 255,
                "{sample:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn efficient_jpeg_fallback_and_smaller_modern_sources_round_trip() -> R<()> {
    let work = tempfile::tempdir()?;
    let path = work.path().join("base.jpeg");
    let image = image::RgbImage::from_fn(127, 83, |x, y| {
        image::Rgb([(x * 2) as u8, (y * 3) as u8, (x.wrapping_mul(y)) as u8])
    });
    image::codecs::jpeg::JpegEncoder::new_with_quality(File::create(&path)?, 95)
        .encode_image(&image)?;
    let choices = variants(&path, Format::Jpeg, &[62, 400], None, Some(70), work.path())?;
    assert!(
        choices
            .iter()
            .any(|v| v.format == Format::Jpeg && v.width == 62)
    );
    assert!(
        choices
            .iter()
            .any(|v| v.format == Format::Avif && v.width == 127)
    );
    for choice in choices {
        assert!(choice.width <= 127);
        let output = work.path().join("roundtrip");
        let info = clean(&choice.path, &output, choice.format)?;
        assert_eq!((info.width, info.height), (choice.width, choice.height));
    }
    Ok(())
}

#[cfg(test)]
#[laravel::test]
#[ignore = "focused shared execution probe, run each mode in a fresh process"]
async fn shared_decode_cost() {
    let shared = std::env::var("ACHRIX_TEST_SHARED")
        .unwrap()
        .parse::<bool>()
        .unwrap();
    let app = laravel::Application::configure().create();
    app.scope(async || {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpg");
        image::RgbImage::from_pixel(1024, 1024, image::Rgb([90, 40, 150]))
            .save(&source)
            .unwrap();
        let mut jobs = Vec::new();
        for i in 0..6 {
            let source = source.clone();
            let out = dir.path().join(format!("{i}.jpg"));
            jobs.push(laravel::task::spawn(async move {
                let decode = move || {
                    let info = clean(&source, &out, Format::Jpeg).unwrap();
                    assert_eq!((info.width, info.height), (1024, 1024));
                    crate::digest::bytes(&std::fs::read(out).unwrap())
                };
                if shared {
                    crate::execution::acquire(uuid::Uuid::from_u128(i % 2 + 1), "media")
                        .await
                        .run(decode)
                        .await
                        .unwrap()
                } else {
                    laravel::task::spawn_blocking(decode).await.unwrap()
                }
            }));
        }
        let mut outputs = std::collections::BTreeSet::new();
        for job in jobs {
            outputs.insert(job.await.unwrap());
        }
        assert_eq!(outputs.len(), 1);
    })
    .await;
}
