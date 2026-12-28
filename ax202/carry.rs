use app::publication::tree::{Tree,Artifact};
fn main(){
 let t=Tree::new(std::env::args().nth(1).unwrap().into()).unwrap();
 let a=t.stage(None,[("/post/60".into(),Artifact::Html(b"old".to_vec())),("/post/445".into(),Artifact::Html(b"keep".to_vec()))].into()).unwrap();
 t.activate(None,a.root).unwrap();
 let b=t.stage(Some(a.root),[("/post/60".into(),Artifact::Gone)].into()).unwrap();
 assert_eq!(std::fs::read(t.artifact_path(b.root,"/post/445","html").unwrap()).unwrap(),b"keep");
 assert_eq!(t.active().unwrap(),Some(a.root));
 println!("{:?}",b.work);
}
