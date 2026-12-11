// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r#"CREATE TABLE credentials (
        id uuid PRIMARY KEY,
        login text COLLATE "C" NOT NULL UNIQUE CHECK (login <> ''),
        password_hash text NOT NULL,
        hash_revision bigint NOT NULL DEFAULT 1,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1
    )"#).statement().await?;
    tx.query(r"CREATE TABLE accounts (
        id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
        creation_id uuid NOT NULL UNIQUE,
        local_credential_id uuid UNIQUE REFERENCES credentials(id),
        shared_installation_id uuid,
        shared_credential_id uuid,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1,
        administrator boolean NOT NULL DEFAULT false,
        content_read boolean NOT NULL DEFAULT false,
        draft_edit boolean NOT NULL DEFAULT false,
        UNIQUE (shared_installation_id, shared_credential_id),
        CHECK ((shared_installation_id IS NULL) = (shared_credential_id IS NULL)),
        CHECK (local_credential_id IS NULL OR shared_credential_id IS NULL)
    )").statement().await?;
    if laravel::config().section::<crate::app::MigrationTarget>().scope == crate::config::topology::Scope::Control {
        tx.query("ALTER TABLE accounts ADD CONSTRAINT control_local_credentials CHECK (shared_credential_id IS NULL)").statement().await?;
    }
    Ok(())
}
