# AChrix CMS

AChrix is a lightweight, self-hosted content management system for blogs and websites. Manage one site or several independent sites from a single installation, with a simple administration experience and fast static public pages.

Built with Laravel Rust and PostgreSQL. Public content is generated incrementally, so ordinary public page requests do not need database queries or a running management application. On hosts with [Nginx gzip_static support](docs/operations.md), compatible clients can receive precompressed text assets and pages.

## Features

- Organize posts with nested categories, an optional primary category and tags. Browse related posts, resolve aliases, review changes and publish static archives. Use the same operations through OAuth on a site or in Control.

- Search posts and pages by title or route. Write in the visual editor, insert images, save drafts and preview revisions.
- Publish or update the open post or page in one click without leaving the editor. Use Publication to review queued changes and withdrawals together.
- [Schedule a saved post](docs/operations.md#one-time-post-scheduling) for a site-local date and time. Reschedule, cancel or publish immediately from the panel, API or MCP.
- Keep original images private. [Prepare responsive images](docs/operations.md#image-optimization) for fast delivery, including WebP, AVIF and static SVG.
- Add a public byline and featured image, choose a page layout offered by the active theme, and arrange article elements in [custom themes](docs/operations.md#code-first-themes-development-profile). Themes support HTML, CSS, JavaScript, preview and revision history.
- Independent site data and permissions, with optional shared sign-in across sites.
- Switch between authorized sites from the sidebar. Choose a preset or a photo for your account. Site account pictures travel with site backups.
- English and Persian administration, including right-to-left layouts.
- Managed updates, site capture and independent restore, with retained-data removal and recovery tools.
- Use [Control Sites](docs/operations.md#control-site-inventory) to find sites by address or group, check daily publishing and schedule warnings across active sites and organize shared groups without changing permissions. [Add a site](docs/operations.md#add-a-site-from-control) on storage prepared by the host after reviewing addresses and placement. [Reuse a Theme or selected public settings](docs/operations.md#reuse-a-theme-or-public-settings) as independent drafts. [Disable or reactivate a site](docs/operations.md#disable-or-reactivate-a-site) without losing its addresses, data or settings.
- Enable [opt-in OAuth connections](docs/operations.md#site-connections) for HTTP/OpenAPI and MCP. Connect a site or Control. Discover permitted operations and optionally enable HTTPS client metadata and attachment intake. Approve individual permissions or choose **Full access** for the signed-in account. Work with drafts, Media, Themes, publication, accounts and settings, or review an enrolled host task. See [#226](https://github.com/AChWorks/achrix/issues/226) for provider qualification.

## Quick start

The commands below install the published Development candidate. The [guided custom Theme setup](docs/operations.md#custom-theme-hosting) and daily post observations in Control are available in the current source only. The [image optimization](docs/operations.md#image-optimization), [taxonomy](docs/operations.md#categories-and-tags), [scheduling](docs/operations.md#one-time-post-scheduling) and expanded [connection permissions](docs/operations.md#site-connections) including renewal require the current source and matching migrations. They are absent from the published candidate.

[AChrix v0.1.0-rc.2](https://github.com/AChWorks/achrix/releases/tag/v0.1.0-rc.2) is a Development prerelease for evaluation. Start on a fresh Linux x86_64 GNU host with systemd, trusted CA certificates and curl. On Debian 13 the installer can prepare Python 3.11+, PostgreSQL and direct HTTPS prerequisites after review. No Rust, Node.js or PHP build tools are needed.

Read the [installation guide](docs/operations.md#guided-one-command-installation-installer-capable-releases). For public HTTPS, point your domain at the server and allow inbound TCP ports 80 and 443. For local evaluation, choose local ingress instead.

In an interactive root terminal, use a fresh, protected, root-owned directory and run this command. It saves the shell launcher, which fetches the official Python launcher from `main` and selects the exact RC on the Development channel.

```sh
curl -qfsSL --proto =https --proto-redir =https https://raw.githubusercontent.com/AChWorks/achrix/4f31fa4e2dd973a79bd328cb2e920a49d01f4092/scripts/install.sh >achrix-install.sh && sh achrix-install.sh --tag v0.1.0-rc.2
```

Choose **local** for evaluation on the same machine, **direct** for public HTTPS with Nginx, or **external** for a proxy you manage. Review each change. APT may ask for its own confirmation. Create the first administrator and open the printed management URL. For public setups, publish your first post or page before checking the website. Local mode serves management only.

Run `achrix` to manage the installation or resume after the command has been installed. See [recovery and removal](docs/operations.md#resuming-or-removing-an-installation) before changing an existing installation. Choose **Native management → Update / install → Check for updates** to check the recorded release channel. A Development installation stays on Development. Review the update before applying it. After upgrading from rc.1, exit and reopen `achrix` to load the updated management tools. For older installations or a deliberate change of channel, follow the [guided upgrade and recovery instructions](docs/operations.md#updating-an-existing-guided-installation).

For an already provisioned host, see the [standalone bootstrap](docs/operations.md#official-release-source-and-standalone-bootstrap-development-adapter). Bootstrapping alone does not install the service.

## Development

Install NASM for the x86_64 AV1 decoder build. Use the repository's pinned Rust and Node.js toolchains and lockfiles.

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
