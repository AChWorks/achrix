// SPDX-License-Identifier: MPL-2.0
//! Sparse immutable filesystem generations. Only touched hash-prefix nodes
//! are copied; untouched files share inodes where link counts permit. The caller
//! owns SQL intent/activation/reclamation and the verified public root.
use crate::digest::bytes as digest_bytes;
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use laravel::{Error, Result};
use percent_encoding::percent_decode_str;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use uuid::Uuid;

// The pointer namespace is part of the renderer/adapter format contract.
const OBJECTS: &str = "objects-v3";
const BODY_TYPES: &[&str] = &[
    "html", "xml", "txt", "css", "js", "png", "jpeg", "svg", "webp", "avif", "woff", "woff2",
    "json",
];

#[derive(Debug)]
pub enum Artifact {
    Html(Vec<u8>),
    Xml(Vec<u8>),
    Text(Vec<u8>),
    Css(Vec<u8>),
    Woff2(Vec<u8>),
    Javascript(Vec<u8>),
    ThemeAsset {
        path: PathBuf,
        kind: crate::themes::model::AssetKind,
        policy: Option<String>,
        digest: String,
        bytes: i64,
    },
    Image {
        path: PathBuf,
        format: &'static str,
        digest: String,
        bytes: i64,
    },
    Gone,
    Redirect(String),
}
impl Artifact {
    pub(crate) fn suffix(&self) -> Result<&'static str> {
        Ok(match self {
            Self::Html(_) => "html",
            Self::Xml(_) => "xml",
            Self::Text(_) => "txt",
            Self::Css(_) => "css",
            Self::Woff2(_) => "woff2",
            Self::Javascript(_) => "js",
            Self::ThemeAsset { kind, .. } => kind.suffix(),
            Self::Gone => "gone",
            Self::Redirect(_) => "redirect",
            Self::Image {
                format: format @ ("png" | "jpeg" | "svg" | "webp" | "avif"),
                ..
            } => format,
            Self::Image { .. } => {
                return Err(Error::msg("Unsupported public image representation format"));
            }
        })
    }
}

/// A verified exact route in one immutable generation. A non-body response
/// has no second artifact; SVG carries its policy alongside the body identity.
#[derive(Debug, PartialEq, Eq)]
pub enum RetainedArtifact {
    Body {
        path: PathBuf,
        suffix: &'static str,
        policy: Option<String>,
    },
    Gone,
    Redirect(String),
}

fn redirect_valid(value: &str) -> bool {
    !value.contains(['\r', '\n'])
        && (value.starts_with("http://") || value.starts_with("https://"))
        && url::Url::parse(value).is_ok_and(|url| url.host().is_some())
}
fn policy_valid(value: &str) -> bool {
    value.starts_with("default-src 'none';") && !value.contains(['\r', '\n'])
}

