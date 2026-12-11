# Installation, management and independent site recovery

The product owns its installation and operating experience, not a reusable Foundation installer. This documents the intended contract and the currently implemented development subset below; it does not itself establish a supported hosting profile. Use established native packaging, service, database, storage and deployment capabilities where they meet it.

## Supported profiles and onboarding

A stable official one-line entry selects and authenticates a compatible prebuilt artifact for the chosen channel/platform before privileged execution. Stable and development channels are explicit; do not silently substitute prereleases or require normal operators to compile the product. A missing compatible artifact/prerequisite yields a useful next action. Use verified existing compatible tools and infrastructure instead of forcing upgrades or replacing unrelated services. Provision only genuinely supported dependencies with the actual authority. Do not infer capability from a panel name, detected binary or writable PHP/web root.

Provide coherent direct server, full-screen terminal, direct CLI and web management over the same owning operation model. The intended first panel-assisted profile is aaPanel; further panels depend on actual execution, service, database, private storage, ingress/TLS and authority support rather than brand. On constrained/shared hosts report missing capabilities and what the operator/provider needs to enable, without bypassing authority. Host effects use narrow supported mechanisms, never a generic root/shell bridge.

Guided setup inspects current installation and usable prerequisites, collects only necessary unresolved inputs (domains/origins, deployment/data choices, initial administrator credentials as applicable), validates dependencies and preserves correct entries during error/back navigation. Review real affected state and target before consequential effects. Persist protected operation progress; create missing owned data/service/bootstrap only through the supported profile. Initialization must not grant ownership to the first public visitor. Close protected temporary setup access after completion. Verify migrations, working persistent restartable service, readiness and real administration login/URL. Resume after interruption without creating duplicate database, account or service.

Terminal navigation should be task-oriented, show actual installation/version/health and admin URL, preserve valid inputs, support keyboard/back/help/cancel/resize/plain/no-color/noninteractive output. No hidden prompts in automated operations. CLI remains a diagnosis/recovery path when web is unavailable. Web and terminal use consistent state/actions but appropriate interactions, not separate lifecycle engines. Web-triggered long-running work remains observable across disconnect or replacement of its UI process.

## Ongoing lifecycle

Use one compatible installation artifact, with per-site features activated only when needed. A single-site default and optional multi-site setup are supported product outcomes. Adding a site later is a durable scoped operation: preserve the existing configuration, other sites, credentials and active version; bind the reviewed topology, independently validate the new site's authority, ingress, data and asset ownership; recover interrupted work and verify the actual expanded healthy topology. Do not silently restore stale setup credentials, reuse another site's physical target or let changing topology invalidate an accepted update without rechecking.

For installation/update/activation, bind the actual candidate, active identity, observations, authority, preconditions and intended effect; an assessment plan is not execution permission. Observe and fence prior uncertain effects before replay. Distinguish missing, unknown, unsupported, already verified and drifted state. Retain durable intent/attempt and result where correctness needs it. Native processes, database/tool resources and competing lifecycle work have explicit ownership and cancellation/recovery.

Routine compatible administrator-triggered updates authenticate and stage the exact artifact, establish appropriate recovery, check explicit migration/retained-state compatibility before activation, serialize conflicting effects, apply migrations deliberately and verify actual active identity/readiness. Preserve configuration, credentials, accounts, content/revisions, grants, original Media, theme/appearance, publication relationships and any required session/revocation semantics. Source/binary rollback is not data rollback. Where incompatible state prevents reversal, preserve evidence and a tested forward recovery/restore strategy. Do not run unexpected migration from ordinary requests. Unattended updates are a later separate opt-in decision.

Ordinary removal removes only positively owned executable/service material and retains configuration, databases, Media and other durable site state by default, with understandable reinstall/recovery path. Do not remove shared prerequisites, panel-managed siblings or unknown state. Destructive purge remains a distinct accepted direction requiring its own defined ownership, effect preview, explicit authorization and isolated proof; historical authorized cleanup of a demo is not general purge evidence. Keep any genuine pre-ownership shared-resource baseline needed for recovery.

