// SPDX-License-Identifier: MPL-2.0
//! Portable v1 source archive. Never extract by archive path; each asset
//! streams to a disposable private file and receives a verified identity.
use super::model::{self, AssetKind, AssetRef, ExternalResources, Layout, Setting, Sources, Theme};
use crate::editorial::store::invalid;
use laravel::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    format_version: u32,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    settings: BTreeMap<String, Setting>,
    #[serde(default)]
    external_resources: ExternalResources,
    #[serde(default)]
    assets: BTreeMap<String, AssetKind>,
    #[serde(default)]
    layouts: Vec<Layout>,
    #[serde(default)]
    parts: Vec<String>,
}

pub(crate) struct StagedAsset {
    pub reference: AssetRef,
    pub file: NamedTempFile,
}
pub(crate) struct Imported {
    pub theme: Theme,
    pub staged: Vec<StagedAsset>,
}

fn archive_error(error: impl std::fmt::Display) -> laravel::Error {
    invalid(&format!("Theme ZIP: {error}"))
}

// Stream UTF-8 validation for potentially large text assets; avoid a
// second corpus-sized allocation merely to check encoding.
fn utf8(file: &mut File) -> std::io::Result<bool> {
    let mut buffer = [0u8; 64 * 1024 + 3];
    let mut carry = 0;
    loop {
        let n = file.read(&mut buffer[carry..])?;
        if n == 0 {
            return Ok(carry == 0);
        }
        let len = carry + n;
        match std::str::from_utf8(&buffer[..len]) {
            Ok(_) => carry = 0,
            Err(e) if e.error_len().is_none() => {
                carry = len - e.valid_up_to();
                buffer.copy_within(e.valid_up_to()..len, 0);
            }
            Err(_) => return Ok(false),
        }
    }
}
fn validate_asset(file: &mut File, kind: AssetKind) -> Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let valid = match kind {
        AssetKind::Css | AssetKind::Javascript | AssetKind::Text => utf8(file)?,
        AssetKind::Json => serde_json::from_reader::<_, serde::de::IgnoredAny>(&mut *file).is_ok(),
        AssetKind::Avif => crate::media::is_avif(&mut *file),
        AssetKind::Svg => {
            // SVG is trusted Theme browser code, not a sanitized Media
            // representation. Check actual XML/type; serve only in the
            // executable Theme's qualified origin profile.
            let mut source = String::new();
            file.read_to_string(&mut source).is_ok()
                && roxmltree::Document::parse(&source).is_ok_and(|doc| {
                    doc.root_element().tag_name().name() == "svg"
                        && doc.root_element().tag_name().namespace()
                            == Some("http://www.w3.org/2000/svg")
                })
        }
        _ => {
            let mut signature = [0u8; 12];
            let n = file.read(&mut signature)?;
            match kind {
                AssetKind::Png => n >= 8 && signature[..8] == *b"\x89PNG\r\n\x1a\n",
                AssetKind::Jpeg => n >= 3 && signature[..3] == [0xff, 0xd8, 0xff],
                AssetKind::Webp => {
                    n >= 12 && signature[..4] == *b"RIFF" && signature[8..12] == *b"WEBP"
                }
                AssetKind::Woff => n >= 4 && signature[..4] == *b"wOFF",
                AssetKind::Woff2 => n >= 4 && signature[..4] == *b"wOF2",
                _ => unreachable!(),
            }
        }
    };
    if !valid {
        return Err(invalid(&format!(
            "Theme asset does not match declared {}",
            kind.mime()
        )));
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

pub(crate) fn stage(root: &Path, kind: AssetKind, reader: impl Read) -> Result<StagedAsset> {
    let mut file = NamedTempFile::new_in(root)?;
    let (digest, byte_count) = crate::digest::copy(reader, file.as_file_mut())?;
    validate_asset(file.as_file_mut(), kind)?;
    file.as_file().sync_all()?;
    Ok(StagedAsset {
        reference: AssetRef {
            kind,
            digest,
            byte_count,
        },
        file,
    })
}

fn text<R: Read + Seek>(archive: &mut ZipArchive<R>, name: &str) -> Result<String> {
    let mut entry = archive.by_name(name).map_err(archive_error)?;
    let size = entry.size();
    let mut value = String::new();
    let n = entry
        .read_to_string(&mut value)
        .map_err(|e| archive_error(format!("{name}: {e}")))?;
    if n as u64 != size {
        return Err(archive_error(format!("{name}: incorrect decoded length")));
    }
    Ok(value)
}

pub(crate) fn read<R: Read + Seek>(reader: R, root: &Path) -> Result<Imported> {
    let mut archive = ZipArchive::new(reader).map_err(archive_error)?;
    archive
        .validate_header_consistency()
        .map_err(archive_error)?;
    // Validate actual descriptor first; exact declared files determine the
    // accepted entries. Directory records are optional structural metadata.
    let descriptor: Descriptor =
        serde_json::from_str(&text(&mut archive, "theme.json")?).map_err(archive_error)?;
    if descriptor.format_version != model::FORMAT_VERSION {
        return Err(archive_error("unsupported format_version"));
    }
    let mut expected = BTreeSet::from(["theme.json".to_owned()]);
    expected.extend(model::SLOTS.into_iter().map(str::to_owned));
    for layout in &descriptor.layouts {
        if !expected.insert(layout.path()) {
            return Err(archive_error("duplicate layout"));
        }
    }
    for name in &descriptor.parts {
        model::part_name(name)?;
        if !expected.insert(format!("parts/{name}")) {
            return Err(archive_error("duplicate part"));
        }
    }
    for (path, kind) in &descriptor.assets {
        model::asset_path(path)?;
        if AssetKind::from_path(path) != Some(*kind) {
            return Err(archive_error(format!(
                "{path}: unsupported or mismatched declared type"
            )));
        }
        expected.insert(path.clone());
    }
    let mut directories = BTreeSet::new();
    for path in &expected {
        let mut parent = path.as_str();
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            directories.insert(format!("{prefix}/"));
            parent = prefix;
        }
    }
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(archive_error)?;
        let name = entry.name().map_err(archive_error)?;
        if std::str::from_utf8(entry.name_raw()).ok() != Some(name.as_ref())
            || entry.enclosed_name().is_none()
            || entry.is_symlink()
        {
            return Err(archive_error("noncanonical entry identity"));
        }
        if entry.is_dir() {
            if !directories.contains(name.as_ref()) {
                return Err(archive_error("undeclared directory"));
            }
        } else {
            if entry
                .unix_mode()
                .is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000))
                || !expected.remove(name.as_ref())
            {
                return Err(archive_error(format!(
                    "{name}: undeclared or nonregular file"
                )));
            }
        }
    }
    if !expected.is_empty() {
        return Err(archive_error(format!(
            "Missing declared entries: {expected:?}"
        )));
    }
    let sources = Sources {
        layouts: descriptor
            .layouts
            .into_iter()
            .map(|kind| Ok((kind, text(&mut archive, &kind.path())?)))
            .collect::<Result<_>>()?,
        parts: descriptor
            .parts
            .into_iter()
            .map(|name| {
                let source = text(&mut archive, &format!("parts/{name}"))?;
                Ok((name, source))
            })
            .collect::<Result<_>>()?,
        head: text(&mut archive, "head.html")?,
        header: text(&mut archive, "header.html")?,
        body: text(&mut archive, "body.html")?,
        footer: text(&mut archive, "footer.html")?,
        css: text(&mut archive, "site.css")?,
        javascript: text(&mut archive, "site.js")?,
    };
    let mut staged = Vec::new();
    let mut assets = BTreeMap::new();
    for (path, kind) in descriptor.assets {
        let mut entry = archive.by_name(&path).map_err(archive_error)?;
        let size = entry.size();
        let asset = stage(root, kind, &mut entry)?;
        if asset.reference.byte_count as u64 != size {
            return Err(archive_error(format!("{path}: incorrect decoded length")));
        }
        assets.insert(path, asset.reference.clone());
        staged.push(asset);
    }
    let theme = Theme {
        name: descriptor.name,
        description: descriptor.description,
        settings: descriptor.settings,
        external_resources: descriptor.external_resources,
        sources,
        assets,
    };
    theme.validate()?;
    Ok(Imported { theme, staged })
}

