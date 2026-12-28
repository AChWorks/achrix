// SPDX-License-Identifier: MPL-2.0
use super::{Principal, Request, Response, Result, Scope};
use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::http::{IntoResponse, Json};
use std::{io::Write, path::PathBuf};

#[laravel::input]
#[validate(anyone)]
struct Selection {
    owner: String,
    value: String,
}

pub(super) fn owner(scope: Scope, id: &str) -> String {
    format!("{}:{id}", scope.key())
}
fn path(scope: Scope, id: i64) -> PathBuf {
    laravel::config()
        .app
        .base_path
        .join("storage/avatars")
        .join(scope.key())
        .join(id.to_string())
}
pub(super) fn read(scope: Scope, id: &str) -> Result<String> {
    let id = id.parse::<i64>().map_err(|_| laravel::abort(500))?;
    match std::fs::read_to_string(path(scope, id)) {
        Ok(value) => Ok(value),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use sha2::{Digest, Sha256};
            let seed = Sha256::digest(owner(scope, &id.to_string()));
            Ok((u16::from_be_bytes([seed[0], seed[1]]) % 24).to_string())
        }
        Err(_) => Err(laravel::abort(500)),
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
    let id = actor.account_id();
    if input.owner != owner(actor.scope(), &id.to_string()) {
        return Err(laravel::abort(409));
    }
    let value = normalize(input.value)?;
    let target = path(actor.scope(), id);
    let dir = target.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|_| laravel::abort(500))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| laravel::abort(500))?;
    tmp.write_all(value.as_bytes())
        .map_err(|_| laravel::abort(500))?;
    tmp.persist(target).map_err(|_| laravel::abort(500))?;
    Ok(Json(serde_json::json!({"value":value}))
        .into_response()
        .with_header("cache-control", "private, no-store"))
}