## Independent site transfer and retained state

A portable site includes coherent authoritative content/revision/appearance/theme history, current site users/credentials/grants/accountable records and necessary operation state, private originals and references, active public generation/route history or a demonstrated regeneration contract, source/dependency/schema identity and required protected configuration/key material. Retain the structured content and schema/extension provenance needed to read or migrate the actual revisions and reproduce the intended public generation; derived indexes and immutable artifacts may be reused or reconstructed only under a demonstrated consistency/recovery contract. Do not silently drop unsupported retained blocks or break site-local reference identity during transfer. Decide exact capture format and consistency/restore scope from the selected storage/deployment profile. Keep the site independent of the source control installation; remap/recreate installation-level operators and bindings deliberately, without treating historical audit actors as current grants.

Use maintained native capture/restore mechanisms. Related database, assets and publication state need a demonstrated common capture point (quiescence, snapshot or another verified mechanism), not unrelated backups taken near each other. Protect data, credentials and keys, validate integrity, safe archive/paths, source/target compatibility and exclusive target ownership before effects. Prove restoration into isolated compatible targets with actual data/file/authorization relationships and readiness before ingress. Distinguish target activation failure/uncertainty from verified rollback; reconcile before reuse. No universal database-only/files-only restore or disaster recovery guarantee follows.

Legacy Rixa's controlled transfer excluded browser sessions, deployment credentials/DSNs/TLS secrets and source Control DB. Ordinary compatible updates instead tested retained sessions/credentials. Preserve that distinction; define current grant/session/revocation treatment explicitly for the new product rather than assuming old credentials are safe or interchangeable. Reconcile external effects and current access after restoration. If real legacy data or captured bundles exist, retain the compatible original executable and necessary provenance/recovery until an authorized migration or retirement is verified. Do not invent backward compatibility or discard data from lack of an inventory. [Legacy experience](legacy-experience.md#legacy-artifacts-and-retained-data) records the historical format and current obligations.

## Resources, diagnostics and support claims

Use finite demand-based resource acquisition/reuse/reclamation, per-site isolation and measured aggregate budgets including databases, workers, expensive processing, replicas, ingress, publication and maintenance. Configured maximum, warm reserve and current demand differ. Disabled/unused capabilities should not allocate idle resources unnecessarily. Tune only genuine operator-variable settings with valid defaults; real intrinsic resource/security/data constraints remain explicit. No arbitrary site-count limit, fixed infrastructure version gate or automatic adaptive controller is implied. Measure real workloads before making capacity/performance claims. Draining a coordinator does not prove all owned work ended; preserve dependencies until actual dependent work is safely stopped.

Give actionable field/precondition/phase/known-or-uncertain outcomes and next actions, preserve protected original causes/correlation before mapping errors, and avoid secret leaks, repetitive logs or loss of the only useful evidence. Diagnose lifecycle and product effects through the authorized operator path, not by exposing internal mechanics to ordinary users.

Verify each profile with representative actual install/prerequisite reuse, interruption/reentry, restart, authenticated browser/CLI/TUI, coherent update, recovery/transfer and retained-data removal. Check relevant authorization, accessibility, localization and shared-resource ownership. Document the exact supported subset, not assumptions about a host brand, released archive, production capacity, zero downtime or RPO/RTO. Release/provenance, activation and live support are separate evidence boundaries.


## Initial development profile

This is a non-production, single-host lifecycle slice, not the finished setup experience. Use a protected operator-owned directory for installation configuration and the same canonical configuration directory for all lifecycle commands. Provision separate PostgreSQL databases with separate non-superuser owner roles; revoke unrelated roles' access. Use a fresh database from the standard PostgreSQL baseline with the ordinary public schema in each database. An unowned target must contain no unrelated retained objects or large objects; the only recognized interrupted-initialization exception is the matching empty native migration history and its structural dependencies. Additional objects in an unowned database require inspection rather than automatic adoption. Supply dedicated, initially empty private-root directories outside the application's public directory, with permissions appropriate to the actual service identity. Do not share database or private-root ownership across sites. The initial application does not create database roles, provision TLS, or activate services.

