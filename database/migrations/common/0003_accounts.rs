// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::Scope;
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r#"CREATE TABLE credentials (
        id uuid NOT NULL,
        login text COLLATE "C" NOT NULL CHECK (login <> ''),
        password_hash text NOT NULL,
        hash_revision bigint NOT NULL DEFAULT 1,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1
    )"#).statement().await?;
    let scope = laravel::config().section::<crate::app::MigrationTarget>().scope;
    if scope == Scope::Control {
        tx.query("ALTER TABLE credentials ADD PRIMARY KEY (id), ADD UNIQUE (login)").statement().await?;
    } else {
        tx.query("ALTER TABLE credentials ADD COLUMN site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id), ADD PRIMARY KEY (site_id,id), ADD UNIQUE (site_id,login)").statement().await?;
    }
    tx.query(r"CREATE TABLE accounts (
        id bigint GENERATED ALWAYS AS IDENTITY NOT NULL,
        creation_id uuid NOT NULL,
        local_credential_id uuid,
        shared_installation_id uuid,
        shared_credential_id uuid,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1,
        administrator boolean NOT NULL DEFAULT false,
        content_read boolean NOT NULL DEFAULT false,
        draft_edit boolean NOT NULL DEFAULT false,
        CHECK ((shared_installation_id IS NULL) = (shared_credential_id IS NULL)),
        CHECK (local_credential_id IS NULL OR shared_credential_id IS NULL)
    )").statement().await?;
    if scope == Scope::Control {
        tx.query("ALTER TABLE accounts ADD PRIMARY KEY (id), ADD UNIQUE (creation_id), ADD UNIQUE (local_credential_id), ADD FOREIGN KEY (local_credential_id) REFERENCES credentials(id), ADD UNIQUE (shared_installation_id,shared_credential_id), ADD CONSTRAINT control_local_credentials CHECK (shared_credential_id IS NULL)").statement().await?;
    } else {
        tx.query("ALTER TABLE accounts ADD COLUMN site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id), ADD PRIMARY KEY (site_id,id), ADD UNIQUE (site_id,creation_id), ADD UNIQUE (site_id,local_credential_id), ADD FOREIGN KEY (site_id,local_credential_id) REFERENCES credentials(site_id,id), ADD UNIQUE (site_id,shared_installation_id,shared_credential_id)").statement().await?;
    }
    Ok(())
}
