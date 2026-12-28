// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::publication::tree::{Artifact, Tree};

// Multiple independent retained keys for the same immutable bytes.
fn fixture(root: &Path, count: usize, bytes: usize) -> Result<Vec<Retained>> {
    let content = vec![7; bytes];
    let digest = crate::digest::bytes(&content);
    let original = root.join("source");
    fs::write(&original, content)?;
    (0..count)
        .map(|_| {
            let row = Retained {
                source_id: Uuid::new_v4().to_string(),
                format: "png".into(),
                digest: digest.clone(),
                profile: None,
                byte_count: bytes as i64,
            };
            let path = root.join(retained_key(&row)?.unwrap());
            fs::create_dir_all(path.parent().unwrap())?;
            fs::hard_link(&original, path)?;
            Ok(row)
        })
        .collect()
}

#[test]
fn retained_aliases_keep_independent_checks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut rows = fixture(root, 3, 123)?;
    verify_entries(root, &rows)?;
    rows[1].byte_count += 1;
    assert!(verify_entries(root, &rows).is_err());
    rows[1].byte_count -= 1;
    let path = root.join(retained_key(&rows[1])?.unwrap());
    fs::remove_file(&path)?;
    assert!(verify_entries(root, &rows).is_err());
    fs::write(&path, [8; 123])?;
    assert!(verify_entries(root, &rows).is_err());
    fs::remove_file(&path)?;
    std::os::unix::fs::symlink(root.join("source"), &path)?;
    assert!(verify_entries(root, &rows).is_err());
    Ok(())
}

#[laravel::test]
#[ignore = "focused mixed CPU, filesystem and background verification probe"]
async fn mixed_work_cost() -> Result<()> {
    let app = laravel::Application::configure().create();
    app.scope(async || {
        let background = tempfile::tempdir()?;
        let rows = fixture(background.path(), 16, 1024 * 1024)?;
        let image = tempfile::tempdir()?;
        let source = image.path().join("source.jpg");
        image::RgbImage::from_pixel(768, 768, image::Rgb([12, 60, 90]))
            .save(&source)
            .unwrap();
        let verify = task::spawn_blocking(move || verify_entries(background.path(), &rows));
        let publish = task::spawn(async {
            crate::execution::acquire(Uuid::from_u128(2), "publication")
                .await
                .run(|| -> Result<()> {
                    let tmp = tempfile::tempdir()?;
                    let tree = Tree::new(tmp.path().into())?;
                    let changes = (0..128)
                        .map(|n| (format!("/post/{n}"), Artifact::Html(vec![42; 2048])))
                        .collect();
                    let stage = tree.stage(None, changes)?;
                    tree.reachable([stage.root])?;
                    Ok(())
                })
                .await?
        });
        let mut jobs = Vec::new();
        for i in 0..3 {
            let source = source.clone();
            let output = image.path().join(format!("{i}.jpg"));
            jobs.push(task::spawn(async move {
                crate::execution::acquire(Uuid::from_u128(3 + i), "media")
                    .await
                    .run(move || {
                        let info =
                            crate::media::codec::clean(&source, &output, Format::Jpeg).unwrap();
                        assert_eq!((info.width, info.height), (768, 768));
                    })
                    .await
            }));
        }
        for job in jobs {
            job.await??;
        }
        publish.await??;
        verify.await??;
        Ok::<(), Error>(())
    })
    .await
}