// Route keys never contain a line delimiter (the binding parser rejects
// control characters). The same compact record is consumed by njs, without
// copying the route key into a second file.
fn parse_record(data: &[u8]) -> Result<(&[u8], &'static str, Option<&str>)> {
    let mut parts = data.splitn(3, |byte| *byte == b'\n');
    let kind = parts.next().ok_or_else(invalid)?;
    let key = parts.next().ok_or_else(invalid)?;
    let payload = parts
        .next()
        .map(std::str::from_utf8)
        .transpose()
        .map_err(|_| invalid())?;
    if !key.starts_with(b"/") || std::str::from_utf8(key).is_err() {
        return Err(invalid());
    }
    let suffix = match kind {
        b"gone" if payload.is_none() => "gone",
        b"redirect" if payload.is_some_and(redirect_valid) => "redirect",
        b"svg" if payload.is_some_and(policy_valid) => "svg",
        _ if payload.is_none() => BODY_TYPES
            .iter()
            .copied()
            .find(|suffix| *suffix != "svg" && suffix.as_bytes() == kind)
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    Ok((key, suffix, payload))
}

fn record_bytes(change: &Change) -> Result<Vec<u8>> {
    let suffix = change.artifact.suffix()?;
    let payload = match &change.artifact {
        Artifact::Redirect(target) => Some(target.as_str()),
        Artifact::Image { format: "svg", .. } => Some(crate::media::SVG_POLICY),
        Artifact::ThemeAsset { kind, policy, .. } => {
            if (*kind == crate::themes::model::AssetKind::Svg) != policy.is_some() {
                return Err(invalid());
            }
            policy.as_deref()
        }
        _ => None,
    };
    let mut record = suffix.as_bytes().to_vec();
    record.push(b'\n');
    record.extend_from_slice(&change.key);
    if let Some(payload) = payload {
        record.push(b'\n');
        record.extend_from_slice(payload.as_bytes());
    }
    parse_record(&record)?;
    Ok(record)
}

fn gzip_type(suffix: &str) -> bool {
    matches!(
        suffix,
        "html" | "xml" | "txt" | "css" | "js" | "svg" | "json"
    )
}

fn gzip_path(body: &Path, suffix: &str) -> PathBuf {
    body.with_extension(format!("{suffix}.gz"))
}

fn artifact_name(text: &str) -> Result<(&str, &str)> {
    let (hash, suffix) = text.split_once('.').ok_or_else(invalid)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        || (suffix != "record"
            && !BODY_TYPES.contains(&suffix)
            && !suffix.strip_suffix(".gz").is_some_and(gzip_type))
    {
        return Err(invalid());
    }
    Ok((hash, suffix))
}

// Verify an optional derived encoding, never trust compressed bytes as a
// second content authority. Bound decoding by the actual identity stream
// and refuse trailing bytes or an additional member. The caller holds the
// existing publication mutation fence; reuse successful comparisons only
// for the same physical pair during this one offline graph traversal.
type VerifiedEncodings = BTreeSet<((u64, u64), (u64, u64))>;

fn verify_gzip(body: &Path, encoded: &Path, verified: &mut VerifiedEncodings) -> Result<()> {
    let mut identity = fs::File::open(body)?;
    let compressed = fs::File::open(encoded)?;
    let physical = |file: &fs::File| -> std::io::Result<(u64, u64)> {
        let meta = file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    };
    let pair = (physical(&identity)?, physical(&compressed)?);
    if verified.contains(&pair) {
        return Ok(());
    }
    let mut decoder = GzDecoder::new(BufReader::new(compressed));
    let mut decoded = [0u8; 64 * 1024];
    let mut expected = [0u8; 64 * 1024];
    loop {
        let count = decoder.read(&mut decoded)?;
        if count == 0 {
            break;
        }
        identity.read_exact(&mut expected[..count])?;
        if decoded[..count] != expected[..count] {
            return Err(Error::msg(
                "Retained publication gzip differs from identity",
            ));
        }
    }
    if identity.read(&mut expected[..1])? != 0 || !decoder.into_inner().fill_buf()?.is_empty() {
        return Err(Error::msg("Invalid retained publication gzip extent"));
    }
    verified.insert(pair);
    Ok(())
}

// Only offline graph verification walks every retained leaf. Ordinary
// identity-only records still need no full body read at this boundary.
fn verify_leaf(path: &Path, verified: &mut VerifiedEncodings) -> Result<()> {
    let mut entries = BTreeMap::<String, BTreeSet<String>>::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(invalid());
        }
        let name = entry.file_name();
        let (hash, suffix) = artifact_name(name.to_str().ok_or_else(invalid)?)?;
        entries
            .entry(hash.into())
            .or_default()
            .insert(suffix.into());
    }
    for (hash, mut suffixes) in entries {
        if !suffixes.remove("record") {
            return Err(invalid());
        }
        let data = fs::read(path.join(format!("{hash}.record")))?;
        let (key, suffix, _) = parse_record(&data)?;
        if digest_bytes(key) != hash || (BODY_TYPES.contains(&suffix) && !suffixes.remove(suffix)) {
            return Err(invalid());
        }
        if gzip_type(suffix) && suffixes.remove(&format!("{suffix}.gz")) {
            let body = path.join(format!("{hash}.{suffix}"));
            verify_gzip(&body, &gzip_path(&body, suffix), verified)?;
        }
        if !suffixes.is_empty() {
            return Err(invalid());
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct Work {
    pub directories: u64,
    pub entries_read: u64,
    pub links: u64,
    pub reused_records: u64,
    pub files: u64,
    pub bytes: u64,
}
#[derive(Debug, serde::Serialize)]
pub struct Node {
    pub id: Uuid,
    pub children: BTreeMap<String, Uuid>,
}
#[derive(Debug)]
pub struct Stage {
    pub root: Uuid,
    pub nodes: Vec<Node>,
    pub work: Work,
}
pub struct Tree {
    root: PathBuf,
}
struct Change {
    key: Vec<u8>,
    hash: String,
    artifact: Artifact,
}

fn invalid() -> Error {
    Error::msg("Invalid retained publication tree identity")
}
fn sync_directory(path: &Path) -> Result<()> {
    fs::File::open(path)?.sync_all()?;
    Ok(())
}
fn node_id(value: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(value).map_err(|_| invalid())?;
    if id.is_nil() || id.to_string() != value {
        return Err(invalid());
    }
    Ok(id)
}
fn hex_segment(value: &str) -> bool {
    value.len() == 2
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}
fn hash_route(route: &str) -> Result<(Vec<u8>, String)> {
    // No public path can start with an empty segment. Generation metadata
    // shares staging, verification, atomic selection and reclamation, but
    // cannot take ownership of any user route.
    if matches!(
        route,
        "//achrix/discovery" | "//achrix/rss" | "//achrix/404"
    ) || route
        .strip_prefix("//achrix/search/")
        .is_some_and(|s| s.len() == 2 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Ok((route.as_bytes().to_vec(), digest_bytes(route.as_bytes())));
    }
    let normalized = crate::sites::binding::normalize_path(route)?;
    // The host's normalized URI is decoded once; the generation key uses
    // those same UTF-8 bytes. Preserve the root binding's trailing slash.
    let key = if route.ends_with('/') && normalized != "/" {
        format!("{normalized}/")
    } else {
        normalized
    };
    let bytes = percent_decode_str(&key)
        .decode_utf8()
        .map_err(|_| invalid())?
        .as_bytes()
        .to_vec();
    let hash = digest_bytes(&bytes);
    Ok((bytes, hash))
}

impl Tree {
    /// The owning deployment configuration must have already verified this
    /// site's separate public root. No user-supplied path enters this layer.
    pub fn new(root: PathBuf) -> Result<Self> {
        let root = root.canonicalize()?;
        let objects = root.join(OBJECTS);
        fs::create_dir_all(&objects)?;
        if objects.canonicalize()? != objects {
            return Err(invalid());
        }
        fs::set_permissions(&objects, fs::Permissions::from_mode(0o755))?;
        sync_directory(&root)?;
        Ok(Self { root })
    }
    pub(crate) fn open(root: PathBuf) -> Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
        })
    }
    fn objects(&self) -> PathBuf {
        self.root.join(OBJECTS)
    }
    fn node(&self, id: Uuid) -> PathBuf {
        self.objects().join(id.to_string())
    }
    fn checked_node(&self, id: Uuid) -> Result<PathBuf> {
        let path = self.node(id);
        if !fs::symlink_metadata(&path)?.file_type().is_dir() || path.canonicalize()? != path {
            return Err(invalid());
        }
        Ok(path)
    }

    fn children(&self, id: Uuid) -> Result<BTreeMap<String, Uuid>> {
        let mut children = BTreeMap::new();
        for entry in fs::read_dir(self.checked_node(id)?)? {
            let entry = entry?;
            let key = entry.file_name().into_string().map_err(|_| invalid())?;
            if !hex_segment(&key) || !entry.file_type()?.is_symlink() {
                return Err(invalid());
            }
            let target = fs::read_link(entry.path())?;
            let name = target
                .strip_prefix("..")
                .map_err(|_| invalid())?
                .to_str()
                .ok_or_else(invalid)?;
            children.insert(key, node_id(name)?);
        }
        Ok(children)
    }

    // Maintenance alone walks the retained graph. The ordinary publish path
    // must not traverse unchanged descendants.
    pub(super) fn verify_reachable(
        &self,
        roots: impl IntoIterator<Item = Uuid>,
        mut logical: BTreeMap<Uuid, BTreeMap<String, Uuid>>,
    ) -> Result<BTreeMap<Uuid, u8>> {
        let mismatch = || {
            Error::msg(
                "Retained publication graph differs from filesystem; no reclamation performed",
            )
        };
        // Consume each matching SQL node once. Only visited depths survive
        // verification, including shared descendants reached by several roots.
        let depths = self.walk(roots, |id, children| {
            if logical.remove(&id).as_ref() != Some(children) {
                return Err(mismatch());
            }
            Ok(())
        })?;
        if !logical.is_empty() {
            return Err(mismatch());
        }
        Ok(depths)
    }

    #[cfg(test)]
    pub(crate) fn reachable(&self, roots: impl IntoIterator<Item = Uuid>) -> Result<()> {
        self.walk(roots, |_, _| Ok(())).map(|_| ())
    }

    fn walk(
        &self,
        roots: impl IntoIterator<Item = Uuid>,
        mut visit: impl FnMut(Uuid, &BTreeMap<String, Uuid>) -> Result<()>,
    ) -> Result<BTreeMap<Uuid, u8>> {
        let mut depths = BTreeMap::new();
        let mut verified = VerifiedEncodings::new();
        let mut pending = roots.into_iter().map(|id| (id, 0)).collect::<Vec<_>>();
        while let Some((id, depth)) = pending.pop() {
            if let Some(previous) = depths.insert(id, depth) {
                if previous != depth {
                    return Err(invalid());
                }
                continue;
            }
            let children = if depth < 2 {
                let children = self.children(id)?;
                pending.extend(children.values().map(|child| (*child, depth + 1)));
                children
            } else {
                verify_leaf(&self.checked_node(id)?, &mut verified)?;
                BTreeMap::new()
            };
            visit(id, &children)?;
        }
        Ok(depths)
    }

    pub(crate) fn owned_nodes(&self) -> Result<Vec<Uuid>> {
        let mut nodes = Vec::new();
        for entry in fs::read_dir(self.objects())? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                return Err(invalid());
            }
            nodes.push(node_id(entry.file_name().to_str().ok_or_else(invalid)?)?);
        }
        Ok(nodes)
    }

    // Host-local stop signal. The selected generation and every immutable
    // node stay untouched, including when the site has never been published.
    fn disabled(&self) -> Result<bool> {
        match fs::symlink_metadata(self.root.join(".achrix-disabled")) {
            Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn check_availability(&self, enabled: bool, pending: Option<bool>) -> Result<()> {
        if self.disabled()? == enabled && pending.is_none() {
            return Err(laravel::abort_with(409, "site_delivery_changed"));
        }
        Ok(())
    }

    /// Called with the exclusive site lease and a committed Control intent.
    /// Repeat the durability barrier even if retry observes the desired state.
    pub(crate) fn set_enabled(&self, enabled: bool) -> Result<()> {
        let marker = self.root.join(".achrix-disabled");
        if enabled {
            if self.disabled()? {
                fs::remove_file(marker)?;
            }
        } else if !self.disabled()? {
            fs::File::create_new(marker)?.sync_all()?;
        } else {
            fs::File::open(marker)?.sync_all()?;
        }
        sync_directory(&self.root)
    }

    pub fn active(&self) -> Result<Option<Uuid>> {
        let path = self.root.join("current");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&path)?;
                let name = target
                    .strip_prefix(OBJECTS)
                    .map_err(|_| invalid())?
                    .to_str()
                    .ok_or_else(invalid)?;
                let id = node_id(name)?;
                self.checked_node(id)?;
                Ok(Some(id))
            }
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn stage(&self, base: Option<Uuid>, changes: BTreeMap<String, Artifact>) -> Result<Stage> {
        if let Some(base) = base {
            self.checked_node(base)?;
        }
        let mut normalized = BTreeMap::new();
        for (route, artifact) in changes {
            let (key, hash) = hash_route(&route)?;
            if normalized
                .insert(
                    hash.clone(),
                    Change {
                        key,
                        hash,
                        artifact,
                    },
                )
                .is_some()
            {
                return Err(Error::msg("Conflicting publication route key"));
            }
        }
        let mut nodes = Vec::new();
        let mut work = Work::default();
        let changes = normalized.values().collect::<Vec<_>>();
        let result = self.replace(base, &changes, 0, &mut nodes, &mut work);
        match result {
            Ok(root) => {
                sync_directory(&self.objects())?;
                Ok(Stage { root, nodes, work })
            }
            Err(error) => {
                // Only new nodes in this failed stage belong to this call.
                // An interruption may still leave unrecorded nodes for safe
                // host maintenance; never guess at active/other stage nodes.
                for node in nodes.iter().rev() {
                    let _ = self.unlink_node(node.id);
                }
                let _ = sync_directory(&self.objects());
                Err(error)
            }
        }
    }

    fn replace(
        &self,
        old: Option<Uuid>,
        changes: &[&Change],
        depth: usize,
        nodes: &mut Vec<Node>,
        work: &mut Work,
    ) -> Result<Uuid> {
        if let Some(old) = old
            && changes.is_empty()
        {
            return Ok(old);
        }
        let id = Uuid::new_v4();
        let path = self.node(id);
        fs::create_dir(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        work.directories += 1;
        let node_index = nodes.len();
        nodes.push(Node {
            id,
            children: BTreeMap::new(),
        });
        if depth == 2 {
            let affected = changes
                .iter()
                .map(|c| c.hash.as_str())
                .collect::<BTreeSet<_>>();
            if let Some(old) = old {
                let old = self.checked_node(old)?;
                for entry in fs::read_dir(&old)? {
                    let entry = entry?;
                    work.entries_read += 1;
                    let name = entry.file_name();
                    let text = name.to_str().ok_or_else(invalid)?;
                    let (hash, _) = artifact_name(text)?;
                    if !entry.file_type()?.is_file() {
                        return Err(invalid());
                    }
                    if !affected.contains(hash) {
                        let source = entry.path();
                        let dest = path.join(name);
                        if link_public(&source, &dest)? {
                            work.links += 1;
                        } else {
                            copy_saturated(&source, &dest, work)?;
                        }
                    }
                }
            }
            for change in changes {
                let name = format!("{}.record", change.hash);
                let record = record_bytes(change)?;
                let destination = path.join(&name);
                let reused = if let Some(old) = old {
                    reuse_record(
                        &self.node(old).join(name),
                        &destination,
                        &change.key,
                        &record,
                    )?
                } else {
                    false
                };
                if reused {
                    work.links += 1;
                    work.reused_records += 1;
                } else {
                    write_bytes(&destination, &record, work)?;
                }
                let suffix = change.artifact.suffix()?;
                let dest = path.join(format!("{}.{suffix}", change.hash));
                match &change.artifact {
                    Artifact::Html(v)
                    | Artifact::Xml(v)
                    | Artifact::Text(v)
                    | Artifact::Css(v)
                    | Artifact::Woff2(v)
                    | Artifact::Javascript(v) => {
                        write_bytes(&dest, v, work)?;
                        write_gzip(&dest, suffix, v.as_slice(), v.len() as u64, work)?;
                    }
                    Artifact::Gone | Artifact::Redirect(_) => {}
                    Artifact::Image {
                        path: source,
                        digest,
                        bytes,
                        ..
                    }
                    | Artifact::ThemeAsset {
                        path: source,
                        digest,
                        bytes,
                        ..
                    } => {
                        copy_verified_file(source, &dest, digest, *bytes, work)?;
                        // Compress the verified public copy, not a second
                        // potentially different read of private source bytes.
                        if gzip_type(suffix) && *bytes > GZIP_MIN_SAVINGS as i64 {
                            write_gzip(&dest, suffix, fs::File::open(&dest)?, *bytes as u64, work)?;
                        }
                    }
                }
            }
        } else {
            let mut children = BTreeMap::new();
            if let Some(old) = old {
                children = self.children(old)?;
                work.entries_read += children.len() as u64;
            }
            let mut groups: BTreeMap<String, Vec<&Change>> = BTreeMap::new();
            for change in changes {
                let key = change.hash[depth * 2..depth * 2 + 2].to_owned();
                groups.entry(key).or_default().push(change);
            }
            for (key, group) in groups {
                let child =
                    self.replace(children.get(&key).copied(), &group, depth + 1, nodes, work)?;
                children.insert(key, child);
            }
            for (key, child) in &children {
                symlink(PathBuf::from("..").join(child.to_string()), path.join(key))?;
                work.links += 1;
            }
            nodes[node_index].children = children;
        }
        sync_directory(&path)?;
        Ok(id)
    }

    /// Called inside the serialized, prepared owning publication operation.
    /// The pointer effect is durable independently of the SQL acknowledgement.
    pub fn activate(&self, expected: Option<Uuid>, root: Uuid) -> Result<()> {
        if self.active()? != expected {
            return Err(laravel::abort_with(409, "publication_active_changed"));
        }
        self.checked_node(root)?;
        let temporary = self.root.join(format!(".next-{}", Uuid::new_v4()));
        symlink(PathBuf::from(OBJECTS).join(root.to_string()), &temporary)?;
        if let Err(error) = fs::rename(&temporary, self.root.join("current")) {
            let _ = fs::remove_file(&temporary);
            return Err(error.into());
        }
        sync_directory(&self.root)
    }

    /// Reconciliation after an uncertain activation must verify and sync the
    /// actual selected pointer, never treat a lost acknowledgement as rollback.
    pub fn confirm_active(&self, root: Uuid) -> Result<()> {
        if self.active()? != Some(root) {
            return Err(laravel::abort_with(409, "publication_active_changed"));
        }
        sync_directory(&self.root)
    }

    /// Only called for nodes with no remaining owning references after
    /// serving readers have been quiesced. Never follows subtree symlinks.
    pub(crate) fn remove_nodes(&self, ids: impl IntoIterator<Item = Uuid>) -> Result<usize> {
        let mut removed = 0;
        let result = ids.into_iter().try_for_each(|id| {
            self.unlink_node(id)?;
            removed += 1;
            Ok::<_, Error>(())
        });
        // A crash before this barrier leaves only unreferenced nodes for
        // the next offline sweep. Flush prior removals even on partial error.
        if removed > 0 {
            sync_directory(&self.objects())?;
        }
        result?;
        Ok(removed)
    }

    fn unlink_node(&self, id: Uuid) -> Result<()> {
        let path = self.node(id);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                for entry in fs::read_dir(&path)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        return Err(invalid());
                    }
                    fs::remove_file(entry.path())?;
                }
                fs::remove_dir(&path)?;
                Ok(())
            }
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn retained_artifact(&self, root: Uuid, route: &str) -> Result<RetainedArtifact> {
        let (key, hash) = hash_route(route)?;
        let path = self.checked_node(root)?.join(&hash[..2]).join(&hash[2..4]);
        let data = fs::read(path.join(format!("{hash}.record")))?;
        let (retained, suffix, payload) = parse_record(&data)?;
        if retained != key {
            return Err(invalid());
        }
        Ok(match suffix {
            "gone" => RetainedArtifact::Gone,
            "redirect" => RetainedArtifact::Redirect(payload.ok_or_else(invalid)?.into()),
            _ => RetainedArtifact::Body {
                path: path.join(format!("{hash}.{suffix}")),
                suffix,
                policy: payload.map(str::to_owned),
            },
        })
    }

    pub fn artifact_path(&self, root: Uuid, route: &str, suffix: &str) -> Result<PathBuf> {
        match self.retained_artifact(root, route)? {
            RetainedArtifact::Body {
                path,
                suffix: retained,
                ..
            } if retained == suffix => Ok(path),
            _ => Err(invalid()),
        }
    }
}

