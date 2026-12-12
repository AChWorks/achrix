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
        let binary = std::env::var_os("ACHRIX_TEST_NGINX");
        let module = std::env::var_os("ACHRIX_TEST_NJS_MODULE");
        if binary.is_none() && module.is_none() {
            return None;
        }
        let binary = binary.expect("ACHRIX_TEST_NGINX required");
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
        let mut server = Self { child, work, port };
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
