// SPDX-License-Identifier: MPL-2.0
//! A short-lived file reference is transport input only. Authorization precedes
//! network I/O and the owning operation rechecks it after the download.
use super::*;
use crate::accounts::{SiteCapability, admit_site_mutation};
use crate::outbound::{self, Purpose};
use tempfile::NamedTempFile;

#[derive(JsonSchema, Deserialize)]
pub(super) struct Attachment {
    /// Temporary HTTPS download URL. Never persist or log it.
    download_url: String,
    /// Nonblank attachment ID supplied by the client.
    file_id: String,
    /// Original filename. Used as the Media display name unless overridden.
    file_name: Option<String>,
    /// Optional hint. The server checks the actual bytes.
    #[serde(rename = "mime_type")]
    _mime_type: Option<String>,
}

impl Attachment {
    async fn receive(
        &self,
        a: &SiteAccess<'_>,
        capability: SiteCapability,
    ) -> Result<NamedTempFile> {
        let (actor, site) = a.target_actor();
        admit_site_mutation(actor, site, capability).await?;
        if self.file_id.trim().is_empty() {
            return Err(crate::editorial::store::invalid("invalid_file_reference"));
        }
        outbound::fetch(Purpose::File, &self.download_url).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Direct<T> {
    /// Temporary attachment reference for this site. The host must allow its HTTPS origin.
    pub file: Attachment,
    /// Operation arguments for this file, alongside file at the top level.
    pub input: T,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selected<T> {
    /// Exact destination from sites_list.
    pub site_id: String,
    /// Temporary attachment reference. The host must allow its HTTPS origin.
    pub file: Attachment,
    /// Operation arguments for the destination, alongside file and site_id.
    pub input: T,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Original {
    /// New UUID for a new item or the existing item's UUID to add a version.
    media_id: String,
    /// Fresh UUID for this original. Keep the ID, bytes and filename on retry.
    source_id: String,
    /// For replacement, copy head_revision from media_history. Omit for a new item.
    expected_head: Option<String>,
    /// Override file_name. If both names are omitted, the server uses image as the stem.
    filename: Option<String>,
}

impl Original {
    pub(super) async fn run(self, a: SiteAccess<'_>, file: Attachment) -> Result<media::MediaItem> {
        let temp = file.receive(&a, SiteCapability::ManageMedia).await?;
        let (actor, site) = a.target_actor();
        let name = self
            .filename
            .or(file.file_name)
            .unwrap_or_else(|| "image".into());
        media::upload_source(
            actor,
            site,
            &self.media_id,
            &self.source_id,
            self.expected_head.as_deref(),
            Some(name),
            media::Upload::Downloaded(temp),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asset {
    /// Relative path under assets/ with a matching extension, such as assets/logo.png.
    path: String,
}

impl Asset {
    pub(super) async fn run(self, a: SiteAccess<'_>, file: Attachment) -> Result<model::AssetRef> {
        let temp = file.receive(&a, SiteCapability::AuthorTheme).await?;
        let (actor, site) = a.target_actor();
        themes::upload_reader(actor, site, &self.path, move || temp.reopen()).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bundle {
    /// New Theme UUID or the existing Theme UUID from theme_view.
    theme_id: String,
    /// Fresh revision UUID. Keep the IDs and ZIP bytes even if the URL expires.
    revision_id: String,
    /// Copy head_revision from theme_view for edits. Omit for a new Theme.
    expected_head: Option<String>,
}

impl Bundle {
    pub(super) async fn run(self, a: SiteAccess<'_>, file: Attachment) -> Result<themes::Saved> {
        let temp = file.receive(&a, SiteCapability::ThemeArchive).await?;
        let (actor, site) = a.target_actor();
        themes::import_reader(
            actor,
            site,
            self.theme_id,
            self.revision_id,
            self.expected_head,
            move || Ok(temp.reopen()?),
        )
        .await
    }
}