// The immutable record contains the exact route, type and optional policy
// or redirect, independent of its body. Never infer equality from its hash.
fn reuse_record(source: &Path, dest: &Path, key: &[u8], record: &[u8]) -> Result<bool> {
    let prior = match fs::read(source) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if parse_record(&prior)?.0 != key {
        return Err(Error::msg("Publication route digest collision"));
    }
    if prior != record {
        return Ok(false);
    }
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.is_file() || metadata.mode() & 0o7777 != 0o644 {
        return Ok(false);
    }
    link_public(source, dest)
}

// Only link-count exhaustion permits materializing an independent public file.
fn link_public(source: &Path, dest: &Path) -> Result<bool> {
    match fs::hard_link(source, dest) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::TooManyLinks => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Unchanged neighbors in a touched leaf may be large. Stream the immutable
// public file into the new stage and sync it before publishing its directory.
fn copy_saturated(source: &Path, dest: &Path, work: &mut Work) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.is_file() || metadata.mode() & 0o7777 != 0o644 {
        return Err(invalid());
    }
    let mut input = fs::File::open(source)?;
    let mut output = fs::File::create_new(dest)?;
    let bytes = io::copy(&mut input, &mut output)?;
    if bytes != metadata.len() {
        return Err(invalid());
    }
    finish_public_file(output, bytes, work)
}

