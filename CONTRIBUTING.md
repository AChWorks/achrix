# Contributing

Start with the [product specification](docs/MASTER-SPEC.md), relevant [contracts](docs/product-contracts.md), [operations](docs/operations.md), [architecture](docs/architecture.md) and current Issue/PR. The README is the navigation entry. Do not treat historical legacy work as a ready backlog.

Use a coherent isolated branch and Pull Request for tracked changes. Establish scope and exact candidate, inspect the complete effective diff, run applicable checks, respect current GitHub rules and independent review/Owner decisions. Choose validation for the actual change and risk; use real database/authorization/transport/browser/recovery evidence when required, not mocks or compile-only success. Reuse earlier evidence only when its affected inputs and assumptions still match. Source integration, release and delivery remain separate.

For GitHub Releases, use one concise title identifying AChrix and the version. Start the notes with the useful release summary rather than repeating the title as a heading; use GitHub's native prerelease label. Verify installation commands against the published release channel before advertising them.

CI checks whitespace and local Markdown targets, native format/lint/tests/build, and the initial isolated PostgreSQL/runtime profile. Reproduce these checks using the development instructions. Validate descriptor changes against the current Koinon schema from an authorized checkout. Extend validation with each affected product contract and actual operating profile; the initial readiness checks do not prove account, ingress, delivery or upgrade behavior.

Follow [Governance](GOVERNANCE.md), [Licensing](docs/legal/licensing.md), the existing [Contribution Agreement](docs/legal/cla.md) where applicable and [Trademarks](TRADEMARKS.md). Preserve third-party terms and original published rights. Verify rights/covered agreement acceptance before external contributions where required; do not invent signatures or broaden consent. Keep credentials, private records and customer data out of public Git. Report suspected security issues privately as described in [Security](SECURITY.md).
