# AChrix CMS

AChrix is a lightweight, self-hosted content management system for blogs and websites. Manage one site or several independent sites from a single installation, with a simple administration experience and fast static public pages.

Built with Laravel Rust and PostgreSQL. Public content is generated incrementally, so ordinary public page requests do not need database queries or a running management application. On hosts with [Nginx gzip_static support](docs/operations.md), compatible clients can receive precompressed text assets and pages.

## Features

- Visual editor for posts and pages, with drafts, revision history, preview and explicit publication.
- Private media library and separately published image assets.
- Custom themes written in HTML, CSS and JavaScript, with preview and revision history.
- Independent site data and permissions, with optional shared sign-in across sites.
- English and Persian administration, including right-to-left layouts.
- Managed updates, site capture and independent restore, with retained-data removal and recovery tools.

## Getting started

AChrix is currently available as a **Development prerelease** for evaluation. See [official releases](https://github.com/AChWorks/achrix/releases) for available builds.

The qualified installation profile is Linux x86_64 GNU with Python 3.11+, a persistent systemd user manager and compatible PostgreSQL. Use Nginx/njs for the documented public-serving profile. Rust, Node.js and PHP are not required to run the prebuilt application.

Installer-capable Development releases include guided first-use provisioning. To evaluate the guided installer, use the exact command and prerequisites in the selected [official release notes](https://github.com/AChWorks/achrix/releases) and [guided installation guide](docs/operations.md#guided-one-command-installation-installer-capable-releases). The published `v0.1.0-dev.2` needed a user bus repair on the observed host. The newer `achrix` command, offline resume and reviewed full uninstall described in the guide require an artifact built with those features. They are not in dev.2.

For the qualified pre-provisioned installation path, download the standalone bootstrap:

```sh
curl -fL https://raw.githubusercontent.com/AChWorks/achrix/main/scripts/release-source.py -o achrix-install.py
```

Inspect the downloaded source, then run:

```sh
python3 achrix-install.py bootstrap --channel development --output-dir "$HOME/achrix-downloads"
```

The bootstrap verifies the selected release, downloads its exact artifact and prepares matching operator tools. For a reproducible selection use the source from the selected release's exact commit and pass its tag with `--tag`.

Bootstrap alone does not install the service. Follow the [installation guide](docs/operations.md#direct-linux-managed-service-development-profile) for configuration, reviewed installation and guided first-site setup. Use the [operations guide](docs/operations.md#selected-site-operations-and-protected-terminal) for ongoing management, updates and site recovery.

## Development

Use the repository's pinned Rust and Node.js toolchains and lockfiles:

```sh
npm ci --ignore-scripts
npm run build
cargo build --locked
```

See [Contributing](CONTRIBUTING.md) for development and validation requirements.

## Documentation

- [Installation and operations](docs/operations.md)
- [Product specification](docs/MASTER-SPEC.md)
- [Product behavior and contracts](docs/product-contracts.md)
- [Architecture](docs/architecture.md)

## License and contributions

AChrix is licensed under the [Mozilla Public License 2.0](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.md), [trademarks](TRADEMARKS.md), [contribution guidelines](CONTRIBUTING.md), [governance](GOVERNANCE.md) and [security reporting](SECURITY.md).
