// SPDX-License-Identifier: MPL-2.0
//! Typed requests shared by direct and network calls. The target and
//! delegated principal are supplied by admission, never by the client.
use super::{SiteAccess, SiteCapability};
use crate::{
    accounts::authorize_site as authorize,
    editorial::store::Page,
    media::store as media,
    publication::store as publication,
    themes::{model, preview, store as themes},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn decode(data: &str) -> Result<Vec<u8>> {
    STANDARD.decode(data).map_err(|_| laravel::abort(400))
}

#[derive(JsonSchema, Serialize, Deserialize)]
pub(crate) struct Receipt<T> {
    pub(crate) receipt: Option<T>,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct Updated {
    results: Vec<media::UsageResult>,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaList {
    /// Continue with next from media_list. Omit for the first page.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}
impl MediaList {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Page<media::MediaItem>> {
        media::list(
            a.actor,
            a.site,
            self.after.as_deref(),
            self.size.unwrap_or(25),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaHistory {
    /// Media item UUID from media_list or an upload.
    media_id: String,
    /// Continue with versions.next for this Media item.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}
impl MediaHistory {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<media::MediaHistory> {
        media::history(
            a.actor,
            a.site,
            &self.media_id,
            self.after.as_deref(),
            self.size.unwrap_or(25),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaUpload {
    /// New UUID for a new item or the existing item's UUID to add a version.
    media_id: String,
    /// Fresh UUID for this original. Keep the ID, bytes and filename on retry.
    source_id: String,
    /// For replacement, copy head_revision from media_history. Omit for a new item.
    expected_head: Option<String>,
    /// Display name including the image extension. The server corrects mismatched extensions.
    filename: String,
    /// Standard base64 of the original image bytes without a data URL prefix.
    base64: String,
}
impl MediaUpload {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<media::MediaItem> {
        authorize(a.actor, a.site, SiteCapability::ManageMedia).await?;
        let bytes = decode(&self.base64)?;
        media::upload_source(
            a.actor,
            a.site,
            &self.media_id,
            &self.source_id,
            self.expected_head.as_deref(),
            Some(self.filename),
            media::Upload::Bytes(bytes),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaPrepare {
    /// Media item UUID from media_list or an upload.
    media_id: String,
    /// Exact source UUID for this item from media_history or an upload.
    source_id: String,
}
impl MediaPrepare {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<media::MediaItem> {
        media::prepare(a.actor, a.site, &self.media_id, &self.source_id).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaRegenerate {
    /// Media item UUID from media_list or an upload.
    media_id: String,
    /// Exact source UUID for this item from media_history or an upload.
    source_id: String,
}
impl MediaRegenerate {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<media::MediaItem> {
        media::regenerate(a.actor, a.site, &self.media_id, &self.source_id).await
    }
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaReceipt {
    /// Item UUID used in the upload request.
    media_id: String,
    /// Source UUID from that upload. Check before resending the file.
    source_id: String,
}
impl MediaReceipt {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Receipt<media::MediaItem>> {
        Ok(Receipt {
            receipt: media::upload_receipt(a.actor, a.site, &self.media_id, &self.source_id)
                .await?,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaUsages {
    /// Media item UUID from media_list or an upload.
    media_id: String,
    /// Exact source UUID for this item from media_history or an upload.
    source_id: String,
    /// Continue with next from media_usages for this source.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}
impl MediaUsages {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Page<media::Usage>> {
        media::usages(
            a.actor,
            a.site,
            &self.media_id,
            &self.source_id,
            self.after.as_deref(),
            self.size.unwrap_or(25),
        )
        .await
    }
}

impl media::UpdateUsages {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Updated> {
        Ok(Updated {
            results: media::update_usages(a.actor, a.site, self).await?,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeView {
    /// Saved Theme UUID from themes.items. Omit for the built-in source.
    theme_id: Option<String>,
    /// Exact revision UUID of the specified Theme. Omit to read its current head.
    revision_id: Option<String>,
    /// Continue the Theme library with themes.next.
    after: Option<String>,
    /// Continue revision history with history.next for the same theme_id.
    history_after: Option<String>,
    /// Positive page size for both the library and history. Defaults to 25.
    size: Option<i64>,
}
impl ThemeView {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<themes::View> {
        themes::view(
            a.actor,
            a.site,
            self.theme_id.as_deref(),
            self.revision_id.as_deref(),
            self.after.as_deref(),
            self.history_after.as_deref(),
            self.size.unwrap_or(25),
        )
        .await
    }
}

impl themes::ThemeCopy {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<themes::Saved> {
        themes::copy_theme(a.actor, a.site, self).await
    }
}
impl crate::publication::settings::Reuse {
    pub(crate) async fn run(
        self,
        a: SiteAccess<'_>,
    ) -> Result<crate::publication::settings::Proposal> {
        crate::publication::settings::reuse_review(a.actor, a.site, self).await
    }
}

impl themes::Save {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<themes::Saved> {
        themes::save(a.actor, a.site, self).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeAsset {
    /// Relative path under assets/ with a matching extension, such as assets/logo.png.
    path: String,
    /// Standard base64 of the asset bytes without a data URL prefix.
    base64: String,
}
impl ThemeAsset {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<model::AssetRef> {
        authorize(a.actor, a.site, SiteCapability::AuthorTheme).await?;
        let bytes = decode(&self.base64)?;
        themes::upload_reader(a.actor, a.site, &self.path, move || {
            Ok(std::io::Cursor::new(bytes))
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeReceipt {
    /// Destination Theme UUID from the draft request.
    theme_id: String,
    /// Exact revision UUID submitted for that draft.
    revision_id: String,
}
impl ThemeReceipt {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Receipt<themes::Saved>> {
        Ok(Receipt {
            receipt: themes::save_receipt(a.actor, a.site, &self.theme_id, &self.revision_id)
                .await?,
        })
    }
}

impl preview::Issue {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<preview::Issued> {
        preview::delegated(a.actor, a.site, self).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContentReview {
    /// Post or page UUID from content_list or a saved draft.
    content_id: String,
    /// Current head revision UUID of that post or page.
    revision_id: String,
}
impl ContentReview {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::Preconditions> {
        publication::direct_review(a.actor, a.site, &self.content_id, &self.revision_id).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishContent {
    /// Post or page UUID used for content_publish_review.
    content_id: String,
    /// Same head revision UUID supplied for review.
    revision_id: String,
    /// Fresh UUID for this publication. Reuse it with identical inputs after an uncertain response.
    operation_id: String,
    /// Complete response from content_publish_review for these exact IDs.
    conditions: publication::Preconditions,
}
impl PublishContent {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::Applied> {
        publication::publish_one(
            a.actor,
            a.site,
            self.operation_id,
            self.conditions,
            Some(self.content_id),
            self.revision_id,
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContentStatus {
    /// Operation UUID sent to content_publish on this connection.
    operation_id: String,
}
impl ContentStatus {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Receipt<publication::Applied>> {
        Ok(Receipt {
            receipt: publication::receipt(
                a.actor,
                a.site,
                &self.operation_id,
                SiteCapability::PublishContent,
            )
            .await?,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeReview {
    /// Exact saved revision UUID from theme_view or the string builtin.
    revision_id: String,
}
impl ThemeReview {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::ThemeReview> {
        publication::theme_review(a.actor, a.site, &self.revision_id).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishTheme {
    /// Same revision UUID or builtin value supplied for review.
    revision_id: String,
    /// Fresh UUID for this publication. Reuse it with identical inputs after an uncertain response.
    operation_id: String,
    /// Copy conditions from theme_publish_review after checking the Theme and external resources.
    conditions: publication::Preconditions,
}
impl PublishTheme {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::Applied> {
        publication::publish_one(
            a.actor,
            a.site,
            self.operation_id,
            self.conditions,
            None,
            self.revision_id,
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeStatus {
    /// Operation UUID sent to theme_publish on this connection.
    operation_id: String,
}
impl ThemeStatus {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Receipt<publication::Applied>> {
        Ok(Receipt {
            receipt: publication::receipt(
                a.actor,
                a.site,
                &self.operation_id,
                SiteCapability::PublishTheme,
            )
            .await?,
        })
    }
}
