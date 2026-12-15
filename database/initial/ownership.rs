// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE achrix_ownership (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), kind text NOT NULL CHECK (kind IN ('control', 'site')), identity uuid NOT NULL, installation_id uuid NOT NULL, instance_id uuid NOT NULL, placement text, CHECK ((kind='control' AND placement IS NULL) OR (kind='site' AND placement IS NOT NULL AND placement IN ('shared','dedicated'))))").statement().await?;
    let config = laravel::config();
    let target = config.section::<crate::app::MigrationTarget>();
    let kind = target.target.schema().kind();
    let identity = target.identity.to_string();
    use crate::config::topology::{DatabaseTarget, Scope, Topology};
    let topology = config.section::<Topology>();
    let installation = topology.identity(Scope::Control).to_string();
    let instance = uuid::Uuid::new_v4().to_string();
    let placement = match target.target {
        DatabaseTarget::Control => None,
        DatabaseTarget::SitePool(pool) => Some(topology.pool_placement(pool)?.key()),
    };
    laravel::db::query!(tx, "INSERT INTO achrix_ownership (kind, identity, installation_id, instance_id, placement) VALUES ({kind}, {identity}::uuid, {installation}::uuid, {instance}::uuid, {placement})").insert().await?;
    if matches!(
        target.target,
        crate::config::topology::DatabaseTarget::SitePool(_)
    ) {
        // Physical schema initialization does not claim a logical site.
        // Enrollment and its initial domain state belong to registration.
        tx.query(r"CREATE TABLE site_enrollments (
            site_id uuid PRIMARY KEY,
            placement_epoch bigint NOT NULL CHECK (placement_epoch > 0),
            fenced_by_move uuid,
            imported_by_move uuid,
            restore_sha256 text CHECK (restore_sha256 ~ '^[0-9a-f]{64}$'),
            restore_verified boolean NOT NULL DEFAULT false,
            restore_session_idle_minutes integer CHECK (restore_session_idle_minutes > 0),
            CHECK (restore_sha256 IS NOT NULL OR (NOT restore_verified AND restore_session_idle_minutes IS NULL))
        )").statement().await?;
        // Default ownership is transaction-local, never inferred from a
        // connection, session-wide setting or the first physical enrollment.
        tx.query(laravel::db::AssertSqlSafe(format!("CREATE FUNCTION public.achrix_current_site() RETURNS uuid LANGUAGE sql STABLE SET search_path = pg_catalog AS $${}$$",crate::sites::runtime::CURRENT_SITE_BODY))).statement().await?;
    }
    Ok(())
}
