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
    after: Option<String>,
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
    media_id: String,
    after: Option<String>,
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
    media_id: String,
    source_id: String,
    expected_head: Option<String>,
    filename: String,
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
    media_id: String,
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
    media_id: String,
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
    media_id: String,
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
    media_id: String,
    source_id: String,
    after: Option<String>,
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
    theme_id: Option<String>,
    revision_id: Option<String>,
    after: Option<String>,
    history_after: Option<String>,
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
    path: String,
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
    theme_id: String,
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
    content_id: String,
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
    content_id: String,
    revision_id: String,
    operation_id: String,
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
    revision_id: String,
    operation_id: String,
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