Set `ACHRIX_TOPOLOGY_FILE` to a protected JSON file outside public paths. It binds durable installation and site UUIDs to physical databases and private roots; the Control catalog owns registered origins, not this file. Example structure (placeholder credentials, paths and identities):

```json
{
  "installation_id": "10000000-0000-4000-8000-000000000001",
  "control_database_url": "postgres://control:REPLACE@localhost/control",
  "sites": [
    {
      "id": "10000000-0000-4000-8000-000000000002",
      "database_url": "postgres://site:REPLACE@localhost/site",
      "private_root": "/private/achrix/site"
    }
  ]
}
```

Supply normal native environment configuration, including a protected persistent `APP_KEY` and suitable `APP_BASE_PATH`. Never commit real topology or credential files. Keep the topology and site-private roots disjoint from the effective native public directories (including mounted public local disks). Startup checks canonical path relationships and reachable serving aliases, without opening unrelated site databases or traversing their private content. Missing ordinary site roots can remain offline. The native serving directories and their links/mounts must remain operator-controlled; do not add public links, bind mounts or copies of protected data during service operation. This preflight is not a substitute for deployment/filesystem isolation. For the pre-provisioned resources, explicitly run the native migration composition for each target, then register the verified site in Control:

```sh
ACHRIX_MIGRATION_TARGET=control target/debug/achrix migrate
ACHRIX_MIGRATION_TARGET=site:10000000-0000-4000-8000-000000000002 target/debug/achrix migrate
target/debug/achrix achrix:register-site 10000000-0000-4000-8000-000000000002 --public-origin https://site.example.test --management-origin https://manage.example.test
target/debug/achrix achrix:ready
target/debug/achrix achrix:ready --site 10000000-0000-4000-8000-000000000002
target/debug/achrix achrix:site 10000000-0000-4000-8000-000000000002
```

Use the same explicit target for native `migrate:status`. Only forward migrations are implemented by this profile; explicit schema imports and implicitly discovered native schema artifacts for the selected connection are refused before migration. Do not use destructive fresh migrations or schema import as setup recovery. The native migration history is checked read-only against the composition from the compiled migration files: a valid pending prefix needs an explicit forward migration; missing, unknown, duplicate or incompatible recorded history on an owned target requires inspection. No ordinary startup or readiness operation migrates the database. Lifecycle mutation commands hold a filesystem lock in the protected configuration directory. Do not run conflicting external provisioning or migrations against the same targets; distributed coordination is not established.

The database ownership record and private-root identity marker establish matching durable identities; an exact registration retry reconciles matching ownership through file and directory synchronization before committing or confirming the catalog state. A nonempty unowned target, mismatched identity or changed registered origin requires operator inspection rather than adoption or overwrite. An interrupted filesystem marker write can leave a pending file; retain and inspect it before reentry rather than deleting unknown data. No automatic rebind, transfer, restore, purge or arbitrary origin update is implemented. Site readiness explicitly checks its registered identity, native migration history, database and root; Control catalog reads do not open unrelated site databases. Native `/up` proves successful boot only, not current full-site health or management authorization.

Run the actual integration suite after building, against a **disposable** PostgreSQL cluster only. Supply `PGHOST`, `PGPORT`, `PGUSER` and authentication using standard PostgreSQL client configuration; the fixture administrator must be able to create and remove test roles and databases. Set `ACHRIX_TEST_DB_HOST` if the application's TCP endpoint differs from the administration endpoint.

```sh
ACHRIX_TEST_POSTGRES=1 scripts/check-postgres.sh
```

The test creates independent disposable roles/databases/roots, verifies forward migration and incomplete-history reentry, refusal of unsupported schema artifacts and unowned retained state, read-only history checks, catalog/root retry and durability semantics, role isolation, serving-path preflight and native HTTP boot/restart, then removes its fixture resources. It does not establish a released-state upgrade, authenticated HTTPS journey or aaPanel support.
