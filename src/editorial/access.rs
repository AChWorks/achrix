// SPDX-License-Identifier: MPL-2.0
//! Site and Control clients use the same revision and publication operations
//! as the panel. The request never supplies the actor or a workspace token.
use super::{document::Document, store};
use crate::{
    accounts::{
        SiteCapability,
        oauth::{SiteAccess, operations::Receipt},
    },
    media::store as media,
    publication::{render, settings, store as publication},
};
use laravel::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    content_id: String,
    after: Option<String>,
    size: Option<i64>,
}
impl History {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<store::Page<store::RevisionInfo>> {
        let (actor, site) = a.target_actor();
        store::history(
            actor,
            site,
            &self.content_id,
            self.after.as_deref(),
            self.size.unwrap_or(25),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observe {
    content_id: String,
}
impl Observe {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<store::ContentObservation> {
        let (actor, site) = a.target_actor();
        store::observe(actor, site, &self.content_id).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preview {
    content_id: String,
    revision_id: String,
}
#[derive(JsonSchema, Serialize)]
struct Image {
    media_id: String,
    source_id: String,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct PreviewResult {
    content_id: String,
    revision_id: String,
    html: String,
    /// Map each private img src to revision_image arguments. Pass the
    /// content_id and revision_id above with each pair. Never fetch the src.
    images: BTreeMap<String, Image>,
}
impl Preview {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<PreviewResult> {
        let (actor, site) = a.target_actor();
        let revision = store::open(actor, site, &self.content_id, Some(&self.revision_id))
            .await?
            .revision;
        let document = Document::parse(revision.schema_version, &revision.document)
            .map_err(|e| store::invalid(&e.to_string()))?;
        let canonical = store::canonical(site, &revision.route).await?;
        media::revision_images(
            actor,
            site,
            &revision.content_id,
            &revision.revision_id,
            document.references(),
        )
        .await?;
        // No bearer, local path, or browser-only session URL in the markup.
        // The client resolves each placeholder under fresh read admission.
        let mut images = BTreeMap::new();
        let body = document
            .render(&canonical, |reference| {
                let url = format!(
                    "https://preview.invalid/{}/{}",
                    reference.media_id, reference.source_revision
                );
                images.insert(
                    url.clone(),
                    Image {
                        media_id: reference.media_id.clone(),
                        source_id: reference.source_revision.clone(),
                    },
                );
                Some(url)
            })
            .map_err(|e| store::invalid(&e.to_string()))?;
        Ok(PreviewResult {
            html: render::preview(&revision, &canonical, body)?,
            content_id: revision.content_id,
            revision_id: revision.revision_id,
            images,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Templates {}
#[derive(JsonSchema, Serialize)]
pub(crate) struct TemplateList {
    templates: BTreeMap<String, String>,
}
impl Templates {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<TemplateList> {
        let (actor, site) = a.target_actor();
        Ok(TemplateList {
            templates: publication::page_templates(actor, site).await?,
        })
    }
}

impl store::Restore {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<store::SaveOutcome> {
        let (actor, site) = a.target_actor();
        store::restore(actor, site, self).await
    }
}
impl store::LockChange {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<store::LockOutcome> {
        let (actor, site) = a.target_actor();
        store::change_lock(actor, site, self).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsView {
    after: Option<String>,
    revision_id: Option<String>,
}
impl SettingsView {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<settings::View> {
        let (actor, site) = a.target_actor();
        settings::view(
            actor,
            site,
            self.after.as_deref(),
            self.revision_id.as_deref(),
        )
        .await
    }
}
impl settings::Save {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<settings::Saved> {
        let (actor, site) = a.target_actor();
        settings::save(actor, site, self).await
    }
}

#[derive(JsonSchema, Serialize)]
pub(crate) struct Intent {
    intent_version: String,
}
impl settings::Select {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        Ok(Intent {
            intent_version: settings::select(actor, site, self).await?,
        })
    }
}
impl publication::ThemeSelect {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        Ok(Intent {
            intent_version: publication::select_theme(actor, site, self).await?,
        })
    }
}
impl publication::Selection {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        Ok(Intent {
            intent_version: publication::select(actor, site, self).await?.to_string(),
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    after: Option<String>,
    size: Option<i64>,
    /// Return this selection even when it is outside the pending page.
    content_id: Option<String>,
}
impl Review {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::Review> {
        let (actor, site) = a.target_actor();
        publication::review(
            actor,
            site,
            self.after.as_deref(),
            self.size.unwrap_or(25),
            self.content_id.as_deref(),
        )
        .await
    }
}

// A direct operation has separate scopes and receipts. Never accept a
// direct target here, even when the same connection holds both grants.
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    operation_id: String,
    /// Exact intent_version from publication_review.
    expected_intent: String,
    /// Exact active_generation from the same review.
    expected_generation: Option<String>,
    /// Exact dependency_digest from the same review.
    expected_dependencies: String,
}
impl Batch {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<publication::Applied> {
        let (actor, site) = a.target_actor();
        let conditions = publication::Preconditions {
            expected_intent: self.expected_intent,
            expected_generation: self.expected_generation,
            expected_dependencies: self.expected_dependencies,
        };
        publication::apply(
            actor,
            site,
            publication::Apply::batch(self.operation_id, conditions),
        )
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchStatus {
    operation_id: String,
}
impl BatchStatus {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Receipt<publication::Applied>> {
        let (actor, site) = a.target_actor();
        Ok(Receipt {
            receipt: publication::receipt(actor, site, &self.operation_id, SiteCapability::Publish)
                .await?,
        })
    }
}
