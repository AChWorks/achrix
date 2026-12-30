// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // A configured pool UUID is not proof of the actual prepared database.
    // Bind it once to the native ownership instance and placement policy.
    tx.query("CREATE TABLE site_data_pools (id uuid PRIMARY KEY, instance_id uuid NOT NULL UNIQUE, placement text NOT NULL CHECK (placement IN ('shared','dedicated')))").statement().await?;
    tx.query("CREATE TABLE sites (id uuid PRIMARY KEY, public_origin text NOT NULL, management_origin text NOT NULL, enabled boolean NOT NULL DEFAULT true, availability_revision uuid NOT NULL DEFAULT gen_random_uuid(), availability_pending boolean, availability_receipt text, paused_root text, CHECK (availability_pending IS NULL OR NOT enabled), data_pool_id uuid NOT NULL REFERENCES site_data_pools(id), data_epoch bigint NOT NULL CHECK (data_epoch > 0), public_base_path text NOT NULL DEFAULT '/', management_base_path text NOT NULL DEFAULT '/', session_idle_minutes integer CHECK (session_idle_minutes > 0), preview_origin text, publication_zone text NOT NULL DEFAULT 'UTC')").statement().await?;
    // Installation organization only. Never a source of grants or site-local data.
    tx.query("CREATE TABLE site_groups (id uuid PRIMARY KEY, name text NOT NULL)")
        .statement()
        .await?;
    tx.query("CREATE TABLE site_group_members (group_id uuid NOT NULL REFERENCES site_groups(id) ON DELETE CASCADE, site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, PRIMARY KEY(group_id, site_id))")
        .statement().await?;
    tx.query("CREATE INDEX site_group_members_site ON site_group_members(site_id)")
        .statement()
        .await?;
    // Dedicated exclusivity is checked under the Control owner gate.
    // Shared placement retains the same indexed, nonunique assignment.
    tx.query("CREATE INDEX sites_data_pool_idx ON sites (data_pool_id)")
        .statement()
        .await?;
    // Media placement is independently retained, including a prepared
    // unregistered restore. NULL is the ordinary site-private dedicated
    // root, not an unbound or shared default inferred from the DB pool.
    tx.query("CREATE TABLE site_media_pools (id uuid PRIMARY KEY, instance_id uuid NOT NULL UNIQUE, placement text NOT NULL CHECK (placement IN ('shared','dedicated')), reuse_domain uuid)").statement().await?;
    tx.query("CREATE TABLE site_media_placements (site_id uuid PRIMARY KEY, pool_id uuid REFERENCES site_media_pools(id), epoch bigint NOT NULL CHECK (epoch > 0))").statement().await?;
    tx.query("CREATE INDEX site_media_placements_pool_idx ON site_media_placements(pool_id)")
        .statement()
        .await?;
    // Durable placement intent survives an interrupted operator process.
    // The final catalog assignment and committed marker change atomically.
    tx.query("CREATE TABLE site_placement_moves (operation_id uuid PRIMARY KEY, site_id uuid NOT NULL REFERENCES sites(id), source_pool_id uuid NOT NULL REFERENCES site_data_pools(id), source_instance_id uuid NOT NULL, source_epoch bigint NOT NULL CHECK (source_epoch > 0), target_pool_id uuid NOT NULL REFERENCES site_data_pools(id), target_instance_id uuid NOT NULL, target_epoch bigint NOT NULL CHECK (target_epoch=source_epoch+CASE WHEN source_pool_id<>target_pool_id THEN 1 ELSE 0 END), source_media_pool_id uuid REFERENCES site_media_pools(id), source_media_instance_id uuid, source_media_epoch bigint, target_media_pool_id uuid REFERENCES site_media_pools(id), target_media_instance_id uuid, target_media_epoch bigint, review_digest text NOT NULL CHECK (review_digest ~ '^[0-9a-f]{64}$'), committed boolean NOT NULL DEFAULT false, CHECK (source_pool_id<>target_pool_id OR source_media_epoch IS NOT NULL), CHECK ((source_media_epoch IS NULL AND target_media_epoch IS NULL AND source_media_pool_id IS NULL AND target_media_pool_id IS NULL AND source_media_instance_id IS NULL AND target_media_instance_id IS NULL) OR (source_media_epoch IS NOT NULL AND target_media_epoch IS NOT NULL AND source_media_epoch > 0 AND target_media_epoch=source_media_epoch+1 AND source_media_pool_id IS DISTINCT FROM target_media_pool_id AND (source_media_pool_id IS NULL)=(source_media_instance_id IS NULL) AND (target_media_pool_id IS NULL)=(target_media_instance_id IS NULL))))").statement().await?;
    tx.query("CREATE UNIQUE INDEX site_placement_moves_pending_site ON site_placement_moves(site_id) WHERE NOT committed").statement().await?;
    tx.query("CREATE UNIQUE INDEX site_placement_moves_data_epoch ON site_placement_moves(site_id,source_epoch) WHERE source_pool_id<>target_pool_id").statement().await?;
    tx.query("CREATE UNIQUE INDEX site_placement_moves_media_epoch ON site_placement_moves(site_id,source_media_epoch) WHERE source_media_epoch IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX site_placement_moves_media_source ON site_placement_moves(source_media_pool_id) WHERE source_media_epoch IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX site_placement_moves_media_target ON site_placement_moves(target_media_pool_id) WHERE source_media_epoch IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX site_placement_moves_pending_target ON site_placement_moves(target_pool_id) WHERE NOT committed").statement().await?;
    tx.query("CREATE INDEX sites_public_origin_idx ON sites (public_origin)")
        .statement()
        .await?;
    tx.query("CREATE INDEX sites_management_origin_idx ON sites (management_origin)")
        .statement()
        .await?;
    tx.query("CREATE UNIQUE INDEX sites_preview_origin_idx ON sites(preview_origin) WHERE preview_origin IS NOT NULL").statement().await?;
    Ok(())
}
