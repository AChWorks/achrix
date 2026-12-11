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

The prior Go Foundation is no longer the active development direction. Its original [source and documentation](https://github.com/AChWorks/achrix/tree/e72e9325b8ad581dc5907e535ef1a659b3c7bd09), published release tags and their license/notice terms remain distinct historical artifacts. Existing users should select the exact compatible historical version and its original instructions; the CMS tree is not a newer Go Foundation release. See [retained compatibility obligations](docs/legacy-experience.md#legacy-artifacts-and-retained-data).
