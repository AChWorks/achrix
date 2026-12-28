
#[cfg(test)]
#[laravel::test]
#[ignore]
async fn sql_overlap() -> Result<()> {
 use laravel::config::Env;
 use std::{sync::Arc,env};
 assert_eq!(env::var("ACHRIX_TEST_POSTGRES").unwrap(),"1");
 let path=PathBuf::from(env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
 let app=crate::app::configure(Env::from_process(),Topology::load(&path)?,None,false,path)?.create();
 let slots=env::var("SLOTS").unwrap();
 app.scope(async || {
 let gate=Arc::new(tokio::sync::Barrier::new(slots.len()));
 let mut jobs=vec![];
 for s in slots.bytes(){
 let slot=(s-b'0') as usize;
 let site=Uuid::parse_str(&format!("10000000-0000-4000-8000-00000000000{}",slot+2)).unwrap();
 let gate=gate.clone();
 jobs.push(task::spawn(async move {
 gate.wait().await;
 let start=std::time::Instant::now();
 let n=env::var("COUNT").unwrap().parse::<usize>().unwrap();
 match env::var("MODE").unwrap().as_str(){
 "prep" => {
 let root=store::root(site).await?;
 let rows=crate::sites::data::Data::lifecycle(site)?.read(async |c| retained_entries(c).await).await?;
 assert_eq!(rows.len(),n);
 for r in rows {let p=root.join(retained_key(&r)?.unwrap()); std::fs::create_dir_all(p.parent().unwrap())?;std::fs::write(p,[120])?;}
 },
 "raw"|"idle" => {
 let _root=store::root(site).await?;
 crate::sites::data::Data::lifecycle(site)?.read(async |c| {
 if env::var("MODE").unwrap()=="raw" {let rows=c.query("SELECT id AS source_id,format,digest,NULL::text AS profile,byte_count FROM media_sources UNION ALL SELECT r.source_id,s.format,r.digest,r.profile,r.byte_count FROM media_representations r JOIN media_sources s ON s.id=r.source_id").select().await?;assert_eq!(rows.len(),n);}
 Ok(()) }).await?;
 },
 "verify"=>verify_capture(site).await?,
 "reclaim"=>assert_eq!(reclaim(site).await?.retained_files,n),
 _=>panic!()
 }
 eprintln!("slot={slot} us={}",start.elapsed().as_micros()); Ok::<(),Error>(())
 }));
 }
 for j in jobs{j.await??;} Ok::<(),Error>(())
 }).await
}
