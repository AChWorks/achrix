// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE public_settings_revisions(
            id uuid PRIMARY KEY,
            parent_revision uuid REFERENCES public_settings_revisions(id),
            actor_key text NOT NULL,
            settings jsonb NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp()
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE public_settings_state(
            singleton boolean PRIMARY KEY CHECK(singleton),
            head_revision uuid REFERENCES public_settings_revisions(id),
            intended_revision uuid REFERENCES public_settings_revisions(id)
        )
    ").statement().await?;
    tx.query("INSERT INTO public_settings_state(singleton) VALUES(true)").statement().await?;
    tx.query("ALTER TABLE publication_generations ADD COLUMN settings_revision uuid REFERENCES public_settings_revisions(id), ADD COLUMN renderer_digest text, ADD COLUMN claim_identity text").statement().await?;
    Ok(())
}
