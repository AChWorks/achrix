// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // A configured pool UUID is not proof of the actual prepared database.
    // Bind it once to the native ownership instance and placement policy.
    tx.query("CREATE TABLE site_data_pools (id uuid PRIMARY KEY, instance_id uuid NOT NULL UNIQUE, placement text NOT NULL CHECK (placement IN ('shared','dedicated')))").statement().await?;
    tx.query("CREATE TABLE sites (id uuid PRIMARY KEY, public_origin text NOT NULL, management_origin text NOT NULL, enabled boolean NOT NULL DEFAULT true, data_pool_id uuid NOT NULL REFERENCES site_data_pools(id), data_epoch bigint NOT NULL CHECK (data_epoch > 0))").statement().await?;
    // Dedicated exclusivity is checked under the Control owner gate.
    // Shared placement retains the same indexed, nonunique assignment.
    tx.query("CREATE INDEX sites_data_pool_idx ON sites (data_pool_id)").statement().await?;
    // Durable placement intent survives an interrupted operator process.
    // The final catalog assignment and committed marker change atomically.
    tx.query("CREATE TABLE site_data_moves (operation_id uuid PRIMARY KEY, site_id uuid NOT NULL REFERENCES sites(id), source_pool_id uuid NOT NULL REFERENCES site_data_pools(id), source_instance_id uuid NOT NULL, source_epoch bigint NOT NULL CHECK (source_epoch > 0), target_pool_id uuid NOT NULL REFERENCES site_data_pools(id), target_instance_id uuid NOT NULL, target_epoch bigint NOT NULL CHECK (target_epoch=source_epoch+1), review_digest text NOT NULL CHECK (review_digest ~ '^[0-9a-f]{64}$'), committed boolean NOT NULL DEFAULT false, CHECK (source_pool_id<>target_pool_id), UNIQUE(site_id,source_epoch))").statement().await?;
    tx.query("CREATE UNIQUE INDEX site_data_moves_pending_site ON site_data_moves(site_id) WHERE NOT committed").statement().await?;
    tx.query("CREATE INDEX site_data_moves_pending_target ON site_data_moves(target_pool_id) WHERE NOT committed").statement().await?;
    Ok(())
}
