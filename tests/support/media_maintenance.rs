// SPDX-License-Identifier: MPL-2.0
//! Disposable private-site storage fixture; no committed version is removed.
use super::{Application, Result};
use std::{fs, path::PathBuf};
use uuid::Uuid;

pub(super) async fn qualify(app: &Application, source: &str, independent: &str) -> Result<()> {
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let private = super::fixture_media_a();
    let media = private.join("media");
    let original = fs::read_dir(media.join("originals").join(source))?
        .next()
        .unwrap()?
        .path();
    let clean = fs::read_dir(
        media
            .join("representations")
            .join(source)
            .join("clean-image-v1"),
    )?
    .next()
    .unwrap()?
    .path();
    let original_bytes = fs::read(&original)?;
    let clean_bytes = fs::read(&clean)?;
    let independent_original = media
        .join("originals")
        .join(independent)
        .join(original.file_name().unwrap());
    let independent_clean = media
        .join("representations")
        .join(independent)
        .join("clean-image-v1")
        .join(clean.file_name().unwrap());
    let orphan_id = Uuid::new_v4().to_string();
    let orphan_original = media
        .join("originals")
        .join(&orphan_id)
        .join(original.file_name().unwrap());
    let orphan_clean = media
        .join("representations")
        .join(&orphan_id)
        .join("clean-image-v1")
        .join(clean.file_name().unwrap());
    for (from, to) in [(&original, &orphan_original), (&clean, &orphan_clean)] {
        fs::create_dir_all(to.parent().unwrap())?;
        fs::hard_link(from, to)?;
    }
    let abandoned = media.join("staging/stage-abandonedfixture");
    fs::create_dir_all(&abandoned)?;
    fs::write(abandoned.join("clean"), b"uncommitted test bytes")?;
    fs::write(
        abandoned.join(".laravel-storage-01J00000000000000000000000"),
        b"native incomplete copy",
    )?;
    let unknown = media.join("staging/stage-unrelatedfixture");
    fs::create_dir_all(&unknown)?;
    fs::write(unknown.join("operator-file"), b"not a product stage")?;
    let other = fixture
        .join("b/media/originals")
        .join(&orphan_id)
        .join(original.file_name().unwrap());
    fs::create_dir_all(other.parent().unwrap())?;
    fs::write(&other, b"independent site fixture")?;
    let future = media
        .join("representations")
        .join(&orphan_id)
        .join("future-profile")
        .join(clean.file_name().unwrap());
    fs::create_dir_all(future.parent().unwrap())?;
    fs::write(&future, b"unrecognized profile")?;
    let site = Uuid::parse_str("10000000-0000-4000-8000-000000000002")?;
    let lease = fs::File::open(private.join(".achrix-media.lock"))?;
    lease.lock_shared()?;
    let busy = app
        .scope(async || app::media::maintenance::reclaim(site).await)
        .await;
    assert!(busy.unwrap_err().to_string().contains("lease is busy"));
    drop(lease);
    assert!(abandoned.exists() && orphan_original.exists() && orphan_clean.exists());
    // A retained original with missing bytes refuses all reclamation.
    let temporarily_missing = original.with_extension("fixture-retained");
    fs::rename(&original, &temporarily_missing)?;
    let refused = app
        .scope(async || app::media::maintenance::reclaim(site).await)
        .await;
    fs::rename(&temporarily_missing, &original)?;
    assert!(refused.is_err());
    assert!(abandoned.exists() && orphan_original.exists() && orphan_clean.exists());
    let result = app
        .scope(async || app::media::maintenance::reclaim(site).await)
        .await?;
    assert_eq!(result.removed_files, 4);
    assert_eq!(result.removed_stages, 1);
    assert!(!abandoned.exists() && !orphan_original.exists() && !orphan_clean.exists());
    assert_eq!(fs::read(&original)?, original_bytes);
    assert_eq!(fs::read(&independent_original)?, original_bytes);
    assert_eq!(fs::read(&clean)?, clean_bytes);
    assert_eq!(fs::read(&independent_clean)?, clean_bytes);
    assert_eq!(fs::read(other)?, b"independent site fixture");
    assert_eq!(fs::read(future)?, b"unrecognized profile");
    assert_eq!(
        fs::read(unknown.join("operator-file"))?,
        b"not a product stage"
    );
    let retry = app
        .scope(async || app::media::maintenance::reclaim(site).await)
        .await?;
    assert_eq!(retry.removed_files, 0);
    assert_eq!(retry.removed_stages, 0);
    assert_eq!(retry.retained_files, result.retained_files);
    println!(
        "PASS: Media exclusive maintenance refuses active writer lease and missing retained bytes, reclaims only abandoned stages and unrecorded links, retains independent/shared originals, other site and unknown profiles; idempotent"
    );
    Ok(())
}
