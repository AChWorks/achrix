set -eu
d=../ax202
for i in {1..180}; do grep -qx 'server stopped' "$d/candidate.log" && break; sleep 5; done
grep -qx PASS-readiness "$d/candidate.log"
git diff --exit-code HEAD
test "$(git rev-parse --short HEAD)" = 2673789
p=src/publication/mod.rs
o=src/publication/old_bench_tree.rs
test ! -e "$o"
git show HEAD:$p >$d/original
git show main:src/publication/tree.rs | sed '/^#\[cfg(test)\]/,$d' >$o
trap 'if cmp -s "$p" <(cat $d/original $d/bench.rs); then cp $d/original "$p"; rm "$o" $d/original; fi' EXIT
cat $d/bench.rs >>$p
cargo test --locked --lib paired_staging -- --nocapture
