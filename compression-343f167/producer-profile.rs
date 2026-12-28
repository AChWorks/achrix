use flate2::{Compression,write::GzEncoder};
use std::{fs, io::Write, path::PathBuf, time::Instant, hint::black_box};
fn main() {
    let root=PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mut samples:Vec<_>=fs::read_dir(root).unwrap().map(|e|{let e=e.unwrap(); (e.file_name().to_string_lossy().into_owned(),fs::read(e.path()).unwrap())}).collect();
    samples.sort_by(|a,b|a.0.cmp(&b.0));
    let levels=[1,3,6];
    println!("level,round,sample,identity_bytes,gzip_bytes,elapsed_us");
    for round in 0..5 {
        for i in 0..levels.len() {
            let level=levels[(i+round)%levels.len()];
            for (name,body) in &samples {
                let start=Instant::now();
                let mut enc=GzEncoder::new(Vec::new(),Compression::new(level));
                enc.write_all(black_box(body)).unwrap();
                let gz=enc.finish().unwrap();
                let elapsed=start.elapsed().as_nanos() as f64/1000.0;
                println!("{level},{round},{name},{},{},{elapsed:.3}",body.len(),gz.len());
                black_box(gz);
            }
        }
    }
}
