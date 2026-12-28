
#[cfg(test)]
#[allow(dead_code)]
#[path = "old_bench_tree.rs"]
mod old_bench_tree;
#[cfg(test)]
#[test]
fn paired_staging() -> laravel::Result<()> {
    use std::collections::BTreeMap;
    use std::time::Instant;
    macro_rules! sample {
        ($variant:ident, $step:expr) => {{
            let tmp = tempfile::tempdir()?;
            let t = $variant::Tree::new(tmp.path().into())?;
            let make = |version| (0..256).map(|i| (format!("/test-{i}"), $variant::Artifact::Html(format!("Title {version} {i} {}","x".repeat(900)).into_bytes()))).collect::<BTreeMap<_,_>>();
            let first=t.stage(None,make(1))?;
            let changes=make(2);
            let now=Instant::now();
            let next=t.stage(Some(first.root),changes)?;
            let us=now.elapsed().as_micros();
            assert_eq!(std::fs::read(t.artifact_path(next.root,"/test-125","html")?)?,format!("Title 2 125 {}","x".repeat(900)).as_bytes());
            let start=Instant::now();
            retire!($variant,t,first);
            let reclaim=start.elapsed().as_micros();
            t.reachable([next.root])?;
            println!("BENCH {} {} {} {} {} {} {}",$step,stringify!($variant),us,reclaim,next.work.files,next.work.links,next.work.bytes);
        }};
    }
    macro_rules! retire {
        (tree,$t:ident,$s:ident) => { $t.remove_nodes($s.nodes.iter().map(|n| n.id))?; };
        (old_bench_tree,$t:ident,$s:ident) => { for node in &$s.nodes { $t.remove_node(node.id)?; } };
    }
    for i in 0..16 {
        if i%4==0 || i%4==3 {sample!(old_bench_tree,i);} else {sample!(tree,i);}
    }
    Ok(())
}
