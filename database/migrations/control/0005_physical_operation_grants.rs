// SPDX-License-Identifier: MPL-2.0
//! Preserve each existing grant exactly. Preview lifetime follows its source.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for statement in [
        "ALTER TABLE oauth_connections ADD COLUMN scope text",
        "UPDATE oauth_connections SET scope=concat_ws(' ',CASE WHEN content_read THEN 'content:read' END,CASE WHEN draft_edit THEN 'draft:write' END)",
        "ALTER TABLE oauth_connections ALTER COLUMN scope SET NOT NULL, ADD CHECK(scope<>''), DROP COLUMN content_read, DROP COLUMN draft_edit",
        "ALTER TABLE theme_previews ALTER COLUMN source_session DROP NOT NULL,
            ADD COLUMN connection_id uuid REFERENCES oauth_connections(id) ON DELETE CASCADE,
            ADD CHECK ((source_session IS NULL) <> (connection_id IS NULL))",
        "CREATE INDEX theme_preview_connection ON theme_previews(connection_id) WHERE connection_id IS NOT NULL",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
