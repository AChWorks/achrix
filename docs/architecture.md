# Architecture decision state

AChrix is an independent CMS product, not a Foundation. The Owner selected the product direction and named Laravel Rust as the intended candidate; **no language/framework/database/deployment architecture or new implementation is accepted here**. The former Go implementation and specific Foundation mechanisms are historical evidence. Preserve actual product requirements and retained-data obligations, not old code structure or unsupported compatibility promises.

## Boundaries to preserve

- Product-owned site, Control, account/permission, editorial, Media, Theme, publication, operation/recovery and lifecycle semantics. Native framework/platform capabilities may satisfy some of these directly; no mandatory new Core, module system, wrapper or shared service follows.
- Separate privileged management, trusted public/preview script context, private authoritative state and public static artifacts. Use actual current identity and resource ownership across entrypoints. A shared installation may host many independent sites; choose the smallest supported data/isolation and resource/lifecycle topology.
- Adopt maintained dependencies at their supported public seams; avoid reproducing commodity authentication, storage, templating, localization, routing, database, job, cryptography and protocol plumbing without a demonstrated gap. Separate compiled dependency footprint, runtime activation and actual cost.
- Select only the persistence/transactions, schema/migrations, assets and capture/restore profile needed for the real product. A legacy PostgreSQL version or physical layout is not a new requirement. Evaluate real compatibility including data/credential obligations when present.

## Next architecture decision (not implementation authorization)

At the actual decision point inspect released Laravel Rust source, current official contracts, dependency/features, supported extension points, maintenance, licensing and release evidence; distinguish development branch/PR proposals from shipped functionality. Compare direct native use, appropriate independent libraries and simpler alternatives where necessary, not a mechanical Go/Rust feature list. No assumption that Laravel Rust must be used for every non-web operation, or that unmerged upstream work is available.

Use a small representative vertical CMS slice to discriminate the fit before broad implementation: actual site/account authority and private draft with exact state/outcome, static rendered output and safe public/preview boundary, normal data migration/recovery, isolated site composition, useful localized interface and a credible programmatic client. Add installation or dependency lifecycle proof where it could change the choice. Use real supported database, runtime and browser/HTTPS paths for material claims. Assess developer/AI effort, residual owned code, native capability reuse, maintenance, supported upgrade/exit, aggregate resources and actual deployment needs. Avoid parallel full CMS implementations and speculative infrastructure.

Resolve consequential choices (framework/runtime, isolation/data architecture, security and public compatibility, distribution/retained migration) with the Owner after evidence. No new Rust code, installer, API schema, production deployment, release or arbitrary new restriction is authorized by this document. Keep accepted decisions in the owning architecture/contract; keep live validation plans and evidence in Issues/PRs/CI.
