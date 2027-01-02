# Third-party notices

The former Go Foundation used its optional dependencies through normal Go modules, without copying their implementations into first-party source. Its original notice record (historical commit `e72e9325b8ad581dc5907e535ef1a659b3c7bd09`, THIRD_PARTY_NOTICES.md) and distributed artifacts identified their applicable third-party terms and corresponding-source obligations. No old dependency or notice set becomes a dependency of the new CMS merely through the history reset. Do not remove required notices from historical artifacts or infer relicensing from the repository's new product identity.

Record the actual terms/notices of any new distributed dependency or asset when selected under [licensing](docs/legal/licensing.md).


## Current native and management development candidate

Direct and transitive dependency identities are owned by the committed Cargo and npm lockfiles. Do not maintain a second handwritten version/license inventory. The Vite build emits `public/build/.vite/licenses.json` from actual bundled JS modules. The repository-owned notice collector uses the resolved target-specific native normal dependency graph and that frontend inventory, including Tailwind CSS and generated Vite helpers, to collect original packaged license/notice texts and source-file digests. When an exact published archive omits required texts, [pinned upstream originals](docs/legal/upstream-notices/sources.json) supply version-specific, digest-verified fallback evidence. These files are deduplicated by actual bytes, retain attribution and source commit URLs, and are never fetched from mutable branches at build time. A new package version needs its own verified evidence if the archive still omits notices:

```sh
npm ci --ignore-scripts --no-audit --no-fund
npm run build
cargo build --locked
python3 scripts/collect-third-party-notices.py
```

Specify `--target <Rust target triple>` when preparing a non-host artifact. The collector writes `inventory.json` and `NOTICES.txt` under the corresponding `target/third-party-notices-<target>` directory. The conservative native normal dependency graph includes build-time proc macros; it is not a proof of exact binary linkage. The Vite inventory describes emitted JS modules, not all possible assets or licenses; the collector includes the installed CSS/generator packages as explicit additional evidence. Preserve relevant original texts, verify final artifact/target, bundled native assets, source and distribution obligations under the [licensing contract](docs/legal/licensing.md), and include the applicable notices and corresponding-source information with the delivered artifact. No released CMS artifact or blanket distribution clearance is established by development collection.

## Vazirmatn NL 33.003

Copyright 2015 The Vazirmatn Project Authors (https://github.com/rastikerdar/vazirmatn)

The [bundled variable WOFF2](resources/fonts/vazirmatn/Vazirmatn-NL.woff2) is the unmodified
[Non-Latin build from v33.003](https://github.com/rastikerdar/vazirmatn/blob/83629f877e8f084cc07b47030b5d3a0ff06c76ec/misc/Non-Latin/fonts/webfonts/Vazirmatn-NL%5Bwght%5D.woff2),
SHA-256 `cdef5578ea583313cbea060a14aa107955a99717a861971b860cb564dfe1bbf5`.
The [SIL Open Font License 1.1](resources/fonts/vazirmatn/OFL.txt) is included in the release notices.
