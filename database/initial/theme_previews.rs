// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE theme_previews (token_digest text PRIMARY KEY, site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, source_session text REFERENCES interactive_sessions(id) ON DELETE CASCADE, connection_id uuid REFERENCES oauth_connections(id) ON DELETE CASCADE, CHECK ((source_session IS NULL) <> (connection_id IS NULL)), source_scope text NOT NULL, source_account bigint NOT NULL, source_auth text NOT NULL, source_revision bigint NOT NULL, theme_revision uuid, settings_revision uuid, content_id uuid, content_revision uuid, allow_external boolean NOT NULL, expires_at timestamptz NOT NULL, CHECK ((content_id IS NULL) = (content_revision IS NULL)))").statement().await?;
    tx.query("CREATE INDEX theme_previews_session_idx ON theme_previews(source_session)")
        .statement()
        .await?;
    tx.query("CREATE INDEX theme_previews_expiry_idx ON theme_previews(expires_at)")
        .statement()
        .await?;
    tx.query("CREATE INDEX theme_preview_connection ON theme_previews(connection_id) WHERE connection_id IS NOT NULL").statement().await?;
    Ok(())
}
