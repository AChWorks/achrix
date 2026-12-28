set -eu
cargo fmt --all -- --check
cargo test --offline --locked > "$D/verify.log" 2>&1
grep '39 passed; 0 failed; 6 ignored' "$D/verify.log"
cargo build --offline --locked >> "$D/verify.log" 2>&1
sed 's|support/publication_growth.rs|support/ax206_growth.rs|' tests/web_management.rs > tests/ax206_web.rs
sed -e 's/\[128, 512, 1024\]/[8, 16, 32]/g' -e 's/1064/72/g;s/1024/32/g;s/168\/552/48\/56/g' tests/support/publication_growth.rs > tests/support/ax206_growth.rs
cargo test --offline --locked --test ax206_web --no-run >> "$D/verify.log" 2>&1
TMPDIR="$D/tmp" bash "$D/pg.sh" > "$D/pg.log" 2>&1
