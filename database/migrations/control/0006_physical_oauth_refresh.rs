// SPDX-License-Identifier: MPL-2.0
//! Only reviews started after this migration can issue renewable credentials.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for statement in [
        "ALTER TABLE oauth_connections
            ADD COLUMN renewable boolean NOT NULL DEFAULT false,
            ADD COLUMN grant_expires_at timestamptz,
            ADD COLUMN refresh_digest text,
            ADD COLUMN access_scope text,
            ADD CHECK ((refresh_digest IS NULL) = (grant_expires_at IS NULL)),
            ADD CHECK (refresh_digest IS NULL OR (renewable AND token_digest IS NOT NULL))",
        "DROP INDEX oauth_expiry",
        "CREATE INDEX oauth_expiry ON oauth_connections(owner_key,(COALESCE(grant_expires_at,expires_at)))",
        // Keep only digests. Even a replay from several rotations ago must
        // identify the exact connection until expiry or disconnection.
        "CREATE TABLE oauth_refresh_tokens (
            digest text PRIMARY KEY,
            connection_id uuid NOT NULL REFERENCES oauth_connections(id) ON DELETE CASCADE
        )",
        "CREATE INDEX oauth_refresh_connection ON oauth_refresh_tokens(connection_id)",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