fn finish_public_file(file: fs::File, bytes: u64, work: &mut Work) -> Result<()> {
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    file.sync_all()?;
    work.files += 1;
    work.bytes += bytes;
    Ok(())
}

fn write_bytes(path: &Path, data: &[u8], work: &mut Work) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(data)?;
    finish_public_file(file, data.len() as u64, work)
}
// This is a codec selection heuristic, not a request/content size limit.
// Avoid adding an inode and fsync for marginal savings or duplicating a
// nearly full-sized representation. The identity file is always retained.
const GZIP_MIN_SAVINGS: u64 = 1024;

fn write_gzip(
    body: &Path,
    suffix: &str,
    input: impl Read,
    bytes: u64,
    work: &mut Work,
) -> Result<()> {
    if !gzip_type(suffix) || bytes <= GZIP_MIN_SAVINGS {
        return Ok(());
    }
    let path = gzip_path(body, suffix);
    let create_output = || {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
    };
    // Avoid creating and unlinking marginal small variants. Larger bodies
    // still stream directly to disk, independent of their total size.
    let mut file = if bytes <= 64 * 1024 {
        None
    } else {
        Some(create_output()?)
    };
    let mut buffered = Vec::new();
    let output: &mut dyn Write = match file.as_mut() {
        Some(file) => file,
        None => &mut buffered,
    };
    let mut encoder = GzEncoder::new(output, Compression::new(3));
    // One extra byte detects growth without buffering an unbounded source.
    if io::copy(&mut input.take(bytes.saturating_add(1)), &mut encoder)? != bytes {
        return Err(Error::msg("Publication gzip source extent changed"));
    }
    encoder.finish()?;
    let compressed = match &file {
        Some(file) => file.metadata()?.len(),
        None => buffered.len() as u64,
    };
    if bytes.saturating_sub(compressed) < GZIP_MIN_SAVINGS.max(bytes.div_ceil(4)) {
        if let Some(file) = file {
            drop(file);
            fs::remove_file(path)?;
        }
        return Ok(());
    }
    let file = match file {
        Some(file) => file,
        None => {
            let mut file = create_output()?;
            file.write_all(&buffered)?;
            file
        }
    };
    finish_public_file(file, compressed, work)
}

