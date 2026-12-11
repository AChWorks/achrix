// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE achrix_ownership (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), kind text NOT NULL CHECK (kind IN ('control', 'site')), identity uuid NOT NULL)").statement().await?;
    let config = laravel::config();
    let target = config.section::<crate::app::MigrationTarget>();
    let kind = target.scope.kind();
    let identity = target.identity.to_string();
    laravel::db::query!(tx, "INSERT INTO achrix_ownership (kind, identity) VALUES ({kind}, {identity}::uuid)").insert().await?;
    Ok(())
}
