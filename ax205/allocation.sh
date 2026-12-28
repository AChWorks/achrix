set -eu
cd "$D"
for n in 128 4096 8192; do
 for v in before after after before; do
  (unset PREVIOUS; if test "$v" = before; then export PREVIOUS=1; fi
  TMPDIR=/tmp COUNT="$n" ./alloc.test retained_graph_cost --ignored --nocapture)
 done
done
