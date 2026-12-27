// SPDX-License-Identifier: MPL-2.0
use super::*;

fn deterministic(len: usize) -> Vec<u8> {
    b"deterministic publication text payload 0123456789\n"
        .iter()
        .copied()
        .cycle()
        .take(len)
        .collect()
}

fn assert_untouched_work(work: &Work) {
    assert_eq!(work.directories, 0);
    assert_eq!(work.entries_read, 0);
    assert_eq!(work.links, 0);
    assert_eq!(work.files, 0);
    assert_eq!(work.bytes, 0);
}

#[test]
fn skips_marginal_and_ineligible_inputs_without_touching_sentinel() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut work = Work::default();

    // create_new would fail against this sentinel, including if the
    // writer tried to remove the variant again after compression.
    for (suffix, len) in [("png", 2048), ("txt", 1024), ("html", 1025)] {
        let body = tmp.path().join(format!("marginal.{suffix}"));
        let encoded = gzip_path(&body, suffix);
        fs::write(&encoded, b"sentinel")?;
        write_gzip(
            &body,
            suffix,
            deterministic(len).as_slice(),
            len as u64,
            &mut work,
        )?;
        assert_eq!(fs::read(encoded)?, b"sentinel");
        assert_untouched_work(&work);
    }
    Ok(())
}

#[test]
fn accepted_small_and_large_inputs_roundtrip_with_permissions_and_work() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    for (name, suffix, len) in [
        ("small.html", "html", 2048usize),
        ("boundary.txt", "txt", 65536),
        ("large.txt", "txt", 65537),
    ] {
        let data = deterministic(len);
        assert_eq!(data.len(), len);
        let body = tmp.path().join(name);
        let mut work = Work::default();
        write_gzip(&body, suffix, data.as_slice(), data.len() as u64, &mut work)?;
        let encoded = gzip_path(&body, suffix);
        let metadata = fs::metadata(&encoded)?;
        assert!(metadata.is_file());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o644);
        assert_eq!(work.directories, 0);
        assert_eq!(work.entries_read, 0);
        assert_eq!(work.links, 0);
        assert_eq!(work.files, 1);
        assert_eq!(work.bytes, metadata.len());
        assert!(metadata.len() < data.len() as u64);
        let mut decoded = Vec::new();
        GzDecoder::new(BufReader::new(fs::File::open(&encoded)?)).read_to_end(&mut decoded)?;
        assert_eq!(decoded, data);
    }
    Ok(())
}

#[test]
fn rejects_source_extent_mismatch() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let data = deterministic(2048);

    let body = tmp.path().join("changed.txt");
    for declared in [2047, 2049] {
        let mut work = Work::default();
        let err = write_gzip(&body, "txt", data.as_slice(), declared, &mut work).unwrap_err();
        assert!(err.to_string().contains("extent changed"));
        assert!(!gzip_path(&body, "txt").exists());
        assert_untouched_work(&work);
    }
    Ok(())
}

#[test]
fn rejects_existing_gzip_path_collision() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let body = tmp.path().join("collision.html");
    let encoded = gzip_path(&body, "html");
    fs::write(&encoded, b"preexisting-sentinel")?;
    let data = deterministic(2048);
    let mut work = Work::default();
    assert!(write_gzip(&body, "html", data.as_slice(), data.len() as u64, &mut work).is_err());
    assert_eq!(fs::read(&encoded)?, b"preexisting-sentinel");
    assert_untouched_work(&work);
    Ok(())
}
