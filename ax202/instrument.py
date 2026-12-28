from pathlib import Path
import subprocess
p=Path('src/publication/tree.rs')
s=p.read_text()
s+='''
use std::sync::atomic::{AtomicU64,Ordering::Relaxed};
pub static MODE:AtomicU64=AtomicU64::new(3);
static NS:[AtomicU64;6]=[const {AtomicU64::new(0)};6];
'''
s=s.replace('let mut normalized =','let begin=std::time::Instant::now(); for x in &NS{x.store(0,Relaxed);} let mut normalized =').replace('Ok(Stage { root, nodes, work })','eprintln!("PROFILE mode={} stage={} ns={:?} files={} dirs={} reused={}", MODE.load(Relaxed),begin.elapsed().as_micros(),NS,work.files,work.directories,work.reused_records); Ok(Stage { root, nodes, work })')
s=s.replace('if prior != record {','if MODE.load(Relaxed)&1==0 || prior != record {')
for i,line in enumerate(['fs::File::open(path)?.sync_all()?;', 'file.sync_all()?;', 'fs::hard_link(entry.path(), path.join(name))?;', 'symlink(PathBuf::from("..").join(child.to_string()), path.join(key))?;', 'match fs::hard_link(source, dest) {']):
 if i==4:s=s.replace(line,'let tick=std::time::Instant::now();let res=fs::hard_link(source,dest);NS[4].fetch_add(tick.elapsed().as_nanos() as u64,Relaxed);match res {')
 else:s=s.replace(line,'let tick=std::time::Instant::now();'+line+f'NS[{i}].fetch_add(tick.elapsed().as_nanos() as u64,Relaxed);')
p.write_text(s)
p=Path('src/publication/store.rs')
s=p.read_text()
o=subprocess.check_output(['git','show','main:'+str(p)],text=True)
def graph(s):return s[s.index('    if !stage.nodes.is_empty() {',s.index('async fn persist(')):s.index('    let root = stage.root.to_string();',s.index('async fn persist('))]
s=s.replace(graph(s),'let timer=std::time::Instant::now(); if super::tree::MODE.load(std::sync::atomic::Ordering::Relaxed)&2==0 {'+graph(o)+'} else {'+graph(s)+'} eprintln!("GRAPH {}",timer.elapsed().as_micros());')
p.write_text(s)
p=Path('tests/support/publication_growth.rs')
s=p.read_text()
s=s[:s.index('    // The same shared source')]+'''
    let mut prior=tree.active()?.unwrap();
    let new_image_route=image_route;
    let replacement_inode=image_inode;
    for (i,mode) in [3,0,1,3,2,1,2,0,3,2,3,1,0,3,0,2,1].into_iter().enumerate(){
    app::publication::tree::MODE.store(mode,std::sync::atomic::Ordering::Relaxed);
    let title=format!("Growth global site title {i:02}");
'''+s[s.index('    // Unlike a local revision'):]
s=s.replace('json!("Growth global site title")','json!(title)').replace('.contains("Growth global site title")','.contains(&title)')
s=s[:s.rindex('    Ok(())')]+'''
    prior=active;
    let response=app.get(format!("{address}&action=publication-review")).with_cookies_from(&admin).await;
    response.assert_ok();
    review=response.json();
    }
    Ok(())
}
'''
p.write_text(s)
