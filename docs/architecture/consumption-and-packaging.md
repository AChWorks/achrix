# Consumption and Packaging

## Supported reuse

A suitable product consumes versioned Core and selected reusable component dependencies **throughout its supported product lifecycle**, while its thin composition shell and product/domain behavior remain independently owned. AChrix remains the maintained Foundation dependency after initial installation: improvements ship in official Core/component releases and reach consumers through deliberately selected updates, not regenerated or manually copied runtime sources. [ADR-0006](../decisions/ADR-0006-independent-components-and-lifecycle.md) owns the independent version units; [ADR-0005](../decisions/ADR-0005-initial-go-consumption.md) records the original Go consumption decision. Exact supported versions and APIs need executable evidence.

The consumer must identify/pin its Core and selected component versions, deliberately review updates and check the resolved compatible set and migrations before activation. Shared security and lifecycle fixes must be obtainable through this path. Products rebuild, validate and redeploy their binaries to receive dependency updates; changing the Foundation source does not update a deployed product automatically.

Generated bootstrap files may transfer to the product. Shared runtime is not an unmanaged permanent source copy. A justified fork has explicit independent ownership/maintenance and follows [Trademark Policy](../../TRADEMARKS.md); ordinary dependency consumption remains the default shared path.

## Product development lifecycle

Use AChrix as a **maintained dependency for the lifetime of a suitable product**, not as one-time generated source. The product should be independently owned yet able to adopt later reviewed compatible Core/Module releases without carrying private AChrix patches. This is the normal supported path; an intentional fork/exit has separate maintenance obligations.