fn copy_verified_file(
    source: &Path,
    destination: &Path,
    digest: &str,
    bytes: i64,
    work: &mut Work,
) -> Result<()> {
    // Never hardlink from private storage. Public files are independent
    // verified copies with the serving tree's public permissions.
    let input = fs::File::open(source)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let (actual, count) = crate::digest::copy(input, &mut output)?;
    if actual != digest || count != bytes {
        return Err(Error::msg("Publication source file digest mismatch"));
    }
    finish_public_file(output, count as u64, work)
}

#[cfg(test)]
mod gzip_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    #[test]
    fn verification_requires_exact_reachable_nodes_and_edges() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let stage = tree.stage(None, BTreeMap::from([("/gone".into(), Artifact::Gone)]))?;
        let root = stage.root;
        let mut logical: BTreeMap<_, _> = stage
            .nodes
            .into_iter()
            .map(|n| (n.id, n.children))
            .collect();
        let visited = tree.verify_reachable([root, root], logical.clone())?;
        assert!(visited.keys().eq(logical.keys()));
        let extra = Uuid::new_v4();
        logical.insert(extra, BTreeMap::new());
        assert!(tree.verify_reachable([root], logical.clone()).is_err());
        logical.remove(&extra);
        let child = *logical[&root].values().next().unwrap();
        let edges = logical.remove(&child).unwrap();
        assert!(tree.verify_reachable([root], logical.clone()).is_err());
        logical.insert(child, edges);
        *logical.get_mut(&root).unwrap().values_mut().next().unwrap() = extra;
        assert!(tree.verify_reachable([root], logical).is_err());
        Ok(())
    }

    #[test]
    fn compact_record_and_verified_leaf() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let svg = tmp.path().join("private.svg");
        let bytes = b"<svg/>";
        fs::write(&svg, bytes)?;
        let policy = "default-src 'none'; img-src https://example.test;";
        let stage = tree.stage(
            None,
            BTreeMap::from([
                ("/gone".into(), Artifact::Gone),
                (
                    "/redirect".into(),
                    Artifact::Redirect("https://example.test/".into()),
                ),
                ("/فارسی/".into(), Artifact::Html(b"exact".to_vec())),
                (
                    "/icon.svg".into(),
                    Artifact::ThemeAsset {
                        path: svg,
                        kind: crate::themes::model::AssetKind::Svg,
                        policy: Some(policy.into()),
                        digest: digest_bytes(bytes),
                        bytes: bytes.len() as i64,
                    },
                ),
            ]),
        )?;
        // Two non-body responses require only one file each; ordinary and
        // SVG bodies require exactly one record and one representation.
        assert_eq!(stage.work.files, 6);
        assert!(tree.reachable([stage.root]).is_ok());
        let body = tree.artifact_path(stage.root, "/فارسی/", "html")?;
        assert_eq!(fs::read(&body)?, b"exact");
        assert!(tree.artifact_path(stage.root, "/فارسی", "html").is_err());
        let record = body.with_extension("record");
        assert_eq!(fs::read_to_string(&record)?, "html\n/فارسی/");
        let original = tree.retained_artifact(stage.root, "/icon.svg")?;
        assert!(
            matches!(original, RetainedArtifact::Body { suffix: "svg", policy: Some(ref v), .. } if v == policy)
        );
        // No obsolete marker or sidecar may be carried into a current leaf.
        let obsolete = body.with_extension("gone");
        fs::write(&obsolete, [])?;
        assert!(tree.reachable([stage.root]).is_err());
        fs::remove_file(obsolete)?;
        fs::write(&record, b"html\n/different")?;
        assert!(tree.retained_artifact(stage.root, "/فارسی/").is_err());
        assert!(tree.reachable([stage.root]).is_err());
        fs::write(&record, "html\n/فارسی/")?;
        fs::remove_file(body)?;
        assert!(tree.reachable([stage.root]).is_err());
        Ok(())
    }

    #[test]
    fn saturated_public_copy_is_independent_and_exclusive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("body");
        let dest = tmp.path().join("copy");
        let mut work = Work::default();
        write_bytes(&src, b"public", &mut Work::default())?;
        copy_saturated(&src, &dest, &mut work)?;
        assert_ne!(fs::metadata(&src)?.ino(), fs::metadata(&dest)?.ino());
        assert_eq!(fs::metadata(&dest)?.mode() & 0o7777, 0o644);
        assert!(copy_saturated(&src, &dest, &mut work).is_err());
        let alias = tmp.path().join("alias");
        symlink(&src, &alias)?;
        assert!(copy_saturated(&alias, &tmp.path().join("bad"), &mut work).is_err());
        fs::remove_file(src)?;
        assert_eq!(fs::read(dest)?, b"public");
        assert_eq!((work.files, work.bytes, work.links), (1, 6, 0));
        Ok(())
    }

    #[test]
    fn record_reuse_requires_exact_payload_and_survives_retirement() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let changes = |url: &str| {
            BTreeMap::from([
                ("/page".into(), Artifact::Html(b"body".to_vec())),
                ("/alias".into(), Artifact::Redirect(url.into())),
            ])
        };
        let first = tree.stage(None, changes("https://example.org/a"))?;
        let next = tree.stage(Some(first.root), changes("https://example.org/b"))?;
        assert_eq!(next.work.reused_records, 1);
        assert_eq!(
            tree.retained_artifact(first.root, "/alias")?,
            RetainedArtifact::Redirect("https://example.org/a".into())
        );
        assert_eq!(
            tree.retained_artifact(next.root, "/alias")?,
            RetainedArtifact::Redirect("https://example.org/b".into())
        );
        let retired = first.nodes.iter().map(|node| node.id).collect::<Vec<_>>();
        assert_eq!(tree.remove_nodes(retired.iter().copied())?, retired.len());
        tree.reachable([next.root])?;
        assert_eq!(
            fs::read(tree.artifact_path(next.root, "/page", "html")?)?,
            b"body"
        );
        Ok(())
    }

    #[test]
    fn optional_gzip_is_exact_incremental_and_verified() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let original = "<article>متن فارسی and English</article>"
            .repeat(512)
            .into_bytes();
        let changed = "<article>changed publication</article>"
            .repeat(512)
            .into_bytes();
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\">".to_owned()
            + &"<text>public</text>".repeat(512)
            + "</svg>";
        let source = tmp.path().join("source.svg");
        fs::write(&source, &svg)?;
        let first = tree.stage(
            None,
            BTreeMap::from([
                ("/article".into(), Artifact::Html(original.clone())),
                ("/small".into(), Artifact::Text(b"short".to_vec())),
                (
                    "/icon.svg".into(),
                    Artifact::ThemeAsset {
                        path: source.clone(),
                        kind: crate::themes::model::AssetKind::Svg,
                        policy: Some("default-src 'none';".into()),
                        digest: digest_bytes(svg.as_bytes()),
                        bytes: svg.len() as i64,
                    },
                ),
                (
                    "/image.png".into(),
                    Artifact::Image {
                        path: source,
                        format: "png",
                        digest: digest_bytes(svg.as_bytes()),
                        bytes: svg.len() as i64,
                    },
                ),
            ]),
        )?;
        tree.activate(None, first.root)?;
        let first_body = tree.artifact_path(first.root, "/article", "html")?;
        let first_gzip = gzip_path(&first_body, "html");
        let saved = fs::read(&first_gzip)?;
        assert!(saved.len() < original.len());
        let mut decoded = Vec::new();
        GzDecoder::new(saved.as_slice()).read_to_end(&mut decoded)?;
        assert_eq!(decoded, original);
        let svg_body = tree.artifact_path(first.root, "/icon.svg", "svg")?;
        let svg_gzip = gzip_path(&svg_body, "svg");
        assert!(svg_gzip.is_file());
        assert!(!gzip_path(&tree.artifact_path(first.root, "/small", "txt")?, "txt").exists());
        let png_body = tree.artifact_path(first.root, "/image.png", "png")?;
        assert!(!gzip_path(&png_body, "png").exists());
        assert_eq!(first.work.files, 10);
        assert!(tree.reachable([first.root]).is_ok());

        let second = tree.stage(
            Some(first.root),
            BTreeMap::from([("/article".into(), Artifact::Html(changed.clone()))]),
        )?;
        let second_body = tree.artifact_path(second.root, "/article", "html")?;
        assert_eq!(second.work.reused_records, 1);
        assert_eq!(second.work.files, 2);
        assert_eq!(
            fs::metadata(first_body.with_extension("record"))?.ino(),
            fs::metadata(second_body.with_extension("record"))?.ino()
        );
        let second_gzip = gzip_path(&second_body, "html");
        assert_ne!(
            fs::metadata(&first_gzip)?.ino(),
            fs::metadata(&second_gzip)?.ino()
        );
        let mut decoded = Vec::new();
        GzDecoder::new(BufReader::new(fs::File::open(&second_gzip)?)).read_to_end(&mut decoded)?;
        assert_eq!(decoded, changed);
        assert_eq!(fs::read(&first_gzip)?, saved);
        assert_eq!(
            fs::metadata(&svg_gzip)?.ino(),
            fs::metadata(gzip_path(
                &tree.artifact_path(second.root, "/icon.svg", "svg")?,
                "svg"
            ))?
            .ino()
        );
        assert!(tree.reachable([first.root, second.root]).is_ok());
        tree.activate(Some(first.root), second.root)?;
        let third = tree.stage(
            Some(second.root),
            BTreeMap::from([("/article".into(), Artifact::Gone)]),
        )?;
        assert_eq!(
            tree.retained_artifact(third.root, "/article")?,
            RetainedArtifact::Gone
        );
        let (key, hash) = hash_route("/article")?;
        assert_eq!(key, b"/article");
        let third_leaf = tree
            .checked_node(third.root)?
            .join(&hash[..2])
            .join(&hash[2..4]);
        assert!(!third_leaf.join(format!("{hash}.html.gz")).exists());

        // A gzip member is optional but must decode to the exact identity
        // whenever present. Reject changed, truncated, multi-member and
        // trailing data, even when a hard-linked gzip was already verified
        // against a different identity in this traversal.
        let good = fs::read(&second_gzip)?;
        for bad in [
            saved.clone(),
            good[..good.len() - 2].to_vec(),
            [good.clone(), b"extra".to_vec()].concat(),
            [good.clone(), good.clone()].concat(),
        ] {
            fs::write(&second_gzip, bad)?;
            assert!(tree.reachable([first.root, second.root]).is_err());
        }
        fs::write(&second_gzip, &good)?;
        fs::remove_file(&second_gzip)?;
        assert!(tree.reachable([second.root]).is_ok());
        fs::hard_link(&first_gzip, &second_gzip)?;
        assert!(tree.reachable([first.root, second.root]).is_err());
        fs::remove_file(&second_gzip)?;
        fs::write(&second_gzip, &good)?;
        let forbidden = gzip_path(&png_body, "png");
        fs::write(&forbidden, &good)?;
        assert!(tree.reachable([first.root]).is_err());
        fs::remove_file(forbidden)?;
        fs::remove_file(second_body)?;
        assert!(tree.reachable([second.root]).is_err());
        Ok(())
    }

    #[test]
    fn rejects_malformed_and_incompatible_records() -> Result<()> {
        for record in [
            b"html".as_slice(),
            b"html\n/a\nextra",
            b"gone\n/a\nextra",
            b"redirect\n/a",
            b"redirect\n/a\nhttps://example.test/\nInjected",
            b"svg\n/a",
            b"svg\n/a\ndefault-src *;",
            b"unknown\n/a",
        ] {
            assert!(parse_record(record).is_err(), "{record:?}");
        }
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let old = PathBuf::from("objects-v2").join(Uuid::new_v4().to_string());
        fs::create_dir_all(tmp.path().join(&old))?;
        symlink(&old, tmp.path().join("current"))?;
        assert!(tree.active().is_err());
        assert!(tree.activate(None, Uuid::new_v4()).is_err());
        assert_eq!(fs::read_link(tmp.path().join("current"))?, old);
        assert!(tmp.path().join(old).is_dir());
        Ok(())
    }

    #[test]
    fn retained_tree_and_incremental_activation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::new(tmp.path().into())?;
        let mut initial = BTreeMap::new();
        for i in 0..1000 {
            initial.insert(
                format!("/post/{i}"),
                Artifact::Html(format!("original {i}").into_bytes()),
            );
        }
        initial.insert("/فارسی/نمونه".into(), Artifact::Html(b"persian".to_vec()));
        let first = tree.stage(None, initial)?;
        tree.activate(None, first.root)?;
        let unchanged = tree.artifact_path(first.root, "/post/999", "html")?;
        let second = tree.stage(
            Some(first.root),
            BTreeMap::from([
                ("/post/0".into(), Artifact::Html(b"changed".to_vec())),
                ("/post/1".into(), Artifact::Gone),
                (
                    "/old".into(),
                    Artifact::Redirect("https://example.test/post/0".into()),
                ),
            ]),
        )?;
        let reused = tree.artifact_path(second.root, "/post/999", "html")?;
        assert_eq!(fs::metadata(unchanged)?.ino(), fs::metadata(reused)?.ino());
        assert_eq!(tree.active()?, Some(first.root));
        assert_eq!(
            fs::read(tree.artifact_path(first.root, "/post/0", "html")?)?,
            b"original 0"
        );
        assert!(tree.activate(None, second.root).is_err());
        tree.activate(Some(first.root), second.root)?;
        tree.confirm_active(second.root)?;
        assert_eq!(
            fs::read(tree.artifact_path(second.root, "/post/0", "html")?)?,
            b"changed"
        );
        assert_eq!(
            tree.retained_artifact(second.root, "/post/1")?,
            RetainedArtifact::Gone
        );
        assert_eq!(
            tree.retained_artifact(second.root, "/old")?,
            RetainedArtifact::Redirect("https://example.test/post/0".into())
        );
        assert!(tree.artifact_path(second.root, "/post/1", "html").is_err());
        assert!(second.work.directories < first.work.directories);
        assert!(second.work.entries_read < 1000);
        assert_eq!(
            fs::read(tree.artifact_path(second.root, "/فارسی/نمونه", "html")?)?,
            b"persian"
        );
        Ok(())
    }
}
