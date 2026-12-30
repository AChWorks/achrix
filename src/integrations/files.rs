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
    file_id: String,
    file_name: Option<String>,
    // May be missing or wrong. The owning operation checks actual bytes.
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
    pub file: Attachment,
    pub input: T,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selected<T> {
    /// Exact destination from sites_list.
    pub site_id: String,
    pub file: Attachment,
    pub input: T,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Original {
    media_id: String,
    source_id: String,
    expected_head: Option<String>,
    /// Override the attachment's display name.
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
    theme_id: String,
    revision_id: String,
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
