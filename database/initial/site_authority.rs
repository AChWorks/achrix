// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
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
    tx.query(laravel::db::AssertSqlSafe(format!(r"
        CREATE FUNCTION public.achrix_lock_site(wanted_site uuid,wanted_pool uuid,wanted_installation uuid,wanted_instance uuid,wanted_placement text,wanted_epoch bigint,wanted_mutation boolean)
        RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $lock${}$lock$
    ",crate::sites::runtime::LOCK_SITE_BODY))).statement().await?;
    let config = laravel::config();
    let target = config.section::<crate::app::MigrationTarget>();
    let crate::config::topology::DatabaseTarget::SitePool(pool) = target.target else {
        return Err(laravel::Error::msg(
            "Site authority migration requires a physical pool target",
        ));
    };
    crate::sites::runtime::provision(
        tx,
        config.section::<crate::config::topology::Topology>(),
        pool,
    )
    .await
}
