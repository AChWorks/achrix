// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE interactive_session_defaults (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), idle_minutes integer NOT NULL DEFAULT 129600 CHECK (idle_minutes > 0))").statement().await?;
    tx.query("INSERT INTO interactive_session_defaults DEFAULT VALUES")
        .statement()
        .await?;
    tx.query("CREATE TABLE interactive_sessions (id text PRIMARY KEY, scope text NOT NULL, payload text NOT NULL, last_activity timestamptz NOT NULL, expires_at timestamptz NOT NULL CHECK (expires_at >= last_activity))").statement().await?;
    tx.query("CREATE INDEX interactive_sessions_scope_expiry_idx ON interactive_sessions (scope, expires_at)").statement().await?;
    tx.query("CREATE INDEX interactive_sessions_expiry_idx ON interactive_sessions (expires_at)")
        .statement()
        .await?;
    Ok(())
}
