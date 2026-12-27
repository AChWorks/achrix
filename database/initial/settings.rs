// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE public_settings_revisions(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            parent_revision uuid,
            actor_key text NOT NULL,
            settings jsonb NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,parent_revision) REFERENCES public_settings_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE public_settings_state(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            head_revision uuid,
            intended_revision uuid,
            PRIMARY KEY (site_id),
            FOREIGN KEY (site_id,head_revision) REFERENCES public_settings_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,intended_revision) REFERENCES public_settings_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    Ok(())
}
