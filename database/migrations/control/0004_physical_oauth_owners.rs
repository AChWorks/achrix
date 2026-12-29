// SPDX-License-Identifier: MPL-2.0
//! Preserve existing site grants. Control has its own key without a synthetic site.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for statement in [
        "ALTER TABLE oauth_connections DROP CONSTRAINT oauth_connections_site_id_client_id_fkey",
        "ALTER TABLE oauth_clients DROP CONSTRAINT oauth_clients_site_id_fkey",
        "ALTER TABLE oauth_sites RENAME TO oauth_owners",
        "ALTER TABLE oauth_owners DROP CONSTRAINT oauth_sites_pkey,
            ADD COLUMN owner_key text GENERATED ALWAYS AS (COALESCE('site:' || site_id::text, 'control')) STORED",
        "ALTER TABLE oauth_owners ALTER COLUMN site_id DROP NOT NULL, ADD PRIMARY KEY(owner_key)",
        "ALTER TABLE oauth_clients ALTER COLUMN site_id TYPE text USING 'site:' || site_id::text",
        "ALTER TABLE oauth_clients RENAME COLUMN site_id TO owner_key",
        "ALTER TABLE oauth_clients ADD FOREIGN KEY(owner_key) REFERENCES oauth_owners(owner_key) ON DELETE CASCADE",
        "ALTER TABLE oauth_connections ALTER COLUMN site_id TYPE text USING 'site:' || site_id::text",
        "ALTER TABLE oauth_connections RENAME COLUMN site_id TO owner_key",
        "ALTER TABLE oauth_connections ADD FOREIGN KEY(owner_key,client_id) REFERENCES oauth_clients(owner_key,client_id) ON DELETE CASCADE",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
