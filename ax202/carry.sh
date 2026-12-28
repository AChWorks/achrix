set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
rustc --edition=2024 -L dependency=target/debug/deps --extern app=target/debug/libapp.rlib ../ax202/carry.rs -o "$d/test"
mkdir "$d/tree"
LD_PRELOAD=$PWD/../ax202/inject.so "$d/test" "$d/tree"
