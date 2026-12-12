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
        ColorProfile::new_srgb().encode()?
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
