# Third-party notices

The former Go Foundation used its optional dependencies through normal Go modules, without copying their implementations into first-party source. Its original notice record (historical commit `e72e9325b8ad581dc5907e535ef1a659b3c7bd09`, THIRD_PARTY_NOTICES.md) and distributed artifacts identified their applicable third-party terms and corresponding-source obligations. No old dependency or notice set becomes a dependency of the new CMS merely through the history reset. Do not remove required notices from historical artifacts or infer relicensing from the repository's new product identity.

Record the actual terms/notices of any new distributed dependency or asset when selected under [licensing](docs/legal/licensing.md).


## Initial native application

The direct Rust dependencies are Laravel Rust (MIT), serde, serde_json, url, tempfile, cookie and percent-encoding (MIT OR Apache-2.0), and uuid (Apache-2.0 OR MIT). Exact dependency versions and registry checksums are owned by the committed Cargo lockfile. The resolved Linux dependency graph includes other permissive license expressions and their accompanying notices; dependency license metadata is not a substitute for the applicable license texts and distribution audit.

Inspect the resolved target-specific graph with `cargo tree --locked --target x86_64-unknown-linux-gnu --prefix none --format '{p} | {l}'`. Before distributing an artifact, verify its actual dependency/asset set, required notices, source and license obligations, and include the appropriate texts with the artifact under the licensing contract. No production artifact is distributed by this development slice.

## Editorial and Media development dependencies

The Package B candidate adds Tiptap (core, pm, react, starter-kit; MIT) through npm; exact packages and dependencies are recorded in `package-lock.json`. Its structured editing engine includes ProseMirror components. The Rust renderer uses MiniJinja (Apache-2.0); image and png are MIT OR Apache-2.0, and moxcms is BSD-3-Clause OR Apache-2.0. The Rust dependency graph and exact versions are recorded in `Cargo.lock`. Verify the actual frontend bundle and target-specific Rust dependency set, applicable license texts and notices before distribution; this development candidate does not establish distribution clearance.
