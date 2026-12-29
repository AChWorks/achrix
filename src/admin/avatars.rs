// SPDX-License-Identifier: MPL-2.0
use super::{Principal, Request, Response, Result, Scope};
use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::http::{IntoResponse, Json};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};

#[laravel::input]
#[validate(anyone)]
struct Selection {
    owner: String,
    value: String,
}

pub(super) fn owner(scope: Scope, id: &str) -> String {
    format!("{}:{id}", scope.key())
}
pub(super) struct Pictures {
    scope: Scope,
    dir: PathBuf,
}

impl Pictures {
    pub(super) fn open(scope: Scope) -> Result<Self> {
        let config = laravel::config();
        let dir = match scope {
            Scope::Control => config.app.base_path.join("storage/avatars/control"),
            Scope::Site(site) => {
                let topology = config.section::<crate::config::topology::Topology>();
                crate::sites::private_root::verify(topology, site)?;
                topology
                    .private_root(site, &config.app.public_path(""))?
                    .join("avatars")
            }
        };
        check_entry(&dir, fs::Metadata::is_dir)?;
        Ok(Self { scope, dir })
    }

    pub(super) fn read(&self, id: &str) -> Result<String> {
        let id = id.parse::<i64>().map_err(|_| laravel::abort(500))?;
        let path = self.dir.join(id.to_string());
        if check_entry(&path, fs::Metadata::is_file)? {
            return Ok(fs::read_to_string(path)?);
        }
        use sha2::{Digest, Sha256};
        let seed = Sha256::digest(owner(self.scope, &id.to_string()));
        Ok((u16::from_be_bytes([seed[0], seed[1]]) % 24).to_string())
    }

    fn write(&self, id: i64, value: &str) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        check_entry(&self.dir, fs::Metadata::is_dir)?;
        let target = self.dir.join(id.to_string());
        check_entry(&target, fs::Metadata::is_file)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(value.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(target).map_err(|e| e.error)?;
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

// A restored link must never redirect an account lookup or write.
fn check_entry(path: &std::path::Path, valid: fn(&fs::Metadata) -> bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if valid(&meta) => Ok(true),
        Ok(_) => Err(laravel::Error::msg("Invalid account picture storage entry")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Accept only a preset or a fixed RGB raster. Never persist client markup,
// original file metadata or an arbitrary image URL.
fn normalize(value: String) -> Result<String> {
    if let Ok(index) = value.parse::<u8>()
        && index < 24
    {
        return Ok(index.to_string());
    }
    if value.len() != 128 * 128 * 4 {
        return Err(laravel::abort(422));
    }
    let rgb = STANDARD.decode(value).map_err(|_| laravel::abort(422))?;
    if rgb.len() != 128 * 128 * 3 {
        return Err(laravel::abort(422));
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode(&rgb, 128, 128, image::ExtendedColorType::Rgb8)
        .map_err(|_| laravel::abort(422))?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}
pub(super) async fn save(actor: &Principal, request: Request) -> Result<Response> {
    let input: Selection = request.validate().await?;
    let value = update(actor, input.owner, input.value).await?;
    Ok(Json(serde_json::json!({"value":value}))
        .into_response()
        .with_header("cache-control", "private, no-store"))
}
pub(super) async fn update(actor: &Principal, expected: String, raw: String) -> Result<String> {
    let id = actor.account_id();
    if expected != owner(actor.scope(), &id.to_string()) {
        return Err(laravel::abort(409));
    }
    let value = normalize(raw)?;
    let _lease = match actor.scope() {
        Scope::Site(site) => Some(crate::lifecycle::site_operation_lease(site).await?),
        Scope::Control => None,
    };
    crate::accounts::oauth::owner_permission(actor, crate::accounts::SiteCapability::ManageProfile)
        .await?;
    Pictures::open(actor.scope())?.write(id, &value)?;
    Ok(value)
}
