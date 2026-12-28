set -euo pipefail
test ! -e tests/ax203_idle.rs
sed -e '/runtime.idle_timeout = Some/d' -e 's/task::timeout(10.seconds()/let idle_since=std::time::Instant::now(); task::timeout(120.seconds()/' -e 's/100.milliseconds()/500.milliseconds()/' -e '/let (fresh, rows)/i\        println!("real idle release_ms={}",idle_since.elapsed().as_millis()); assert!(idle_since.elapsed().as_secs()>=59);' tests/tenant_persistence.rs >../ax203/idle-probe.rs
cp ../ax203/idle-probe.rs tests/ax203_idle.rs
trap 'if cmp -s tests/ax203_idle.rs ../ax203/idle-probe.rs; then rm tests/ax203_idle.rs; fi' EXIT
bash ../ax203/idle.sh
