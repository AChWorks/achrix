// SPDX-License-Identifier: MPL-2.0
//! Optional real Nginx+njs HTTP qualification using the product adapter.
//! The fixture owns its process, loopback port and temporary config only.
use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

pub struct PublicHttp {
    child: Child,
    work: tempfile::TempDir,
    port: u16,
    gzip_static: bool,
}

pub struct Response {
    pub status: u16,
    headers: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

impl PublicHttp {
    pub fn start(root: &Path) -> Option<Self> {
        Self::start_profile(root, true)
    }

    fn start_profile(root: &Path, compression: bool) -> Option<Self> {
        let binary = std::env::var_os("ACHRIX_TEST_NGINX");
        let module = std::env::var_os("ACHRIX_TEST_NJS_MODULE");
        if binary.is_none() && module.is_none() {
            return None;
        }
        let binary = binary.expect("ACHRIX_TEST_NGINX required");
        let version = Command::new(&binary).arg("-V").output().unwrap();
        assert!(version.status.success());
        let gzip_static = compression
            && String::from_utf8_lossy(&version.stderr)
                .split_whitespace()
                .any(|arg| arg == "--with-http_gzip_static_module");
        let compression_config = if gzip_static {
            "gzip_static on; gzip_vary on;"
        } else {
            ""
        };
        let module = PathBuf::from(module.expect("ACHRIX_TEST_NJS_MODULE required"));
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/nginx");
        let work = tempfile::tempdir().unwrap();
        let path = work.path();
        fs::create_dir(path.join("body")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let config = path.join("nginx.conf");
        fs::write(
            &config,
            format!(
                r#"
load_module "{module}";
daemon off;
master_process on;
worker_processes 2;
pid "{dir}/nginx.pid";
error_log "{dir}/error.log" info;
lock_file "{dir}/lock";
events {{ worker_connections 128; }}
http {{
    access_log off;
    client_body_temp_path "{dir}/body";
    proxy_temp_path "{dir}/body";
    fastcgi_temp_path "{dir}/body";
    uwsgi_temp_path "{dir}/body";
    scgi_temp_path "{dir}/body";
    js_import achrix from "{profile}/publication.js";
    server {{
        listen 127.0.0.1:{port};
        {compression_config}
        location / {{
            set $achrix_publication_root "{root}";
            add_header Cache-Control "no-cache" always;
            add_header X-Content-Type-Options nosniff always;
            js_content achrix.serve;
        }}
        include "{profile}/static-location.conf";
    }}
}}
"#,
                module = module.display(),
                dir = path.display(),
                profile = profile.display(),
                root = root.display()
            ),
        )
        .unwrap();
        let check = Command::new(&binary)
            .args(["-p"])
            .arg(path)
            .arg("-c")
            .arg(&config)
            .arg("-t")
            .output()
            .unwrap();
        assert!(
            check.status.success(),
            "Nginx configuration: {}",
            String::from_utf8_lossy(&check.stderr)
        );
        let child = Command::new("flock")
            .args(["--shared", "--no-fork"])
            .arg(root)
            .arg(&binary)
            .args(["-p"])
            .arg(path)
            .arg("-c")
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Self {
            child,
            work,
            port,
            gzip_static,
        };
        for _ in 0..100 {
            if TcpListener::bind(("127.0.0.1", port)).is_err()
                && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            {
                return Some(server);
            }
            assert!(
                server.child.try_wait().unwrap().is_none(),
                "Nginx exited: {}",
                server.diagnostics()
            );
            thread::sleep(Duration::from_millis(20));
        }
        panic!("Nginx did not start: {}", server.diagnostics());
    }

    fn diagnostics(&self) -> String {
        fs::read_to_string(self.work.path().join("error.log")).unwrap_or_default()
    }

    pub fn request(&self, route: &str, options: &[&str]) -> Response {
        let output = Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--noproxy",
                "*",
                "--http1.1",
                "--path-as-is",
                "--max-time",
                "10",
                "--include",
            ])
            .args(options)
            .arg(format!("http://127.0.0.1:{}{}", self.port, route))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "HTTP transport: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let end = output
            .stdout
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header");
        let headers = String::from_utf8(output.stdout[..end].to_vec()).unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(
            status != 503 && status != 500,
            "HTTP {status}: {}",
            self.diagnostics()
        );
        Response {
            status,
            headers,
            body: output.stdout[end + 4..].to_vec(),
        }
    }
}

