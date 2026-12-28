#![allow(dead_code)]
#[path="digest.rs"] mod digest;
mod sites { pub(crate) mod binding { include!("binding_body.rs"); } }
mod themes { pub mod model { include!("asset_kind.rs"); } }
#[path="base.rs"] mod base;
#[path="candidate.rs"] mod candidate;
use std::{collections::BTreeMap,fs,path::{Path,PathBuf},time::Instant};
use themes::model::AssetKind;
fn load(root:&Path)->Vec<(String,PathBuf,Vec<u8>)> { let mut v=fs::read_dir(root).unwrap().map(|e| {let p=e.unwrap().path(); (p.file_name().unwrap().to_string_lossy().to_string(),p.clone(),fs::read(p).unwrap())}).collect::<Vec<_>>(); v.sort_by(|a,b|a.0.cmp(&b.0)); v }
macro_rules! variant {($fun:ident,$m:ident)=>{fn $fun(root:&Path,samples:&[(String,PathBuf,Vec<u8>)]) {
 use $m::{Tree,Artifact};
 let to_artifact=|name:&str,path:&Path,body:&[u8]|match name.rsplit_once('.').unwrap().1 {"html"=>Artifact::Html(body.to_vec()),"js"=>Artifact::Javascript(body.to_vec()),"css"=>Artifact::Css(body.to_vec()),"txt"=>Artifact::Text(body.to_vec()),"svg"=>Artifact::ThemeAsset{path:path.into(),kind:AssetKind::Svg,policy:Some("default-src 'none';".into()),digest:digest::bytes(body),bytes:body.len() as i64},_=>unreachable!()};
 fs::create_dir(root).unwrap(); let tree=Tree::new(root.into()).unwrap();
 let initial=samples.iter().map(|(name,path,body)|(format!("/{name}"),to_artifact(name,path,body))).collect::<BTreeMap<_,_>>();
 let report=|mode:&str,t:Instant,w:&$m::Work|println!("{mode},{:.3},{},{},{},{},{}",t.elapsed().as_secs_f64()*1000.,w.directories,w.entries_read,w.links,w.files,w.bytes);
 let t=Instant::now(); let first=tree.stage(None,initial).unwrap(); report("full",t,&first.work); tree.activate(None,first.root).unwrap();
 let (name,_,body)=samples.iter().find(|s|s.0.starts_with("synthetic-article-063")).unwrap(); let route=format!("/{name}"); let mut changed=body.clone(); changed.extend_from_slice(b"<p>Updated</p>");
 let t=Instant::now(); let second=tree.stage(Some(first.root),BTreeMap::from([(route,Artifact::Html(changed))])).unwrap(); report("incremental",t,&second.work); tree.activate(Some(first.root),second.root).unwrap();
 let t=Instant::now(); let graph=tree.reachable([first.root,second.root]).unwrap(); println!("verify,{:.3},{},0,0,0,0",t.elapsed().as_secs_f64()*1000.,graph.len());
}}}
variant!(run_base,base); variant!(run_candidate,candidate);
fn main(){let mut args=std::env::args_os().skip(1);let variant=args.next().unwrap();let root=PathBuf::from(args.next().unwrap());let samples=load(Path::new(&args.next().unwrap()));assert_eq!(samples.len(),161); if variant=="base" {run_base(&root,&samples)} else {assert_eq!(variant,"candidate");run_candidate(&root,&samples)}}
