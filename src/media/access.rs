// SPDX-License-Identifier: MPL-2.0
//! Private downloads and Theme ZIP transfer for both connection transports.
//! Never expose a storage path, a public URL, or a reusable download token.
use super::store;
use crate::{
    accounts::{self, Principal, SiteCapability, oauth::SiteAccess},
    editorial::{document::MediaRef, store::Page},
    themes::store as themes,
};
use base64::{Engine, engine::general_purpose::STANDARD, write::EncoderWriter};
use laravel::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Cursor, Read, Seek},
};
use uuid::Uuid;

#[derive(JsonSchema, Serialize)]
pub(crate) struct Download {
    filename: String,
    mime: &'static str,
    byte_count: i64,
    sha256: String,
    base64: String,
}

impl Download {
    // Encode while verifying the exact bytes being sent. The JSON response
    // needs one base64 string, not an additional in-memory copy of the file.
    fn encode(
        reader: impl Read,
        filename: String,
        mime: &'static str,
        expected: Option<(String, i64)>,
    ) -> Result<Self> {
        let mut writer = EncoderWriter::new(Vec::new(), &STANDARD);
        let (sha256, byte_count) = crate::digest::copy(reader, &mut writer)?;
        if expected.is_some_and(|(digest, size)| digest != sha256 || size != byte_count) {
            return Err(Error::msg("Retained bytes differ from the selected source"));
        }
        Ok(Self {
            filename,
            mime,
            byte_count,
            sha256,
            base64: String::from_utf8(writer.finish()?).expect("base64 is ASCII"),
        })
    }

    fn image(source: &str, image: store::Representation) -> Result<Self> {
        Self::encode(
            File::open(image.path)?,
            format!("{source}.{}", image.format),
            image.mime,
            Some((image.digest, image.byte_count)),
        )
    }

    async fn deliver(
        actor: &Principal,
        site: Uuid,
        capability: SiteCapability,
        encode: impl FnOnce() -> Result<Self> + Send + 'static,
    ) -> Result<Self> {
        let download = crate::execution::acquire(site, "private_download")
            .await
            .run(encode)
            .await??;
        // Work may have queued, or consent/account access changed during I/O.
        accounts::authorize_site(actor, site, capability).await?;
        Ok(download)
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadyList {
    /// Continue with next from media_ready_list. Omit for the first page.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}

impl ReadyList {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Page<store::MediaItem>> {
        let (actor, site) = a.target_actor();
        store::ready_list(actor, site, self.after.as_deref(), self.size.unwrap_or(25)).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Original {
    /// Media item UUID. Downloading private originals requires administrator rights.
    media_id: String,
    /// Exact source UUID for this item from media_history or an upload.
    source_id: String,
}

impl Original {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Download> {
        let (actor, site) = a.target_actor();
        let reference = MediaRef {
            media_id: self.media_id,
            source_revision: self.source_id,
        };
        let file = store::original_download(actor, site, &reference).await?;
        Download::deliver(actor, site, SiteCapability::ReadMedia, move || {
            Download::encode(
                File::open(file.path)?,
                file.filename,
                file.mime,
                Some((file.digest, file.byte_count)),
            )
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Image {
    /// Item UUID from media_ready_list.
    media_id: String,
    /// Prepared source UUID paired with that item. It can differ from the latest upload.
    source_id: String,
}

impl Image {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Download> {
        let (actor, site) = a.target_actor();
        let reference = MediaRef {
            media_id: self.media_id,
            source_revision: self.source_id,
        };
        let image = store::library_image(actor, site, &reference).await?;
        Download::deliver(actor, site, SiteCapability::SelectMedia, move || {
            Download::image(&reference.source_revision, image)
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevisionImage {
    /// Post or page UUID containing the image.
    content_id: String,
    /// Saved content revision UUID containing this exact image reference.
    revision_id: String,
    /// Use media_id from content_preview images or mediaId from the saved document.
    media_id: String,
    /// Use the matching source_id from content_preview or sourceRevision from the document.
    source_id: String,
}

impl RevisionImage {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Download> {
        let (actor, site) = a.target_actor();
        let reference = MediaRef {
            media_id: self.media_id,
            source_revision: self.source_id,
        };
        let image =
            store::revision_image(actor, site, &self.content_id, &self.revision_id, &reference)
                .await?;
        Download::deliver(actor, site, SiteCapability::ReadContent, move || {
            Download::image(&reference.source_revision, image)
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeExport {
    /// Saved Theme revision UUID. Omit for the built-in Theme.
    revision_id: Option<String>,
}

impl ThemeExport {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Download> {
        let (actor, site) = a.target_actor();
        let mut file = themes::export(actor, site, self.revision_id.as_deref()).await?;
        Download::deliver(actor, site, SiteCapability::ThemeArchive, move || {
            file.as_file_mut().rewind()?;
            Download::encode(
                file.as_file_mut(),
                "theme.zip".into(),
                "application/zip",
                None,
            )
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeAssetDownload {
    /// Saved Theme revision UUID declaring this asset.
    revision_id: String,
    /// Exact key in the revision's source.assets map, such as assets/logo.png.
    path: String,
}

impl ThemeAssetDownload {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Download> {
        let (actor, site) = a.target_actor();
        let reference =
            accounts::read_site(actor, site, SiteCapability::ThemeArchive, async |conn| {
                // The path selects a declared asset in the verified revision.
                // Only its retained identity is used for filesystem access.
                themes::value(conn, Some(&self.revision_id))
                    .await?
                    .assets
                    .remove(&self.path)
                    .ok_or_else(|| laravel::abort(404))
            })
            .await?;
        Download::deliver(actor, site, SiteCapability::ThemeArchive, move || {
            let path = themes::asset_file(site, &reference)?;
            let filename = self.path.rsplit('/').next().expect("validated asset path");
            Download::encode(
                File::open(path)?,
                filename.to_owned(),
                reference.kind.mime(),
                Some((reference.digest, reference.byte_count)),
            )
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeImport {
    /// New Theme UUID or the existing Theme UUID from theme_view.
    theme_id: String,
    /// Fresh revision UUID. Reuse it with identical input on retry.
    revision_id: String,
    /// Copy head_revision from theme_view for edits. Omit for a new Theme.
    expected_head: Option<String>,
    /// Standard base64 of a trusted Theme ZIP, such as the base64 from theme_export.
    base64: String,
}

impl ThemeImport {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<themes::Saved> {
        let (actor, site) = a.target_actor();
        themes::import_reader(
            actor,
            site,
            self.theme_id,
            self.revision_id,
            self.expected_head,
            move || {
                STANDARD
                    .decode(self.base64)
                    .map(Cursor::new)
                    .map_err(|_| laravel::abort(400))
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_download_bytes_and_base64_tail() -> Result<()> {
        let bytes = vec![0xcd; 65537];
        let file = |digest, size| {
            Download::encode(
                &bytes[..],
                "asset.png".into(),
                "image/png",
                Some((digest, size)),
            )
        };
        let digest = crate::digest::bytes(&bytes);
        let size = bytes.len() as i64;
        let encoded = file(digest.clone(), size)?;
        assert_eq!(encoded.sha256, digest);
        assert_eq!(encoded.byte_count, size);
        assert_eq!(encoded.base64, STANDARD.encode(&bytes));
        assert!(file(digest, size + 1).is_err());
        assert!(file(crate::digest::bytes(b"other"), size).is_err());
        Ok(())
    }
}
