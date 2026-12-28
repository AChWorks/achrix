
#[cfg(test)]
#[test]
fn measured_media_readback() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let pool = temp.path().canonicalize()?;
    let site = pool.join("site");
    fs::create_dir(&site)?;
    let domain = Domain::new(pool.clone(),Uuid::new_v4(),Uuid::new_v4());
    let staged = pool.join("input");
    fs::write(&staged, vec![42u8; 4*1024*1024])?;
    let (digest,bytes) = crate::digest::file(&staged)?;
    let key = store::original_key_parts(&Uuid::new_v4().to_string(), "png", &digest)?;
    domain.admit(&site,&staged,&key,&digest,bytes)?;
    let alternate = pool.join("copy");
    fs::copy(&staged,&alternate)?;
    let read = ||->u64 { fs::read_to_string("/proc/thread-self/io").unwrap().lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap() };
    for path in [&staged,&alternate] {
        let before = read();
        let start = std::time::Instant::now();
        for _ in 0..4 {domain.admit(&site,path,&key,&digest,bytes)?;}
        let elapsed=start.elapsed();
        let delta=read()-before;
        println!("MEASURE path={:?} passes={} rchar={} elapsed_ms={}",path.file_name(),delta/(bytes as u64*4),delta,elapsed.as_millis());
    }
    Ok(())
}
