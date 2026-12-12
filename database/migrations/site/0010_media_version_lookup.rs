// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE INDEX media_original_bytes ON media_sources(format,digest,byte_count)").statement().await?;
    tx.query("CREATE INDEX media_clean_bytes ON media_representations(profile,digest,byte_count)").statement().await?;
    tx.query("CREATE INDEX media_source_history ON media_sources(media_id,created_at DESC,id DESC)").statement().await?;
    Ok(())
}
