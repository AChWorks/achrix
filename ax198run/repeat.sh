set -eu
d=../ax198run
until grep -q '^server stopped' "$d/final.log"; do sleep 5; done
grep -q '^PASS-readiness' "$d/final.log"
git diff --exit-code HEAD
python3 "$d/sample.py"
git diff >"$d/sample.patch"
trap 'git apply -R "$d/sample.patch"' EXIT
bash "$d/probe.sh"
