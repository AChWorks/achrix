// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        DO $policy$
        DECLARE relation record;
        BEGIN
            FOR relation IN
                SELECT c.relname, c.oid
                FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                WHERE n.nspname='public' AND c.relkind='r'
                    AND c.relname NOT IN ('achrix_ownership','site_enrollments','migrations')
            LOOP
                IF NOT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid=relation.oid
                    AND attname='site_id' AND atttypid='uuid'::regtype AND attnotnull) THEN
                    RAISE EXCEPTION 'Site relation % has no tenant owner',relation.relname;
                END IF;
                EXECUTE format('ALTER TABLE public.%I ENABLE ROW LEVEL SECURITY',relation.relname);
                EXECUTE format('ALTER TABLE public.%I FORCE ROW LEVEL SECURITY',relation.relname);
                EXECUTE format('CREATE POLICY site_authority ON public.%I USING (site_id=public.achrix_current_site()) WITH CHECK (site_id=public.achrix_current_site())',relation.relname);
            END LOOP;
        END
        $policy$
    ").statement().await?;
    tx.query(r"
        CREATE FUNCTION public.achrix_lock_site(wanted_site uuid,wanted_pool uuid,wanted_installation uuid,wanted_epoch bigint)
        RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $lock$
        DECLARE admitted boolean;
        BEGIN
            SELECT true INTO admitted
            FROM public.site_enrollments e JOIN public.achrix_ownership o ON o.singleton
            WHERE e.site_id=wanted_site AND e.placement_epoch=wanted_epoch
              AND o.kind='site' AND o.identity=wanted_pool AND o.installation_id=wanted_installation
              AND NOT EXISTS(SELECT 1 FROM public.site_enrollments sibling WHERE sibling.site_id<>e.site_id)
            FOR UPDATE OF e;
            RETURN coalesce(admitted,false);
        END
        $lock$
    ").statement().await?;
    let config = laravel::config();
    let target = config.section::<crate::app::MigrationTarget>();
    let crate::config::topology::Scope::Site(site) = target.scope else {
        return Err(laravel::Error::msg("Site authority migration requires a site target"));
    };
    crate::sites::runtime::provision(tx, config.section::<crate::config::topology::Topology>(), site).await
}
