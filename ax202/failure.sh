set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
sed 's/ && strstr(a,".record")//' ../ax202/inject.c >"$d/all.c"
gcc -shared -fPIC "$d/all.c" -o "$d/all.so"
sed 's/EMLINK/EACCES/g' "$d/all.c" >"$d/deny.c"
gcc -shared -fPIC "$d/deny.c" -o "$d/deny.so"
sed '/let b=t.stage/,$d' ../ax202/carry.rs >"$d/test.rs"
cat >>"$d/test.rs" <<'RS'
 let result=t.stage(Some(a.root),[("/post/60".into(),Artifact::Gone)].into());
 assert_eq!(t.active().unwrap(),Some(a.root));
 if std::env::args().nth(2).unwrap()=="deny"{
 assert!(result.is_err());
 assert_eq!(std::fs::read_dir(std::path::PathBuf::from(std::env::args().nth(1).unwrap()).join("objects-v3")).unwrap().count(),a.nodes.len());
 }else{
 let b=result.unwrap();
 assert_eq!((b.work.files,b.work.reused_records),(3,0));
 assert_eq!(std::fs::read(t.artifact_path(b.root,"/post/445","html").unwrap()).unwrap(),b"keep");
 t.activate(Some(a.root),b.root).unwrap();
 t.confirm_active(b.root).unwrap();
 }
 println!("PASS");
}
RS
rustc --edition=2024 -L dependency=target/debug/deps --extern app=target/debug/libapp.rlib "$d/test.rs" -o "$d/test"
for action in all deny; do
 mkdir "$d/$action"
 LD_PRELOAD="$d/$action.so" "$d/test" "$d/$action" "$action"
done
