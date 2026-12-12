// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE accounts ADD COLUMN theme_author boolean NOT NULL DEFAULT false")
        .statement().await?;
    tx.query("UPDATE accounts SET theme_author=true WHERE administrator")
        .statement().await?;
    Ok(())
}
