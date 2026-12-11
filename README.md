# AChrix CMS

AChrix is AChWorks' lightweight content management product for blogs and small sites, designed for independent site ownership, straightforward administration and efficient static public delivery.

The current development direction recovers the useful product knowledge of the former Rixa CMS. It does not continue the former Go application Foundation, copy its runtime or promise compatibility with its APIs. This repository is in a **documentation and architecture-decision phase**: no new CMS executable, installer, supported hosting profile or production release is available from the current product tree. Laravel Rust is a candidate, not an accepted implementation stack.

## Project map

- [Product specification](docs/MASTER-SPEC.md) — accepted product outcomes and scope.
- [Product contracts](docs/product-contracts.md) — editorial, Media, Themes, public publication, access and localization.
- [Installation and operations](docs/operations.md) — supported-experience goals, independent site transfer and lifecycle/recovery boundaries.
- [Architecture decision state](docs/architecture.md) — technology and representative validation decisions still required.
- [Retained experience and compatibility](docs/legacy-experience.md) — historical Rixa/Go Foundation evidence, limitations and obligations, not current product support.
- [Contributing](CONTRIBUTING.md), [governance](GOVERNANCE.md), [security reporting](SECURITY.md), [license](LICENSE) and [trademarks](TRADEMARKS.md).

## Former Go Foundation

The prior Go Foundation is retired. AChrix CMS starts a new development history in this existing repository; its former Release and Tag identities are retired, and the CMS is not a newer Go Foundation release. Retained lessons and historical source identities are evidence, not an active dependency or a promise of old source availability. Previously granted license rights and actual distribution obligations remain unchanged. See [retained experience and obligations](docs/legacy-experience.md#legacy-artifacts-and-retained-data) and the [transition record](https://github.com/AChWorks/koinon/issues/56).
