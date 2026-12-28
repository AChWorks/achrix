# AChrix performance evidence through #207

Reference snapshot for [#180](https://github.com/AChWorks/achrix/issues/180). The product is on main. This tag holds selected synthetic measurement data, source probes and historical fixture scripts from the retired Dev workspace. Production data, credentials, toolchains, built archives and full logs are excluded. Use the linked PRs for outcomes, source revisions and limitations. A probe can describe a rejected approach.

- Named profile directories preserve management, delivery and compression experiments from #188–#196. The suffix identifies the source checkpoint or experiment.
- axNNN directories correspond to PR numbers. ax205 contains restore and graph experiments. ax206 compares cursor and compact mapping. ax207 contains the follow-up on a5c1151 described in #180, separate from the #207 interface change.
- See repro.txt where present. In each experiment use a writable copy, matching historical source, clean build output and isolated disposable PostgreSQL and storage. Inspect paths before use. Scripts refer to original sibling directories, portable tools and sometimes omitted build outputs. Rebuild from the recorded revision and adjust local paths. No installer or release artifacts are provided.
- Verify extracted files with `sha256sum -c SHA256SUMS`. Process peaks from separate samples need not coincide. These measurements do not qualify hosting capacity.
