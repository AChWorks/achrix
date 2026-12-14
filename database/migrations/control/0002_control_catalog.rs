// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE sites (id uuid PRIMARY KEY, public_origin text NOT NULL, management_origin text NOT NULL, enabled boolean NOT NULL DEFAULT true, data_pool_id uuid NOT NULL, data_epoch bigint NOT NULL CHECK (data_epoch > 0))").statement().await?;
    // Lookup retained claims without encoding the dedicated-only rule as
    // uniqueness; shared physical placement will admit multiple sites.
    tx.query("CREATE INDEX sites_data_pool_idx ON sites (data_pool_id)").statement().await?;
    Ok(())
}
