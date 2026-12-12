# AChrix CMS

AChrix is AChWorks' CMS, designed to start with lightweight blogs and small sites and evolve into a broad, general-purpose CMS. It prioritizes independent site ownership, straightforward administration and efficient static public content delivery.

The accepted architecture is a native-first modular monolith based on Laravel Rust and PostgreSQL, designed for efficient small installations and future growth. The initial native application implements the persistence, install-readiness, protected first-administrator CLI, internal accounts, site bindings, scoped-session foundation, native web management, shared-site sign-on and existing-account reassociation. The current development profile also includes editorial, Media, static publication, code-first Themes, localized management and managed installation/site-transfer operations. It is not a published production release or a supported production hosting profile. The product does not depend on the retired Go Foundation or promise its API compatibility.

## Installation and releases

Select an available compatible asset from the [official releases](https://github.com/AChWorks/achrix/releases). Development prereleases are for evaluation, not production support. The standalone [release-source/bootstrap guide](docs/operations.md#official-release-source-and-standalone-bootstrap-development-adapter) explains how to verify the exact artifact and prepare the matching operator tools without requiring Rust or Node on the host. Follow the [direct Linux managed-service profile](docs/operations.md#direct-linux-managed-service-development-profile) to configure, review and explicitly install it.

## Development

Use the pinned Rust/Node toolchains and committed Cargo/npm lockfiles. Node is a build-time dependency, not a server runtime:

```sh
npm ci --ignore-scripts
npm run check
npm run build
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

See the [initial development profile](docs/operations.md#initial-development-profile) for explicit configuration, migrations, site registration, initial administrator setup, readiness and real PostgreSQL integration checks. Internal account operations and scoped PostgreSQL sessions use native Laravel Rust mechanisms. The initial management surface supports verified binding-relative login, scoped logout, account and selected-site administration, idle-policy settings, explicit shared-site sign-on and existing-account association/recovery. The protected guided setup prepares a pre-provisioned site through the native lifecycle. The bounded retained-data development-build transition is qualified in [Package A](https://github.com/AChWorks/achrix/issues/151). The [Package B development candidate](docs/operations.md#package-b-editorial-and-publication-development-candidate) includes native editorial/Media operations, immutable publication generations and an optional Nginx+njs static serving and maintenance profile. Package B is complete for its accepted development profile ([Issue #163](https://github.com/AChWorks/achrix/issues/163)); The [Package C Theme development profile](docs/operations.md#code-first-themes-development-profile) and installed interface localization are complete for the accepted development profile ([Issue #165](https://github.com/AChWorks/achrix/issues/165)). See the [Package D development lifecycle](docs/operations.md#package-d-development-lifecycle) for exact build artifacts, the standalone official GitHub bootstrap/release-source development adapter, direct Linux managed-service profile, selected-site Operations, protected terminal menu, offline and managed capture/restore, and independent active-publication reprojection. Package D implementation and isolated direct Linux/systemd, PostgreSQL and Nginx/njs qualification are integrated; see [Package D acceptance](https://github.com/AChWorks/achrix/issues/167) and [official releases](https://github.com/AChWorks/achrix/releases) for qualification and distribution status. aaPanel is deferred; no production hosting claim.

## Project map

- [Product specification](docs/MASTER-SPEC.md) — accepted product outcomes and scope.
- [Product contracts](docs/product-contracts.md) — editorial, Media, Themes, public publication, access and localization.
- [Installation and operations](docs/operations.md) — supported-experience goals, independent site transfer and lifecycle/recovery boundaries.
- [Architecture](docs/architecture.md) — accepted stack, ownership, evolution, resource efficiency and qualification boundaries.
- [Retained experience and compatibility](docs/legacy-experience.md) — historical Rixa/Go Foundation evidence, limitations and obligations, not current product support.
- [Contributing](CONTRIBUTING.md), [governance](GOVERNANCE.md), [security reporting](SECURITY.md), [license](LICENSE), [third-party notices](THIRD_PARTY_NOTICES.md) and [trademarks](TRADEMARKS.md).

## Former Go Foundation

The prior Go Foundation is retired. AChrix CMS starts a new development history in this existing repository; its former Release and Tag identities are retired, and the CMS is not a newer Go Foundation release. Retained lessons and historical source identities are evidence, not an active dependency or a promise of old source availability. Previously granted license rights and actual distribution obligations remain unchanged. See [retained experience and obligations](docs/legacy-experience.md#legacy-artifacts-and-retained-data) and the [transition record](https://github.com/AChWorks/koinon/issues/56).