pub(crate) fn write<W: Write + Seek>(
    writer: W,
    theme: &Theme,
    mut file: impl FnMut(&AssetRef) -> Result<PathBuf>,
) -> Result<W> {
    theme.validate()?;
    let descriptor = Descriptor {
        format_version: model::FORMAT_VERSION,
        layouts: theme.sources.layouts.keys().copied().collect(),
        parts: theme.sources.parts.keys().cloned().collect(),
        name: theme.name.clone(),
        description: theme.description.clone(),
        settings: theme.settings.clone(),
        external_resources: theme.external_resources.clone(),
        assets: theme
            .assets
            .iter()
            .map(|(path, reference)| (path.clone(), reference.kind))
            .collect(),
    };
    let mut archive = ZipWriter::new(writer);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    archive
        .start_file("theme.json", options)
        .map_err(archive_error)?;
    serde_json::to_writer_pretty(&mut archive, &descriptor)?;
    for (name, value) in theme
        .sources
        .files()
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .chain(theme.sources.templates())
    {
        archive.start_file(name, options).map_err(archive_error)?;
        archive.write_all(value.as_bytes())?;
    }
    for (path, reference) in &theme.assets {
        archive.start_file(path, options).map_err(archive_error)?;
        let (digest, size) = crate::digest::copy(File::open(file(reference)?)?, &mut archive)?;
        if digest != reference.digest || size != reference.byte_count {
            return Err(laravel::Error::msg(format!(
                "Retained Theme asset bytes changed: {path}"
            )));
        }
    }
    archive.finish().map_err(archive_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn templates_require_unambiguous_zip_declarations() -> Result<()> {
        let root = tempfile::tempdir()?;
        for extra in [
            serde_json::json!({}),
            serde_json::json!({"parts":["../card.html"]}),
            serde_json::json!({"parts":["card.html","card.html"]}),
            serde_json::json!({"parts":["card.html"],"layouts":["404"]}),
            serde_json::json!({"parts":["card.html"],"layouts":["unknown"]}),
        ] {
            let mut descriptor =
                serde_json::json!({"format_version":model::FORMAT_VERSION,"name":"Incomplete"});
            descriptor
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            let options = SimpleFileOptions::default();
            writer
                .start_file("theme.json", options)
                .map_err(archive_error)?;
            serde_json::to_writer(&mut writer, &descriptor)?;
            for (name, source) in Theme::builtin()
                .sources
                .files()
                .into_iter()
                .chain([("parts/card.html", "<article>Example</article>")])
            {
                writer.start_file(name, options).map_err(archive_error)?;
                writer.write_all(source.as_bytes())?;
            }
            let data = writer.finish().map_err(archive_error)?.into_inner();
            assert!(read(Cursor::new(data), root.path()).is_err());
        }
        Ok(())
    }
    #[test]
    fn exact_portable_bundle_roundtrip_and_admission() -> Result<()> {
        let root = tempfile::tempdir()?;
        let asset = stage(
            root.path(),
            AssetKind::Css,
            Cursor::new("/* فارسی */".as_bytes()),
        )?;
        let mut theme = Theme::builtin();
        theme.sources.layouts.insert(
            Layout::Home,
            r#"{% include "parts/common/کارت.html" %}"#.into(),
        );
        theme
            .sources
            .layouts
            .insert(Layout::NotFound, "{{ body }}".into());
        theme
            .sources
            .parts
            .insert("common/کارت.html".into(), "<main>{{ body }}</main>".into());
        theme.settings.insert(
            "qa".into(),
            Setting::Number(9_007_199_254_740_993_i64.into()),
        );
        theme
            .assets
            .insert("assets/style.css".into(), asset.reference.clone());
        let data = write(Cursor::new(Vec::new()), &theme, |_| {
            Ok(asset.file.path().into())
        })?
        .into_inner();
        let imported = read(Cursor::new(data), root.path())?;
        assert_eq!(imported.theme, theme);
        assert_eq!(
            std::fs::read(imported.staged[0].file.path())?,
            "/* فارسی */".as_bytes()
        );
        assert_eq!(
            AssetKind::from_path("assets/HERO.AVIF"),
            Some(AssetKind::Avif)
        );
        assert_eq!(AssetKind::Avif.mime(), "image/avif");
        assert!(stage(root.path(), AssetKind::Avif, Cursor::new(b"not an AVIF")).is_err());
        assert!(stage(root.path(), AssetKind::Png, Cursor::new(b"not an image")).is_err());
        assert!(stage(root.path(), AssetKind::Svg, Cursor::new(b"<html/>")).is_err());
        assert!(stage(root.path(), AssetKind::Javascript, Cursor::new([0xff])).is_err());
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("theme.json", SimpleFileOptions::default())
            .map_err(archive_error)?;
        writer.write_all(br#"{"format_version":1,"name":"incomplete"}"#)?;
        let bytes = writer.finish().map_err(archive_error)?.into_inner();
        assert!(read(Cursor::new(bytes), root.path()).is_err());
        Ok(())
    }
}
