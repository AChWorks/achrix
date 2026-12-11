// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE sites ADD COLUMN public_base_path text NOT NULL DEFAULT '/', ADD COLUMN management_base_path text NOT NULL DEFAULT '/'").statement().await?;
    // Existing root bindings remain root bindings. Ambiguous retained
    // ownership needs operator inspection, not automatic reassignment.
    let conflict = tx.query("SELECT EXISTS (SELECT 1 FROM (SELECT id, public_origin AS origin, public_base_path AS path FROM sites UNION SELECT id, management_origin, management_base_path FROM sites) AS bindings GROUP BY origin, path HAVING count(DISTINCT id)>1)").scalar::<bool>().await?.unwrap_or(true);
    if conflict {
        return Err(laravel::Error::msg("Ambiguous retained site bindings; reconcile ownership before migration"));
    }
    tx.query("CREATE INDEX sites_public_origin_idx ON sites (public_origin)").statement().await?;
    tx.query("CREATE INDEX sites_management_origin_idx ON sites (management_origin)").statement().await?;
    Ok(())
}