| Stage | Product maintainer action | Authoritative contract and evidence |
| --- | --- | --- |
| Decide | Confirm AChrix fits; choose only the required Modules and a supported runtime/storage profile. Keep the business model, product policy, configuration and deployment ownership in the product. | [Module ownership](module-model.md), [supported environment](../operations/operability-performance.md#supported-environment) |
| Bootstrap | Create a separately owned product module; pin exact reviewed Core and component releases, commit the product's `go.mod`/`go.sum`, retain the tested resolved dependency inventory, and compose only through exported contracts. | [Start a product](#start-a-product), [component inventory](../../modules.json) |
| Extend | Implement domain operations and persistence in product code. Call existing authorized AChrix Application/Module services instead of duplicating common behavior. For a missing shared seam, propose an upstream versioned contract in AChrix rather than patching its source. | [Extend and upgrade](#extend-and-upgrade-without-losing-product-code), [public contracts](contracts-and-interfaces.md) |
| Integrate | Reuse the product's current identity, authorization and domain invariants for UI, HTTP and MCP where applicable; enable only deliberately supported channels. No transport or library grants additional product authority. | [Application/public contracts](contracts-and-interfaces.md#internal-and-external-programmatic-coverage), [security](../security/security-and-authorization.md) |
| Validate and deliver | Exercise real product use cases with the resolved dependency graph, startup/readiness, required data migrations, authorized and denied operations, supported deployment and diagnostic paths. Record exact product and selected component identities. | [Install and upgrade](../lifecycle/lifecycle-and-compatibility.md#install-and-upgrade), [consumer tests](../../fixtures/notes/README.md) |
| Upgrade | Review Core/Module release and migration changes as a compatible **set**; adopt new pinned versions, rebuild and test the product, stage and verify stateful changes, then activate through a recoverable product deployment. Publishing a Module does not update deployed product binaries. | [Upgrade steps](#extend-and-upgrade-without-losing-product-code), [compatibility and recovery](../lifecycle/lifecycle-and-compatibility.md#compatibility-and-recovery) |

**Where changes belong:** a product-specific capability, data model or policy stays in that product; reusable behavior or a missing generic public extension point belongs in the owning AChrix Module after compatibility review. A project consuming AChrix does **not** modify the Foundation as part of ordinary feature work. The same boundaries apply to agents and automated product development, not just manual contributions.

## Start a product

Choose an exact reviewed Core release from [GitHub Releases](https://github.com/AChWorks/achrix/releases), then keep its exact dependency identity and the compatible versions of selected components in the consumer's module files and build evidence. [ADR-0006](../decisions/ADR-0006-independent-components-and-lifecycle.md) owns independent version units; [the packaging transition](../lifecycle/lifecycle-and-compatibility.md#monolithic-to-independent-module-packaging) governs adoption from monolithic releases. AChrix remains pre-v1 until explicitly changed. Existing consumers must apply every relevant step in the [lifecycle and migration guide](../lifecycle/lifecycle-and-compatibility.md) before adopting a newer release. Use the toolchain and database/storage profile from the current [supported environment](../operations/operability-performance.md#supported-environment) and the owning Module guides linked below.

Create your own Go module and pin the exact version:

```bash
mkdir my-product
cd my-product
go mod init example.com/my-product
ACHRIX_VERSION="<reviewed-release-tag>"
go get "github.com/AChWorks/achrix@$ACHRIX_VERSION"
```

Save this complete minimal composition as `main.go`:

```go
package main

import (
    "context"
    "errors"
    "fmt"
    "log"
    "time"

    "github.com/AChWorks/achrix"
)

func run() error {
    // The product owns policy. This example denies every domain operation.
    policy := achrix.PolicyFunc(func(context.Context, achrix.Principal, string, string) error {
        return achrix.ErrDenied
    })
    app, err := achrix.New(achrix.Config{
        StartupTimeout:  5 * time.Second,
        ShutdownTimeout: 5 * time.Second,
    }, policy)
    if err != nil {
        return err
    }
    if err := app.Start(context.Background()); err != nil {
        return err
    }

    readyCtx, cancelReady := context.WithTimeout(context.Background(), time.Second)
    readyErr := app.Ready(readyCtx)
    cancelReady()

    // A server product closes ingress and drains its domain work before this.
    stopCtx, cancelStop := context.WithTimeout(context.Background(), 5*time.Second)
    defer cancelStop()
    return errors.Join(readyErr, app.Shutdown(stopCtx))
}

func main() {
    if err := run(); err != nil {
        log.Fatal(err)
    }
    fmt.Println(achrix.Version())
}
```

Then run:

```bash
go mod tidy
go mod verify
go run .
```

Expected output is the exact selected Foundation version. This Core-only program opens no database, file store or HTTP listener. It proves the dependency and bounded composition entry point; it supplies no authentication or product domain operation. Commit the product's `go.mod`/`go.sum`. Use ordinary module resolution, without `replace`, `go.work` overrides or copied Foundation runtime source.

### Add only the Modules the product needs

Core and official components below have independent Go-module versions. Select a reviewed compatible set rather than unrelated “latest” versions. [The inventory](../../modules.json) owns module paths/directories; each module manifest owns its dependency requirements. Import, construct and pass only needed runtime Modules to `achrix.New`. An unconstructed Module opens no pool or worker. Related packages within one owning component still share its version; packages outside the imported graph need not be compiled into that executable.

| Need | Public entry and owning guide | Required composition / product obligation |
| --- | --- | --- |
| Accounts, passwords and sessions | [Identity](../../identity/README.md): `identity.NewPostgres`, `identity.NewService`, `identity.NewWeb`; optional [account HTTP/MCP workflow](../../identity/remote/README.md) | Identity requires Audit and Core authorization ABI 2. Product owns profiles, explicit grants and trusted HTTPS ingress. |
| Accountable events and bounded query/export | [Audit](../../audit/README.md): `audit.NewPostgres`, `audit.NewService`; optional [HTTP/MCP pages](../../audit/remote/README.md) | Identity/Audit use the same supported PostgreSQL consistency boundary. Atomic append uses the caller's native transaction; it is not distributed atomicity. |
| Private original attachments and clean image preparation | [Media](../../media/README.md): `media.NewPostgres`, `media.NewService` | Core authorization ABI 2; private Linux storage and explicit product permissions. Default PNG/JPEG; explicit SVG opt-in is private-only. `PreparePublicImage` is a separate exact-asset capability and grants no publication or public URL. |
| Optional site resolution and management planning | [Multi-Site](../../multisite/README.md): `multisite.New` or `multisite.NewManaged`, `multisite.NewService` | Core authorization ABI 2. Resolver-only use remains valid; managed mode adds safe inventory and per-site selection/activation plans. Product owns persistence, typed construction, trusted ingress and actual activation/isolation; single-site products may omit it. |
| Account/Media administration | [Admin](../../admin/README.md): `admin.New`, `Handler()`, `ConfigureServer`; [Media surface](../../media/admin/README.md) | Compose Identity/Web authentication plus explicit owning surfaces and product policy. The presentation shell is mounted separately, not an `achrix.Module`; owning database Modules still participate in Core lifecycle. |
| Optional interface localization | [File-based localization](../web/localization.md): `admin/localize.Load`, `Catalog.For`, named parameters/plurals | Import the public helper without constructing Admin or Core. The package shares the Admin component version; products and Modules own their catalog domains, supported-language policy and explicit reload. |
| Installation assessment and re-entry planning | [Installation](../../installation/README.md): `Assess`, immutable plan and `Recheck` | Standalone tooling before a Core runtime/database/admin exists. Products declare requirements and provide verified observations/adapter authority/progress; product/adapters own actual effects and postflight. |
| Optional user-authorized MCP and HTTP access | [Bridge](../../bridge/README.md) resource-server adapters; [Multi-Site reads](../../multisite/remote/README.md), [private Media workflow](../../media/remote/README.md), [Identity administration](../../identity/remote/README.md), [Audit pages](../../audit/remote/README.md) | Mount a bounded handler over existing typed application operations. Product supplies current credential verification, user/client binding and connection/channel admission; owning services still authorize each operation. This presentation component is not an `achrix.Module`, OAuth issuer, background connection manager or separate daemon. |

Add only needed module paths with exact reviewed versions **after the product imports and composes them**; otherwise `go mod tidy` removes requirements that no product code uses. For example, an Identity/Audit composition with those imports already in its source pins its chosen set together:

```bash
ACHRIX_CORE_VERSION="<reviewed-core-version>"
ACHRIX_AUDIT_VERSION="<compatible-audit-version>"
ACHRIX_IDENTITY_VERSION="<compatible-identity-version>"
go get "github.com/AChWorks/achrix@$ACHRIX_CORE_VERSION" "github.com/AChWorks/achrix/audit@$ACHRIX_AUDIT_VERSION" "github.com/AChWorks/achrix/identity@$ACHRIX_IDENTITY_VERSION"
go mod tidy
go mod verify
go list -m all
```

Inspect the resulting direct/transitive versions; an owning component may require other components, including its optional presentation packages. Go dependency selection and successful compilation do not prove runtime ABI, schema or deployment compatibility. Record a tested compatible set in product manifests/build evidence.

Import `/identity/remote` or `/audit/remote` only for the selected network workflow; each optional package shares its owning component's version. Direct Identity/Audit service imports remain free of compiled Bridge/MCP dependencies, even though the component module graph includes optional presentation requirements. Configure distinct canonical HTTP/MCP resource audiences and verifiers, current connection admission and bounded protected diagnostics before explicitly mounting the endpoints. The verifier supplies authenticated product principals and nonsecret client/connection labels; operation arguments never supply those claims.

For a stateful product, follow the owning public signatures/examples:

1. Supply product-owned configuration/secrets, supported PostgreSQL credentials and, if needed, an exclusive mode-`0700` private Media directory outside webroots.
2. Run only participating Modules' public `Migrate(ctx, dsn)` operations explicitly with deadlines, serialized by the product's install/deploy path. Preserve published SQL and ledgers; requests/startup do not install schema.
3. Construct typed Modules, compose the Application with a fail-closed product Policy, then construct the owning Services. Construct Audit Service before Identity Service; Identity and Audit must use the same supported database profile.
4. Start and check readiness before opening ingress. Authentication supplies a principal; each domain operation separately authorizes its capability/target. Public authentication admission, navigation, collection metadata, object bytes and mutation grants are distinct.
5. On shutdown, stop ingress and drain product-owned requests/transactions before shutting down the Application. Deadlines bound cooperative work; in-process Modules are trusted code.

The attributed Identity workflow requires Audit's version-2 schema and a compatible Identity/Audit binary set before ingress. Preserve immutable migration history and follow the [explicit upgrade and recovery boundary](../lifecycle/lifecycle-and-compatibility.md#audit-attribution-schema-boundary); installing an optional route never migrates data. Identity's own schema and the existing capability ABI revisions do not change for this attribution addition.

[Notes](../../fixtures/notes/README.md) and its [Identity/Audit](../../fixtures/notes/README.md#optional-identity-and-audit-http-and-mcp-composition), [Media](../../fixtures/notes/README.md#private-media-proving-composition)/[Admin browser](../../fixtures/notes/README.md#admin-browser-proving-composition) compositions demonstrate public API wiring, product-owned policy and normal pinned consumption. They are fixtures, not a production starter distribution; copy only product-owned example/bootstrap material you deliberately maintain, never shared runtime or private implementations.

### Extend and upgrade without losing product code

Keep product/domain packages, schemas, roles, content/media relationships, configuration and deployment code in the product. Implement supported public interfaces or use typed public collaborators; request an upstream Foundation contract extension when no public seam fits rather than patching dependency-cache files, modifying the Foundation for one product, shadowing Modules or importing private implementation. A deliberate fork or product exit is permitted but explicitly transfers replacement/compatibility/security and any necessary data migration/operational obligations to the product; it does not receive later shared fixes through the normal compatible dependency-upgrade path. Such an exit is an owned migration decision, not the normal product extension pattern.

Before a product feature is integrated, use this ownership decision:

| Need | Correct implementation home | Avoid |
| --- | --- | --- |
| Existing shared capability | Compose and invoke the owning released AChrix Module through its documented public contract and current product permission checks. | Copying a Module, editing its source/dependency cache, importing private implementation, direct writes to Module-owned tables. |
| Product-specific behavior | Implement and test in the product; store product-owned data and expose only its intended operations. | Adding business roles, schemas or screens to Core merely because the product uses AChrix. |
| Shared capability/extension gap | Record the concrete consumer contract, propose a backward-compatible AChrix Module/API change, review and release it upstream, then pin and adopt it in the product. | Maintaining one-off Foundation forks or pretending unshipped interfaces exist. |
| External integration | Use a reviewed bounded adapter appropriate to the owning product/Module and preserve applicable versioned contracts and replacement path. | Selecting a provider only for implementation speed or leaking provider internals into public AChrix APIs. |

Before accepting a Foundation dependency update in a product, positively verify:

- **Dependency identity:** exact Core, selected Module and transitive versions; module/capability ABI and any required version constraints. Successful compilation alone does not prove compatibility.
- **Product behavior:** affected Application/UI/HTTP/MCP use cases as applicable, current user and resource authorization, negative paths and important product-specific invariants; no duplicate shared implementation or private import has appeared.
- **Persisted state:** relevant migration ledgers, retained configuration, credentials/keys, data and asset relationships; stage recovery for changes that can alter data. Never claim source rollback restores incompatible data.
- **Activation:** supported deployment artifact, preflight, bounded downtime/interruption handling, ready/health checks and a safe rollback, roll-forward or reconciliation plan suitable for the actual changes.
- **Traceability:** the tested candidate product build, source/dependency identities, schema versions, actual checks and unsupported/breaking cases. Record product-facing adaptation when a release is intentionally incompatible.

These are **acceptance decisions for affected changes**, not a demand to retest unrelated Modules or a promise of automatic/hot updates. Consumers should keep a verifiable path to later compatible releases even when deferring a particular update.


For an upgrade, choose an exact reviewed component version, inspect its release/migration notes and public/dependency/schema diff against the whole affected dependency set, then:

```bash
# Select the component path and exact reviewed version before running.
ACHRIX_MODULE_PATH="github.com/AChWorks/achrix/media"
ACHRIX_MODULE_VERSION="<reviewed-compatible-module-version>"
go get "$ACHRIX_MODULE_PATH@$ACHRIX_MODULE_VERSION"
go mod tidy
go mod verify
go test ./...
go build ./...
```

Validate affected product behavior, stage explicit migrations and a coherent rebuilt product artifact, then activate through its supported deployment/recovery profile. Retain Core `achrix.Version()`, each participating component's `Version()`/`Descriptor.Version`, resolved module versions, product build and migration identities. Updating a dependency preserves separately owned product source; a breaking API or schema change can still require deliberate adaptation. Code rollback does not reverse data or external effects.

A real product must identify its minimum workflow and enabled Modules, policy, data/storage and deployment profile. CMS/content is one candidate; AChrix owns no CMS content model. Aggregate capacity, product update UX and production backup/recovery remain product/deployment evidence and require their own authorized implementation rather than following automatically from Foundation composition.

## Develop and extend a component

Keep one coherent owner for behavior, public contracts, state/migrations and related presentation packages. Use the existing component when the change belongs there; a helper or optional subsystem does not automatically earn another module/version. A new independent component must have a real consumer, clear ownership, public seam and inventory/release/validation coverage.

- Implement intentionally public typed interfaces and ordinary explicit constructor wiring. Keep private data/provider details behind the owning boundary; avoid internal imports or another component's SQL.
- Document required/optional capability ABI revisions, supported component dependencies, configuration/defaults, permissions/targets, bounded failures, state/migrations and disable/re-enable/removal/recovery obligations. A Go dependency version and a capability ABI are different contracts.
- Keep constructors and descriptors deterministic and side-effect-free where the owning contract requires it. Acquire only the resources of active instances, verify readiness before ingress and drain owned work before resource closure.
- Preserve immutable published migrations and map breaking API/schema changes to the owning component's version and consumer migration guidance. Compatible independent releases still need an actually tested product combination.
- Run focused checks inside the owning module with `GOWORK=off`. Root `go test ./...` covers Core only. [Validation selection](../operations/operability-performance.md#validation-commands) owns affected module, normal pinned Notes consumption and complete cross-boundary proof; temporary authoring workspaces never replace that evidence.
- Release under the component's own tag namespace and exact source identity through [Lifecycle](../lifecycle/lifecycle-and-compatibility.md#source-release-preparation-and-verification). Update consumers deliberately; publishing source does not rebuild or activate an installed product.

## Module installation

Compose trusted Modules at build time through public contracts into a pinned, tested product executable/image. Core and official component units have independent dependency versions; related packages inside one component share its owning version. One built product has one selected version for each Go module. Sites on a shared product installation can activate different supported capabilities without mixing different versions of that same dependency. Their `Descriptor.Version` reports that actual source-backed dependency identity under the [public version contract](contracts-and-interfaces.md#capability-abi-and-composition); development/replacement labels are explicit and never an invented release.

Installing/updating code selects or builds a compatible product artifact. An already packaged optional Module may be enabled/disabled through explicit product configuration under dependencies, authorization and data-lifecycle rules. **Code/artifact presence, advertised capability availability, runtime activation/resource acquisition, authorization and durable state/data removal are distinct.** Enabling a path never grants permission by itself; disabling one never implies uninstalling code, reversing migrations or deleting retained data. A change that alters the composed Module/capability graph normally takes effect through construction, validation and activation of a new Application instance/product artifact under the product lifecycle; it does not imply mutating the running graph, hot-unloading Go code or a dynamic plugin runtime.

The same distinction applies inside a Module when a real optional subsystem is justified. Product composition may omit that subsystem, or include its code while keeping its runtime capability inactive, according to the owning Module's explicit supported contract. If omitting a subsystem from the build materially avoids dependencies or artifact/resource cost, use an explicit package/composition boundary where useful; this does not by itself create a new Module, Go module, repository or service.

For per-site selection, use the optional [Multi-Site management contract](../../multisite/README.md). Its immutable replacement plan does not start/stop Modules or persist configuration. Products reauthorize, compare the expected configuration revision, persist consistently, stop/drain affected work, construct only selected typed instances, validate dependencies/readiness and activate through a supported lifecycle path. A plan fingerprint is a precondition, not permission. Retain inactive data and reject a composition whose required dependencies are absent.

Standard distributions offer prepared compatible combinations; custom compositions use a trusted publisher/build pipeline. A UI may identify a Core/Module change while applying a coherent product artifact. [Lifecycle](../lifecycle/lifecycle-and-compatibility.md#product-update-experience) owns the simple user-facing update flow and activation/recovery. External integration remains available under Module model; Core needs no source/archive loader, marketplace or build service.

## Module ownership versus distribution

The [Module model](module-model.md) decides whether a capability belongs in Core, a reusable AChrix Module or the product. That ownership decision is deliberately separate from packaging/distribution.

Official executable component units live in the existing repository as independent Go modules under [ADR-0006](../decisions/ADR-0006-independent-components-and-lifecycle.md). [modules.json](../../modules.json) is the machine-readable inventory; each owning `go.mod` declares its path and dependencies. Core uses the root tag namespace, while a child uses `<module-directory>/vMAJOR.MINOR.PATCH`; the version supplied to `go get` is the semantic version, not the repository tag prefix. Future breaking majors follow Go's module-path rules.

A **Go package** organizes imports/source. A **Go module** owns dependency requirements and release/version identity. A **repository** and a **service/process** are separate source-ownership and runtime/deployment decisions. Independent component versions can remain in one process, deployment and relational database indefinitely. Internal subsystems do not need separate Go modules, and a new repository/service still needs additional ownership/security/operational or lifetime-cost evidence.

The monolithic-to-split transition must move the root and all selected official child dependencies coherently. Old root releases contain those child package paths; combining them with split child modules can create ambiguous imports. Follow [the transition contract](../lifecycle/lifecycle-and-compatibility.md#monolithic-to-independent-module-packaging) rather than adding a child to an old root by trial and error.

A Distribution is an optional curated product-class composition, such as content/CMS or API/headless. It consumes the Foundation and keeps product delivery/domain ownership; it is not a permanent source fork or a constraint on other products.

## Public and license boundaries

An independent consumer/extension must compose through intentionally public contracts, without runtime source copying or internal imports. Keep implementation details private and artifact/license scope clear. [Licensing](../legal/licensing.md) owns notices, covered-source obligations and any separately designated Apache-2.0 SDK; an exported symbol alone does not create that SDK or require another repository.

Pinned/local/third-party dependencies must remain usable without a registry account or central runtime service. Registry discovery, signing and update delivery belong to optional release/tooling boundaries in [Lifecycle](../lifecycle/lifecycle-and-compatibility.md). A listing, license, certification and runtime permission are separate evidence.

## Executable consumption proof

[fixtures/notes](../../fixtures/notes/README.md) is a separately composed consumer with its own Go module. It pins source-backed Core/component versions in its manifests; no `replace`, `go.work`, Foundation source copying or Foundation internal import is used. `scripts/validate.sh` copies only consumer-owned source into an isolated workspace and downloads the selected components into a new module cache with normal checksums, then compares runtime/embedded source with the candidate and uses the public contracts. Every built component identity must match its own resolved pin.

The [Identity/Audit remote fixture](../../fixtures/notes/README.md#optional-identity-and-audit-http-and-mcp-composition) exercises the actual services over TLS and the official MCP SDK with real PostgreSQL, current permissions and atomic account/session/attribution behavior. A separate retained fixture carries attributed and unattributed records through the coherent native database restore. Full validation also checks that direct domain imports do not pull Bridge/MCP into the compiled graph. Compilation or a skipped local database test does not establish the persistence/restore result; exact executed acceptance remains in candidate CI and review evidence.

The fixture is evidence for this boundary, not a real product or authorization to create a product repository. Update its affected Core/component requirements explicitly through ordinary `go get <module-path>@<reviewed-commit-or-version>`, `go mod tidy`, validation and a coherent consumer rebuild. A Foundation source update alone never updates an existing consumer executable.
