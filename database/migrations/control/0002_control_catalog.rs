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
    Ok(())
}
