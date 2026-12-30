// SPDX-License-Identifier: MPL-2.0
//! Current domain-owned initial schema. The two native migration entrypoints
//! compose these definitions in one transaction per physical database.
use laravel::{Result, db::Transaction};

// Frozen 0001 admission set, independent of the runtime registry. New
// physical types require explicit schema and capture compatibility review.
macro_rules! initial_kinds {
    () => {
        "'post','page'"
    };
}

mod accounts;
mod catalog;
mod editorial_media;
mod oauth;
mod ownership;
mod publication;
mod schedules;
mod sessions;
mod settings;
mod shared_accounts;
mod site_authority;
mod taxonomy;
mod theme_previews;
mod themes;

pub(crate) async fn control(tx: &mut Transaction<'_>) -> Result<()> {
    ownership::initialize(tx).await?;
    catalog::initialize(tx).await?;
    accounts::initialize(tx).await?;
    sessions::initialize(tx).await?;
    shared_accounts::initialize(tx).await?;
    oauth::initialize(tx).await?;
    schedules::initialize(tx).await?;
    theme_previews::initialize(tx).await
}

pub(crate) async fn site(tx: &mut Transaction<'_>) -> Result<()> {
    ownership::initialize(tx).await?;
    accounts::initialize(tx).await?;
    editorial_media::initialize(tx).await?;
    settings::initialize(tx).await?;
    themes::initialize(tx).await?;
    publication::initialize(tx).await?;
    taxonomy::initialize(tx).await?;
    tx.query(r"
        CREATE TABLE editorial_revision_terms(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            revision_id uuid NOT NULL,
            term_id uuid NOT NULL,
            is_primary boolean NOT NULL,
            PRIMARY KEY(site_id,revision_id,term_id),
            FOREIGN KEY(site_id,revision_id) REFERENCES editorial_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY(site_id,term_id) REFERENCES taxonomy_terms(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query("CREATE UNIQUE INDEX editorial_primary_term ON editorial_revision_terms(site_id,revision_id) WHERE is_primary").statement().await?;
    tx.query("CREATE INDEX editorial_term_usage ON editorial_revision_terms(site_id,term_id,revision_id)").statement().await?;
    site_authority::initialize(tx).await
}
