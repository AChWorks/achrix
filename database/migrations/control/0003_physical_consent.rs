// SPDX-License-Identifier: MPL-2.0
//! A pending browser decision has no exchangeable code or token.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE oauth_connections ALTER COLUMN code_digest DROP NOT NULL,
        ADD CONSTRAINT oauth_token_requires_code CHECK (token_digest IS NULL OR code_digest IS NOT NULL)")
        .statement().await?;
    Ok(())
}
