// SPDX-License-Identifier: MPL-2.0
//! Sparse immutable filesystem generations. Only touched hash-prefix nodes
//! are copied; untouched subtrees and files retain their identity. The caller
//! owns SQL intent/activation/reclamation and the verified public root.
use crate::digest::bytes as digest_bytes;
use laravel::{Error, Result};
use percent_encoding::percent_decode_str;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use uuid::Uuid;

// The pointer namespace is part of the renderer/adapter format contract.
const OBJECTS: &str = "objects-v2";
const BODY_TYPES: &[&str] = &[
    "html", "xml", "txt", "css", "js", "png", "jpeg", "svg", "webp", "woff", "woff2", "json",
];

#[derive(Debug)]
pub enum Artifact {
    Html(Vec<u8>),
    Xml(Vec<u8>),
    Text(Vec<u8>),
    Css(Vec<u8>),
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
            Self::Javascript(_) => "js",
            Self::ThemeAsset { kind, .. } => kind.suffix(),
            Self::Gone => "gone",
            Self::Redirect(_) => "redirect",
            Self::Image { format: "png", .. } => "png",
            Self::Image { format: "jpeg", .. } => "jpeg",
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

fn artifact_name(text: &str) -> Result<(&str, &str)> {
    let (hash, suffix) = text.split_once('.').ok_or_else(invalid)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        || (suffix != "record" && !BODY_TYPES.contains(&suffix))
    {
        return Err(invalid());
    }
    Ok((hash, suffix))
}

// Only offline graph verification walks every retained leaf. Verify the
// compact record/representation association without reading body bytes.
fn verify_leaf(path: &Path) -> Result<()> {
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
        if digest_bytes(key) != hash
            || (BODY_TYPES.contains(&suffix) && !suffixes.remove(suffix))
            || !suffixes.is_empty()
        {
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
    pub files: u64,
    pub bytes: u64,
}
#[derive(Debug)]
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
    pub(crate) fn reachable(
        &self,
        roots: impl IntoIterator<Item = Uuid>,
    ) -> Result<BTreeMap<Uuid, BTreeMap<String, Uuid>>> {
        let mut graph = BTreeMap::new();
        let mut depths = BTreeMap::new();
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
                verify_leaf(&self.checked_node(id)?)?;
                BTreeMap::new()
            };
            graph.insert(id, children);
        }
        Ok(graph)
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
                    let _ = self.remove_node(node.id);
                }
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
                        fs::hard_link(entry.path(), path.join(name))?;
                        work.links += 1;
                    }
                }
                for change in changes {
                    let key = old.join(format!("{}.record", change.hash));
                    match fs::read(&key) {
                        Ok(bytes) => {
                            if parse_record(&bytes)?.0 != change.key {
                                return Err(Error::msg("Publication route digest collision"));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
            for change in changes {
                write_bytes(
                    &path.join(format!("{}.record", change.hash)),
                    &record_bytes(change)?,
                    work,
                )?;
                let dest = path.join(format!("{}.{}", change.hash, change.artifact.suffix()?));
                match &change.artifact {
                    Artifact::Html(v)
                    | Artifact::Xml(v)
                    | Artifact::Text(v)
                    | Artifact::Css(v)
                    | Artifact::Javascript(v) => write_bytes(&dest, v, work)?,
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
                    } => copy_verified_file(source, &dest, digest, *bytes, work)?,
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
    pub(crate) fn remove_node(&self, id: Uuid) -> Result<()> {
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
                sync_directory(&self.objects())?;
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

fn write_bytes(path: &Path, data: &[u8], work: &mut Work) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(data)?;
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    file.sync_all()?;
    work.files += 1;
    work.bytes += data.len() as u64;
    Ok(())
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
    output.set_permissions(fs::Permissions::from_mode(0o644))?;
    output.sync_all()?;
    work.files += 1;
    work.bytes += count as u64;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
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
        let old = PathBuf::from("objects").join(Uuid::new_v4().to_string());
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
