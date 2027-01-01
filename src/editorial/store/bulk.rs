// SPDX-License-Identifier: MPL-2.0
//! Independent, replayable draft operations. The envelope is only a transport
//! convenience. A retry may submit any subset with its original operation IDs.
use super::{
    MutationProvenance, Receipt, SaveOutcome, UsageSelection, draft_from_revision, exact_revision,
    locked_by_other, record_receipt, retained_receipt, save_inner, uuid,
};
use crate::accounts::{self, Principal, SiteCapability, oauth::SiteAccess};
use laravel::{Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(JsonSchema, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Action {
    Trash,
    Restore,
    Duplicate,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bulk {
    /// Restore returns trashed content to drafts. Duplicate creates a separate draft.
    action: Action,
    /// Each item needs a fresh operation UUID and the observed head revision.
    /// Preserve these exact IDs and the action on retry.
    items: Vec<UsageSelection>,
}

#[derive(JsonSchema, Serialize)]
pub(crate) struct Results {
    items: Vec<Item>,
}

#[derive(JsonSchema, Serialize)]
struct Item {
    operation_id: String,
    content_id: String,
    status: Status,
    /// For duplicates, content_id and revision_id here identify the new draft.
    receipt: Option<Receipt>,
}

#[derive(JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Saved,
    Replayed,
    HeadConflict,
    OperationConflict,
    Locked,
    AlreadyTrashed,
    NotTrashed,
    Active,
    Queued,
    Scheduled,
    Missing,
    Invalid,
    Forbidden,
    Unconfirmed,
}

type Effect = (Status, Option<Receipt>);

impl Bulk {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Results> {
        let (actor, site) = a.target_actor();
        self.handle(actor, site).await
    }

    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<Results> {
        accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
        let mut items = Vec::with_capacity(self.items.len());
        for selection in self.items {
            let (status, receipt) = match self.action.apply(actor, site, &selection).await {
                Ok(effect) => effect,
                Err(error) => {
                    let status = match error.status().as_u16() {
                        401 | 403 => Status::Forbidden,
                        404 => Status::Missing,
                        400 | 422 => Status::Invalid,
                        _ => {
                            let op = Uuid::parse_str(&selection.operation_id).ok();
                            eprintln!(
                                "Bulk content outcome uncertain site={site} operation={op:?} status={}",
                                error.status()
                            );
                            Status::Unconfirmed
                        }
                    };
                    (status, None)
                }
            };
            items.push(Item {
                operation_id: selection.operation_id,
                content_id: selection.content_id,
                status,
                receipt,
            });
        }
        Ok(Results { items })
    }
}

impl Action {
    async fn apply(
        self,
        actor: &Principal,
        site: Uuid,
        selection: &UsageSelection,
    ) -> Result<Effect> {
        let id = uuid(&selection.content_id)?;
        let head = uuid(&selection.expected_head)?;
        let op = uuid(&selection.operation_id)?;
        let action = match self {
            Self::Duplicate => return duplicate(actor, site, id, head, op).await,
            Self::Trash => "trash",
            Self::Restore => "restore",
        };
        let key = accounts::site_actor_key(actor);
        let digest = crate::digest::bytes(&serde_json::to_vec(&(action, &id, &head))?);
        let data = accounts::site_connection(site).await?;
        data.transaction(async |_, tx| {
            accounts::admit_site_mutation(actor, site, SiteCapability::EditDraft).await?;
            accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
            let receipt = Receipt {
                action: action.into(),
                source_content_id: None,
                source_revision_id: None,
                operation_id: op.clone(),
                content_id: id.clone(),
                revision_id: head.clone(),
            };
            if let Some(previous) = retained_receipt(tx, &key, &op).await? {
                return Ok(if previous.request_digest == digest {
                    (Status::Replayed, Some(receipt))
                } else {
                    (Status::OperationConflict, None)
                });
            }
            #[derive(db::FromRow)]
            struct Current {
                head_revision: String,
                trashed: bool,
                active: bool,
                queued: bool,
            }
            // A prepared publication can have moved the public pointer before
            // acknowledgement. Even clearing its queue cannot retire it.
            let current: Option<Current> = db::query!(
                tx,
                "
                SELECT c.head_revision::text AS head_revision,c.trashed,
                    p.active_revision IS NOT NULL AS active,
                    (p.intended_revision IS NOT NULL OR EXISTS(
                        SELECT 1 FROM publication_operations
                        WHERE state='prepared' AND delta->'contents' @>
                            jsonb_build_array(jsonb_build_object('content_id',{id}::text))
                    )) AS queued
                FROM editorial_content c LEFT JOIN publication_content p ON p.content_id=c.id
                WHERE c.id={id}::uuid"
            )
            .select_one_as()
            .await?;
            let Some(current) = current else {
                return Ok((Status::Missing, None));
            };
            if current.head_revision != head {
                return Ok((Status::HeadConflict, None));
            }
            if locked_by_other(tx, &id, &key).await? {
                return Ok((Status::Locked, None));
            }
            let trash = matches!(self, Self::Trash);
            if trash == current.trashed {
                return Ok((
                    if trash {
                        Status::AlreadyTrashed
                    } else {
                        Status::NotTrashed
                    },
                    None,
                ));
            }
            if trash {
                if current.active {
                    return Ok((Status::Active, None));
                }
                if current.queued {
                    return Ok((Status::Queued, None));
                }
                if crate::schedule::pending(site, &id).await? {
                    return Ok((Status::Scheduled, None));
                }
            }
            db::query!(
                tx,
                "UPDATE editorial_content SET trashed={trash} WHERE id={id}::uuid"
            )
            .statement()
            .await?;
            record_receipt(tx, &key, &digest, &receipt).await?;
            Ok((Status::Saved, Some(receipt)))
        })
        .await
    }
}

async fn duplicate(
    actor: &Principal,
    site: Uuid,
    content: String,
    head: String,
    op: String,
) -> Result<Effect> {
    // Read only the reviewed immutable revision. The save gate checks its head
    // and lock again and applies ordinary Media and taxonomy admission.
    let revision = accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        exact_revision(conn, &content, Some(&head)).await
    })
    .await?;
    let mut draft = draft_from_revision(revision, op, head.clone())?;
    draft.content_id = Uuid::new_v4().to_string();
    draft.route = format!("/copy-{}", draft.content_id);
    draft.expected_head = None;
    let source = MutationProvenance::Duplicate { content, head };
    Ok(match save_inner(actor, site, draft, Some(source)).await? {
        SaveOutcome::Saved { receipt } => (Status::Saved, Some(receipt)),
        SaveOutcome::Replayed { receipt } => (Status::Replayed, Some(receipt)),
        SaveOutcome::HeadConflict => (Status::HeadConflict, None),
        SaveOutcome::OperationConflict => (Status::OperationConflict, None),
        SaveOutcome::Locked => (Status::Locked, None),
        SaveOutcome::Trashed => (Status::AlreadyTrashed, None),
    })
}
