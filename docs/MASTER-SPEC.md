# AChrix CMS — Product specification

Canonical product-level intent. Requirements below describe the intended product, not implemented availability or a commitment to ship all capabilities in the first release. Detailed contracts belong to [product behavior](product-contracts.md) and [operations](operations.md); [architecture](architecture.md) owns unresolved technical decisions. Issues/PRs/CI/releases own live execution and verified delivery. Historical Rixa evidence is retained separately from requirements in [legacy experience](legacy-experience.md).

## Purpose and users

Build a simple, efficient, maintained CMS that starts with blogs and small websites, suitable for an independent single site or multiple sites sharing an installation. The long-term product direction allows growth into a large, general-purpose CMS while preserving the simplicity and low operational cost of small installations. Design for extensibility, efficient execution and evolvable ownership/data/operation boundaries from the beginning; implement capabilities when real accepted needs arise, not speculative infrastructure. WordPress and other established CMS products illustrate the potential breadth and growth, not feature, data, plugin or API compatibility or a current scale guarantee.

Primary users are infrastructure/control administrators, site administrators, explicitly authorized site members/editors, and public readers. Optional programmatic clients and AI act under actual user/workload authority. Public self-registration and generalized roles need not be part of the first usable product.

## Initial product outcomes

- One coherent product supports single-site use and independently owned sites sharing an installation. A control administrator sees and manages the selected authorized site, including [explicit selected-site account creation](product-contracts.md#site-control-and-account-ownership), without borrowing its site-admin session. Site accounts, content, Media, appearance, publication and grants remain site-owned.
- Create and edit posts/pages through a simple visual formatted-text editor; preserve private drafts, immutable saved revisions, exact preview and explicit publication/correction/withdrawal. A safe save does not publish. Content and appearance can be managed from ordinary site administration and the selected-site control experience where authorized.
- A minimal complete blog: home listing, post/page layouts, images, header/footer, site-owned appearance/configuration and a usable default. Use one coherent publication path. Trusted authors can later create fully custom appearance using the accepted code-first Theme workflow, not a page/header/footer builder.
- Efficient static semantic public HTML: no content SQL or management-service work for ordinary public reads, primary content usable without JavaScript, consistent metadata, sitemap, public asset references and truthful machine-readable content. Public CSS/JavaScript is allowed through the explicit Theme trust boundary.
- A private Media library with authorized metadata/selection and deliberate publication of separate safe representations. The selected initial public image flow is clean same-format PNG/JPEG, retaining originals; broader formats and transforms earn their own real profile.
- Clear modern minimal administration with task-based navigation, selected-site scope, understandable empty/error/conflict/recovery states and responsive keyboard-accessible interaction. English/LTR by default; Persian/RTL and mixed scripts preserved. Additional interface languages can be installed as translation data without rebuilding the compatible application. CLI/TUI operator experience remains English. WCAG 2.2 AA is a target to verify, not a claim.
- Product installation/management and CMS behavior develop together. Provide simple prebuilt installation, stable bootstrap entry, guided setup, recoverable CLI/TUI/web operations, safe update and ordinary retained-data removal on the profiles actually qualified. Site transfer must preserve coherent independent site state. Destructive purge is distinct and remains separately gated.

## Code-first public appearance

The accepted Theme direction is full trusted HTML/CSS/browser-JavaScript authorship using six logical source slots (Head, Header, shared Body, Footer, CSS, JS), typed public render data, explicit assets and settings, a portable source bundle, revision history, diff, isolated preview, publish and republish. The built-in appearance uses the same publication model. Ordinary editorial content remains sanitized and less trusted. Execute public and preview code only outside privileged management Origins and under dedicated site-specific Theme permissions. The [Theme contract](product-contracts.md#code-first-site-themes) owns the details; the new renderer and bundle/version compatibility are decisions for implementation, not old Go APIs.

## User-authorized integrations

Account-authorized API/MCP access is an accepted product direction, with optional administrator enablement and user authorization under current site-owned permissions and narrower connection/channel scope. Explicit disconnect/revocation is independent of interactive logout. Begin with private content discovery, read and draft create/save/own receipt recovery. The accepted later outcome includes authorized [Theme operation parity](product-contracts.md#code-first-site-themes) through authenticated HTTP/API and supported MCP once the account-authorized path is established. Direct supported clients and both human and AI use through MCP Gateway are accepted integration outcomes under the actual product user's authority. These outcomes need not all ship in the first release; implementation sequence, architecture, protocol/profile and real client qualification remain separate decisions. An AI client never acquires an extra role by being AI. See [programmatic access](product-contracts.md#user-authorized-programmatic-access).

## Public meaning and trust

Build accessible semantic output, canonical URLs, language/direction, truthful metadata and supported structured data from the same authoritative visible content. Respect corrections, route changes, withdrawal and explicit indexing/snippet/crawler policy, keeping private drafts/assets out of public paths. No ranking, indexing, recommendation, citation, model-training exclusion or accessibility guarantee follows from design alone.

Trusted ingress identifies scope, not authority. Human and machine entry points share owning domain permissions and operation semantics. Protect actual private data, preserve useful diagnostic and accountable evidence, validate required state at real boundaries, and recover uncertainty without duplicate effects. Keep legitimate operator/consumer usage possible; configuration and limits must be justified by real correctness, security, resource or profile needs rather than inherited arbitrary policy.

## Scope and evolution

- Site-local data is the default even when sharing implementation or infrastructure. Per-site feature enablement/disablement may vary; disabling retains data unless a separately approved destructive operation applies. The implementation must account for aggregate resources and isolation; a shared host is not a promise of hard isolation or fleet capacity.
- Independent transfer/recovery and actual retained-data obligations matter more than preserving old code, SQL schemas, protocol paths, UI details or deployment mechanics. A migration/adapter is justified only by real supported obligations.
- Custom roles, public registration, cross-site content fan-out, broader CMS workflows, Search, Notifications, Commerce, visual builders, marketplaces, general plugins and automated updates are not an automatic backlog. Revisit only when accepted real needs justify their ownership and outcomes. No mandatory Foundation, proprietary wrapper layer, central service, hot loader or universal settings/entity model.
- Product policy stays with AChrix. Prefer suitable native framework/platform primitives and supported extensions; create only the additional application behavior that earns maintenance. The accepted Laravel Rust/PostgreSQL direction and long-term engineering constraints belong to [architecture](architecture.md).

## Product completion and documentation authority

A product capability is complete only at its accepted usable journey, current authorization/data/failure semantics and risk-appropriate evidence boundary. Distinguish specification, source integration, published artifact, installed runtime, actual client and production support. Do not copy stale status, test fixture values, previous Go dependency pins or historic release readiness into current requirements.

Update this specification for accepted product-level changes. Topic contracts own detailed invariants; implementation and current compatibility profiles belong to their actual sources. Live work and evidence belong to GitHub. Historical lessons should remain available without becoming requirements or a duplicate backlog.
