// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE achrix_ownership (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), kind text NOT NULL CHECK (kind IN ('control', 'site')), identity uuid NOT NULL, installation_id uuid NOT NULL)").statement().await?;
    let config = laravel::config();
    let target = config.section::<crate::app::MigrationTarget>();
    let kind = target.scope.kind();
    let identity = target.identity.to_string();
    let installation = config.section::<crate::config::topology::Topology>()
        .identity(crate::config::topology::Scope::Control).to_string();
    laravel::db::query!(tx, "INSERT INTO achrix_ownership (kind, identity, installation_id) VALUES ({kind}, {identity}::uuid, {installation}::uuid)").insert().await?;
    if let crate::config::topology::Scope::Site(site) = target.scope {
        // Until the domain schema is tenant-aware, this is a dedicated
        // physical database with exactly one enrolled logical site.
        tx.query("CREATE TABLE site_enrollments (site_id uuid PRIMARY KEY, placement_epoch bigint NOT NULL CHECK (placement_epoch > 0))").statement().await?;
        let site = site.to_string();
        let epoch = crate::sites::ownership::INITIAL_PLACEMENT_EPOCH;
        laravel::db::query!(tx, "INSERT INTO site_enrollments (site_id, placement_epoch) VALUES ({site}::uuid, {epoch})").insert().await?;
    }
    Ok(())
}
