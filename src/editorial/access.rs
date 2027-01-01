// SPDX-License-Identifier: MPL-2.0
//! Site and Control clients use the same revision and publication operations
//! as the panel. The request never supplies the actor or a workspace token.
use super::store;
use crate::{
    accounts::{
        SiteCapability,
        oauth::{SiteAccess, operations::Receipt},
    },
    publication::{settings, store as publication},
};
use laravel::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    /// Copy id from the post or page returned by content_list.
    content_id: String,
    /// Copy next from the previous history page for this item.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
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
    /// Copy id from the post or page returned by content_list.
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
    /// Copy id from the post or page returned by content_list.
    content_id: String,
    /// Copy id from the chosen content_history entry.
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
    checks: crate::themes::checks::Checks,
    /// Map each private img src to revision_image arguments. Pass the
    /// content_id and revision_id above with each pair. Never fetch the src.
    images: BTreeMap<String, Image>,
}
impl Preview {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<PreviewResult> {
        let (actor, site) = a.target_actor();
        // No bearer, local path, or browser-only session URL in the markup.
        // The client resolves each placeholder under fresh read admission.
        let mut images = BTreeMap::new();
        let html = store::preview(
            actor,
            site,
            &self.content_id,
            &self.revision_id,
            |reference| {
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
                url
            },
        )
        .await?;
        Ok(PreviewResult {
            checks: crate::themes::checks::inspect(&html),
            html,
            content_id: self.content_id,
            revision_id: self.revision_id,
            images,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Defaults {}
#[derive(JsonSchema, Serialize)]
pub(crate) struct DraftDefaults {
    language: String,
    direction: super::document::Direction,
    schema_version: i32,
    #[schemars(with = "BTreeMap<String, serde_json::Value>")]
    document: serde_json::Value,
}
impl Defaults {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<DraftDefaults> {
        let (actor, site) = a.target_actor();
        let (language, direction) = publication::writing_defaults(actor, site).await?;
        Ok(DraftDefaults {
            language,
            direction,
            schema_version: store::schema_version(),
            document: store::new_document(),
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
    /// Copy history.next to continue through settings revisions.
    after: Option<String>,
    /// Exact settings revision UUID. Omit to view the latest draft.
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
// A missing argument must not silently queue a withdrawal or a reset.
// Keep explicit null in the tool schema and convert it at this boundary.
#[derive(JsonSchema, Deserialize)]
#[serde(untagged)]
enum Choice {
    Revision(String),
    Clear(()),
}
impl Choice {
    fn revision(self) -> Option<String> {
        match self {
            Self::Revision(id) => Some(id),
            Self::Clear(()) => None,
        }
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Presentation {
    /// Retained revision UUID. Send explicit null for default settings or the built-in Theme.
    revision_id: Choice,
    /// Copy intent_version from publication_review.
    expected_intent: String,
    /// Copy active_generation from the same review, including null.
    expected_generation: Option<String>,
}
#[derive(JsonSchema, Deserialize)]
#[serde(transparent)]
pub(crate) struct SettingsSelect(Presentation);
impl SettingsSelect {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        let input = settings::Select {
            revision_id: self.0.revision_id.revision(),
            expected_intent: self.0.expected_intent,
            expected_generation: self.0.expected_generation,
        };
        Ok(Intent {
            intent_version: settings::select(actor, site, input).await?,
        })
    }
}
#[derive(JsonSchema, Deserialize)]
#[serde(transparent)]
pub(crate) struct ThemeSelect(Presentation);
impl ThemeSelect {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        let input = publication::ThemeSelect {
            revision_id: self.0.revision_id.revision(),
            expected_intent: self.0.expected_intent,
            expected_generation: self.0.expected_generation,
        };
        Ok(Intent {
            intent_version: publication::select_theme(actor, site, input).await?,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdditionalSelection {
    /// A different post or page UUID in this site.
    content_id: String,
    /// Saved revision UUID. Only explicit null clears the selection.
    revision_id: Choice,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    /// Other posts and pages to queue atomically with this choice. Use each content UUID once.
    #[serde(default)]
    additional: Vec<AdditionalSelection>,
    /// Copy id from the post or page returned by content_list.
    content_id: String,
    /// Saved revision UUID. Explicit null queues withdrawal or cancels a pending first publication.
    revision_id: Choice,
    /// Copy intent_version from publication_review.
    expected_intent: String,
    /// Copy active_generation from the same review, including null.
    expected_generation: Option<String>,
}
impl Selection {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Intent> {
        let (actor, site) = a.target_actor();
        let input = publication::Selection {
            content_id: self.content_id,
            revision_id: self.revision_id.revision(),
            expected_intent: self.expected_intent,
            expected_generation: self.expected_generation,
        };
        let additional = self
            .additional
            .into_iter()
            .map(|item| (item.content_id, item.revision_id.revision()))
            .collect();
        Ok(Intent {
            intent_version: publication::select_many(actor, site, input, additional)
                .await?
                .to_string(),
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    /// Copy pending.next to inspect the next page before applying the batch.
    after: Option<String>,
    /// Positive number of pending items per page. Defaults to 25.
    size: Option<i64>,
    /// Post or page UUID to include as focused_content even outside this pending page.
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
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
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
    /// UUID sent to publication_apply by this connection.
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