impl Drop for PublicHttp {
    fn drop(&mut self) {
        // The foreground fixture master drains its workers before exiting;
        // inherited shared directory leases remain held until readers exit.
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = Command::new("kill")
                .args(["-QUIT", &self.child.id().to_string()])
                .status();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn native_generation_bound_gzip() -> laravel::Result<()> {
    use app::publication::tree::{Artifact, Tree};
    use app::themes::model::AssetKind;
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, io::Read};
    if std::env::var_os("ACHRIX_TEST_NGINX").is_none()
        && std::env::var_os("ACHRIX_TEST_NJS_MODULE").is_none()
    {
        return Ok(());
    }
    let work = tempfile::tempdir()?;
    let root = work.path().join("publication");
    fs::create_dir(&root)?;
    let tree = Tree::new(root.clone())?;
    let original = "<article>متن فارسی and English</article>"
        .repeat(512)
        .into_bytes();
    let changed = "<article>New exact public content</article>"
        .repeat(512)
        .into_bytes();
    let svg = ("<svg xmlns=\"http://www.w3.org/2000/svg\">".to_owned()
        + &"<text>public</text>".repeat(512)
        + "</svg>")
        .into_bytes();
    let svg_source = work.path().join("source.svg");
    fs::write(&svg_source, &svg)?;
    let digest = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    // The adapter serves opaque verified bytes by the immutable record type.
    // Use extensionless routes so suffix sniffing cannot satisfy this check.
    let opaque = |format: &'static str, bytes: &[u8]| -> laravel::Result<Artifact> {
        let path = work.path().join(format);
        fs::write(&path, bytes)?;
        Ok(Artifact::Image {
            path,
            format,
            digest: digest(bytes),
            bytes: bytes.len() as i64,
        })
    };
    let webp = b"RIFF\x04\x00\x00\x00WEBP";
    let avif = b"\x00\x00\x00\x10ftypavif\x00\x00\x00\x00";
    let icon = |policy: &str| Artifact::ThemeAsset {
        path: svg_source.clone(),
        kind: AssetKind::Svg,
        policy: Some(policy.into()),
        digest: digest(&svg),
        bytes: svg.len() as i64,
    };
    let first_policy = "default-src 'none';";
    let second_policy = "default-src 'none'; sandbox";
    let first = tree.stage(
        None,
        BTreeMap::from([
            ("/photo-a".into(), opaque("avif", avif)?),
            ("/photo-b".into(), opaque("webp", webp)?),
            ("/vector".into(), opaque("svg", &svg)?),
            ("/article".into(), Artifact::Html(original.clone())),
            ("/tiny".into(), Artifact::Text(b"tiny".to_vec())),
            ("/icon.svg".into(), icon(first_policy)),
        ]),
    )?;
    tree.activate(None, first.root)?;
    let body = tree.artifact_path(first.root, "/article", "html")?;
    let gz = fs::read(body.with_extension("html.gz"))?;
    let plain = PublicHttp::start_profile(&root, false).expect("selected Nginx");
    let response = plain.request("/article", &["--header", "Accept-Encoding: gzip"]);
    assert_eq!(response.body, original);
    assert_eq!(response.header("content-encoding"), None);
    let plain_tag = response.header("etag").unwrap();
    let condition = format!("If-None-Match: {plain_tag}");
    assert_eq!(
        plain.request("/article", &["--header", &condition]).status,
        304
    );
    drop(plain);
    let public = PublicHttp::start(&root).expect("selected Nginx");
    let check = |expected: &[u8], encoded: &[u8], policy: &str| {
        let article = public.request("/article", &[]);
        let tag = article.header("etag").unwrap();
        let strong = tag.strip_prefix("W/").unwrap();
        assert_eq!(article.header("last-modified"), None);
        let condition = format!("If-None-Match: {tag}");
        for value in [tag, strong, "*", &format!(r#""other,tag", {tag}"#)] {
            let header = format!("If-None-Match: {value}");
            let cached = public.request(
                "/article?visit=2",
                &[
                    "--header",
                    &header,
                    "--header",
                    "Accept-Encoding: gzip",
                    "--header",
                    "If-Modified-Since: Thu, 01 Jan 1970 00:00:00 GMT",
                ],
            );
            assert_eq!(cached.status, 304);
            assert!(cached.body.is_empty());
            assert_eq!(cached.header("content-length"), None);
            assert_eq!(cached.header("cache-control"), Some("no-cache"));
            assert_eq!(cached.header("vary"), Some("Accept-Encoding"));
            assert_eq!(cached.header("etag"), Some(tag));
        }
        for malformed in [
            format!("{tag}, invalid"),
            format!("* , {tag}"),
            format!("{tag}{tag}"),
        ] {
            let header = format!("If-None-Match: {malformed}");
            assert_eq!(
                public.request("/article", &["--header", &header]).status,
                200
            );
        }
        let mismatch = public.request(
            "/article",
            &["--header", &condition, "--header", "If-Match: \"other\""],
        );
        assert_eq!(mismatch.status, 412);
        assert_eq!(
            public
                .request("/article", &["--head", "--header", &condition])
                .status,
            304
        );
        assert_eq!(
            public.request("/tiny", &["--header", &condition]).status,
            200
        );
        let range = public.request(
            "/article",
            &["--header", "Range: bytes=5-20", "--header", &condition],
        );
        assert_eq!(range.status, 304);
        let weak = public.request(
            "/article",
            &[
                "--header",
                "Range: bytes=5-20",
                "--header",
                &format!("If-Range: {tag}"),
            ],
        );
        assert_eq!(weak.status, 200);
        assert_eq!(weak.body, expected);
        for coding in ["identity", "gzip;q=0", "br"] {
            let header = format!("Accept-Encoding: {coding}");
            let r = public.request("/article", &["--header", &header]);
            assert_eq!(r.status, 200);
            assert_eq!(r.body, expected);
            assert_eq!(r.header("content-encoding"), None);
            if public.gzip_static {
                assert_eq!(r.header("vary"), Some("Accept-Encoding"));
            }
        }
        let r = public.request("/article", &["--header", "Accept-Encoding: gzip"]);
        assert_eq!(r.status, 200);
        assert_eq!(r.header("cache-control"), Some("no-cache"));
        assert_eq!(r.header("etag"), Some(tag));
        assert!(r.header("content-type").unwrap().starts_with("text/html"));
        if public.gzip_static {
            assert_eq!(r.header("content-encoding"), Some("gzip"));
            assert_eq!(r.header("vary"), Some("Accept-Encoding"));
            assert_eq!(r.body, encoded);
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(r.body.as_slice())
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, expected);
            let r = public.request(
                "/article",
                &[
                    "--header",
                    "Accept-Encoding: gzip",
                    "--header",
                    "Range: bytes=5-20",
                ],
            );
            assert_eq!(r.status, 206);
            assert_eq!(r.body, encoded[5..21]);
            assert_eq!(r.header("etag"), Some(tag));
            assert_eq!(r.header("content-encoding"), Some("gzip"));
            assert_eq!(
                r.header("content-range"),
                Some(format!("bytes 5-20/{}", encoded.len()).as_str())
            );
            let r = public.request("/article", &["--head", "--header", "Accept-Encoding: gzip"]);
            assert_eq!(r.status, 200);
            assert_eq!(
                r.header("content-length"),
                Some(encoded.len().to_string().as_str())
            );
        } else {
            assert_eq!(r.body, expected);
            assert_eq!(r.header("content-encoding"), None);
        }
        let r = public.request("/article", &["--header", "Range: bytes=5-20"]);
        assert_eq!(r.status, 206);
        assert_eq!(r.body, expected[5..21]);
        assert_eq!(r.header("etag"), Some(tag));
        let r = public.request("/tiny", &["--header", "Accept-Encoding: gzip"]);
        assert_eq!(r.body, b"tiny");
        assert_eq!(r.header("content-encoding"), None);
        for (route, mime, bytes) in [
            ("/photo-a", "image/avif", avif.as_slice()),
            ("/photo-b", "image/webp", webp.as_slice()),
            ("/vector", "image/svg+xml", svg.as_slice()),
        ] {
            let image = public.request(route, &[]);
            assert_eq!(image.status, 200);
            assert_eq!(image.header("content-type"), Some(mime));
            assert_eq!(image.header("x-content-type-options"), Some("nosniff"));
            assert_eq!(image.body, bytes);
            if route == "/vector" {
                let policy = image.header("content-security-policy").unwrap();
                assert!(policy.starts_with("default-src 'none';") && policy.contains("sandbox"));
            } else {
                assert_eq!(image.header("content-security-policy"), None);
            }
        }
        let r = public.request("/icon.svg", &["--header", "Accept-Encoding: gzip"]);
        assert_eq!(r.header("content-security-policy"), Some(policy));
        let svg_tag = r.header("etag").unwrap();
        let cached = public.request(
            "/icon.svg",
            &["--header", &format!("If-None-Match: {svg_tag}")],
        );
        assert_eq!(cached.status, 304);
        assert_eq!(cached.header("etag"), Some(svg_tag));
        assert_eq!(cached.header("content-security-policy"), Some(policy));
        assert_eq!(r.header("content-type"), Some("image/svg+xml"));
        if public.gzip_static {
            assert_eq!(r.header("content-encoding"), Some("gzip"));
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(r.body.as_slice())
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, svg);
        } else {
            assert_eq!(r.body, svg);
        }
        (tag.to_owned(), svg_tag.to_owned())
    };
    let (old, old_svg) = check(&original, &gz, first_policy);
    assert_eq!(old, plain_tag);
    let second = tree.stage(
        Some(first.root),
        BTreeMap::from([
            ("/article".into(), Artifact::Html(changed.clone())),
            ("/icon.svg".into(), icon(second_policy)),
        ]),
    )?;
    let second_gzip = fs::read(
        tree.artifact_path(second.root, "/article", "html")?
            .with_extension("html.gz"),
    )?;
    tree.activate(Some(first.root), second.root)?;
    let (current, current_svg) = check(&changed, &second_gzip, second_policy);
    assert_ne!(current, old);
    assert_ne!(current_svg, old_svg);
    let stale = public.request("/article", &["--header", &format!("If-None-Match: {old}")]);
    assert_eq!(stale.status, 200);
    assert_eq!(stale.body, changed);
    let policy_change = public.request(
        "/icon.svg",
        &["--header", &format!("If-None-Match: {old_svg}")],
    );
    assert_eq!(policy_change.status, 200);
    assert_eq!(policy_change.body, svg);
    assert_eq!(
        policy_change.header("content-security-policy"),
        Some(second_policy)
    );
    let r = public.request(
        "/article",
        &[
            "--header",
            "Accept-Encoding: gzip",
            "--header",
            "If-Modified-Since: Sat, 01 Jan 2100 00:00:00 GMT",
        ],
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        &r.body,
        if public.gzip_static {
            &second_gzip
        } else {
            &changed
        }
    );
    let third = tree.stage(
        Some(second.root),
        BTreeMap::from([
            ("/article".into(), Artifact::Gone),
            (
                "/redirect".into(),
                Artifact::Redirect("https://example.test/".into()),
            ),
        ]),
    )?;
    tree.activate(Some(second.root), third.root)?;
    for (route, status) in [("/article", 410), ("/redirect", 308), ("/missing", 404)] {
        for validator in [current.as_str(), "*"] {
            let condition = format!("If-None-Match: {validator}");
            let result = public.request(
                route,
                &["--header", "Accept-Encoding: gzip", "--header", &condition],
            );
            assert_eq!(result.status, status);
            assert_eq!(result.header("etag"), None);
            assert_eq!(result.header("cache-control"), Some("no-cache"));
        }
    }
    assert_eq!(fs::read(body.with_extension("html.gz"))?, gz);
    println!(
        "PASS: actual native identity/optional gzip negotiation (gzip_static={}), weak revalidation, encoded and identity ranges, generation and policy switches, withdrawal",
        public.gzip_static
    );
    Ok(())
}
