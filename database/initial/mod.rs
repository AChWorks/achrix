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
mod ownership;
mod publication;
mod sessions;
mod settings;
mod shared_accounts;
mod site_authority;
mod theme_previews;
mod themes;

pub(crate) async fn control(tx: &mut Transaction<'_>) -> Result<()> {
    ownership::initialize(tx).await?;
    catalog::initialize(tx).await?;
    accounts::initialize(tx).await?;
    sessions::initialize(tx).await?;
    shared_accounts::initialize(tx).await?;
    theme_previews::initialize(tx).await
}

pub(crate) async fn site(tx: &mut Transaction<'_>) -> Result<()> {
    ownership::initialize(tx).await?;
    accounts::initialize(tx).await?;
    editorial_media::initialize(tx).await?;
    settings::initialize(tx).await?;
    themes::initialize(tx).await?;
    publication::initialize(tx).await?;
    site_authority::initialize(tx).await
}
