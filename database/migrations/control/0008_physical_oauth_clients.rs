// SPDX-License-Identifier: MPL-2.0
//! An unapproved review belongs to the owner, without registering a client.
//! Only the decision that creates an exchangeable code can enroll one.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [
        "ALTER TABLE oauth_clients ADD COLUMN source text NOT NULL DEFAULT 'manual'
            CHECK(source IN ('manual','cimd'))",
        // 0003 requires a code digest for every issued token. Exchange and
        // renewal retain it for replay detection, so removal still cascades.
        "ALTER TABLE oauth_connections
            ADD COLUMN enrolled_client_id text GENERATED ALWAYS AS
                (CASE WHEN code_digest IS NOT NULL THEN client_id END) STORED,
            ADD FOREIGN KEY(owner_key) REFERENCES oauth_owners(owner_key) ON DELETE CASCADE",
        "ALTER TABLE oauth_connections
            ADD FOREIGN KEY(owner_key,enrolled_client_id) REFERENCES oauth_clients(owner_key,client_id) ON DELETE CASCADE,
            DROP CONSTRAINT oauth_connections_owner_key_client_id_fkey",
    ] {
        tx.query(sql).statement().await?;
    }
    Ok(())
}
