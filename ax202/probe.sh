set -eu
p=src/media/objects.rs
git diff --exit-code HEAD
t=$(mktemp)
cp "$p" "$t"
trap 'if cmp -s "$p" <(cat "$t" ../ax202/probe.rs); then cp "$t" "$p"; rm "$t"; else echo "unexpected modification"; exit 2; fi' EXIT
cat ../ax202/probe.rs >>"$p"
cargo test --locked --lib measured_media_readback -- --nocapture
