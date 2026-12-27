// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // One ownership classification for shared identities, independently
    // of enablement. This view owns no credential data.
    tx.query("CREATE VIEW shared_credentials AS SELECT c.id,c.login,c.password_hash,c.hash_revision,c.enabled,c.epoch FROM credentials c WHERE NOT EXISTS (SELECT 1 FROM accounts a WHERE a.local_credential_id=c.id)").statement().await?;
    // Derived discovery only; authoritative membership stays in the site.
    tx.query("CREATE TABLE shared_site_candidates (credential_id uuid NOT NULL REFERENCES credentials(id) ON DELETE CASCADE, site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, PRIMARY KEY(credential_id, site_id))").statement().await?;
    tx.query("CREATE INDEX shared_site_candidates_site_idx ON shared_site_candidates(site_id)")
        .statement()
        .await?;
    // Both native session rows own the transient handoff. There is no
    // second browser credential or independently renewable login lifetime.
    tx.query("CREATE TABLE shared_site_switches (id uuid PRIMARY KEY, source_site uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, source_session text NOT NULL REFERENCES interactive_sessions(id) ON DELETE CASCADE, source_account bigint NOT NULL, source_auth text NOT NULL, source_revision bigint NOT NULL, target_site uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, target_session text REFERENCES interactive_sessions(id) ON DELETE CASCADE, challenge uuid UNIQUE, authorized boolean NOT NULL DEFAULT false, expires_at timestamptz NOT NULL, CHECK (source_site <> target_site), CHECK ((target_session IS NULL) = (challenge IS NULL)), CHECK (NOT authorized OR challenge IS NOT NULL))").statement().await?;
    tx.query(
        "CREATE INDEX shared_site_switches_source_idx ON shared_site_switches(source_session)",
    )
    .statement()
    .await?;
    tx.query(
        "CREATE INDEX shared_site_switches_target_idx ON shared_site_switches(target_session)",
    )
    .statement()
    .await?;
    tx.query("CREATE INDEX shared_site_switches_expiry_idx ON shared_site_switches(expires_at)")
        .statement()
        .await?;
    Ok(())
}
