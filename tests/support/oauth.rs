// SPDX-License-Identifier: MPL-2.0
//! Disposable registrations, actual PostgreSQL grants and editorial operations.
use super::{A, B, EDITOR, MEMBER, create, fixture, fixture_principal, site};
use app::{
    accounts::{self, LoginNamespace, Principal, oauth::*},
    config::topology::Scope,
    editorial::store::{self, Kind, SaveOutcome},
};
use laravel::{Result, db, hash::Password};
use serde_json::json;
use uuid::Uuid;

const CALLBACK: &str = "https://app.example.test/callback";
const MCP: &str = "https://manage-a.example.test/mcp";
const API: &str = "https://manage-a.example.test/api";
const NESTED: &str = "https://manage-a.example.test/team/mcp";
// RFC 7636 Appendix B test vector
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
fn request(resource: &str, scope: &str) -> Authorization {
    Authorization {
        client_id: "test".into(),
        redirect_uri: CALLBACK.into(),
        resource: resource.into(),
        scope: scope.into(),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
        code_challenge_method: "S256".into(),
    }
}

async fn approved(actor: &Principal, req: &Authorization) -> Result<Exchange> {
    Ok(Exchange {
        code: consent(actor, req).await?,
        client_id: req.client_id.clone(),
        redirect_uri: req.redirect_uri.clone(),
        resource: req.resource.clone(),
        code_verifier: VERIFIER.into(),
    })
}

async fn connect(actor: &Principal, req: &Authorization, channel: Channel) -> Result<Access> {
    let id = actor.scope();
    let token = exchange(id, &approved(actor, req).await?).await?;
    Access::authenticate(id, channel, &token.access_token).await
}

fn renewal(token: &Token) -> Refresh {
    Refresh {
        client_id: "test".into(),
        refresh_token: token.refresh_token.clone().expect("renewable grant"),
        resource: None,
        scope: None,
    }
}

async fn verify_renewal(owner: &Principal, request: &Authorization) -> Result<()> {
    let scope = owner.scope();
    let conn = db::connection("control")?;
    let first = exchange(scope, &approved(owner, request).await?).await?;
    let id = connections(owner).await?[0].id.clone();
    // An issued bearer always has its own explicit scope. Missing or empty
    // scope must never imply the entire account consent.
    for missing in [None, Some("")] {
        assert!(
            db::query!(
                conn,
                "UPDATE oauth_connections SET access_scope={missing} WHERE id={id}::uuid"
            )
            .statement()
            .await
            .is_err()
        );
    }
    let stale = Access::authenticate(scope, Channel::Mcp, &first.access_token).await?;
    assert!(refresh(site(B), &renewal(&first)).await.is_err());
    db::query!(
        conn,
        "UPDATE oauth_connections SET expires_at=clock_timestamp() WHERE id={id}::uuid"
    )
    .statement()
    .await?;
    assert!(
        Access::authenticate(scope, Channel::Mcp, &first.access_token)
            .await
            .is_err()
    );
    assert_eq!(connections(owner).await?[0].id, id);
    let next = refresh(scope, &renewal(&first)).await?;
    assert_eq!(next.scope, request.scope);
    assert_eq!(connections(owner).await?[0].id, id);
    assert!(
        stale
            .target(None)?
            .list(Kind::Post, None, 10, "", "")
            .await
            .is_err()
    );
    Access::authenticate(scope, Channel::Mcp, &next.access_token).await?;

    // Only one transaction may rotate. The other detects replay and retires
    // that connection, including the winning pair and its digest history.
    let concurrent = renewal(&next);
    let other = laravel::task::spawn(async move { refresh(scope, &concurrent).await });
    let this = refresh(scope, &renewal(&next)).await;
    let result = other.await.unwrap();
    let winner = match (this, result) {
        (Ok(token), Err(err)) | (Err(err), Ok(token)) => {
            assert_eq!(err.status().as_u16(), 400);
            token
        }
        _ => panic!("expected one successful rotation and one rejected replay"),
    };
    assert!(refresh(scope, &renewal(&winner)).await.is_err());
    assert!(
        Access::authenticate(scope, Channel::Mcp, &winner.access_token)
            .await
            .is_err()
    );
    assert!(
        db::query!(
            conn,
            "SELECT true FROM oauth_refresh_tokens WHERE connection_id={id}::uuid"
        )
        .scalar::<bool>()
        .await?
        .is_none()
    );
    assert!(connections(owner).await?.is_empty());

    let expired = exchange(scope, &approved(owner, request).await?).await?;
    let id = connections(owner).await?[0].id.clone();
    db::query!(
        conn,
        "UPDATE oauth_connections SET grant_expires_at=clock_timestamp() WHERE id={id}::uuid"
    )
    .statement()
    .await?;
    assert!(refresh(scope, &renewal(&expired)).await.is_err());
    assert!(
        Access::authenticate(scope, Channel::Mcp, &expired.access_token)
            .await
            .is_err()
    );
    assert!(connections(owner).await?.is_empty());

    let revoked = exchange(scope, &approved(owner, request).await?).await?;
    let id = connections(owner).await?[0].id.parse().unwrap();
    disconnect(owner, id).await?;
    assert!(refresh(scope, &renewal(&revoked)).await.is_err());
    println!(
        "PASS: OAuth access expiry, renewable consent, concurrent replay, grant expiry and disconnect"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires disposable accounts and PostgreSQL from scripts/check-postgres.sh"]
async fn postgres_oauth() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    fixture().scope(verify).await
}

async fn verify() -> Result<()> {
    let a = A.parse::<Uuid>().unwrap();
    let b = B.parse::<Uuid>().unwrap();
    let owner = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
    let sibling = fixture_principal(site(B), LoginNamespace::Local, "owner").await;
    let control = fixture_principal(Scope::Control, LoginNamespace::Local, "owner").await;
    let client = Client {
        client_id: "test".into(),
        redirect_uris: vec![CALLBACK.into()],
    };
    let both = request(MCP, "content:read draft:write");
    assert!(register(&owner, Scope::Site(a), &client).await.is_err());
    assert!(enable(&owner, Scope::Site(b), true).await.is_err());
    enable(&owner, Scope::Site(a), true).await?;
    enable(&control, Scope::Site(b), true).await?;
    assert!(consent(&owner, &both).await.is_err());
    register(&owner, Scope::Site(a), &client).await?;
    register(&control, Scope::Site(b), &client).await?;
    assert!(consent(&control, &both).await.is_err());
    assert!(consent(&sibling, &both).await.is_err());
    assert!(
        consent(&owner, &request(NESTED, "content:read"))
            .await
            .is_err()
    );
    assert!(consent(&owner, &request(MCP, "publish")).await.is_err());
    assert!(
        consent(
            &owner,
            &Authorization {
                redirect_uri: format!("{CALLBACK}/more"),
                ..request(MCP, "content:read")
            }
        )
        .await
        .is_err()
    );
    assert!(
        consent(
            &owner,
            &Authorization {
                code_challenge_method: "plain".into(),
                ..request(MCP, "content:read")
            }
        )
        .await
        .is_err()
    );
    let cancelled = approved(&owner, &both).await?;
    let pending = connections(&owner).await?;
    assert_eq!(pending.len(), 1);
    assert!(pending[0].pending);
    disconnect(&owner, pending[0].id.parse().unwrap()).await?;
    assert!(exchange(Scope::Site(a), &cancelled).await.is_err());
    let mut req = approved(&owner, &both).await?;
    assert!(exchange(Scope::Site(b), &req).await.is_err());
    req.resource = API.into();
    assert!(exchange(Scope::Site(a), &req).await.is_err());
    req.resource = MCP.into();
    req.code_verifier = "a".repeat(43);
    assert!(exchange(Scope::Site(a), &req).await.is_err());
    req.code_verifier = VERIFIER.into();
    let token = exchange(Scope::Site(a), &req).await?.access_token;
    assert!(
        Access::authenticate(Scope::Site(b), Channel::Mcp, &token)
            .await
            .is_err()
    );
    assert!(
        Access::authenticate(Scope::Site(a), Channel::Api, &token)
            .await
            .is_err()
    );
    let stale = Access::authenticate(Scope::Site(a), Channel::Mcp, &token).await?;
    assert!(exchange(Scope::Site(a), &req).await.is_err());
    assert!(
        stale
            .target(None)?
            .list(Kind::Post, None, 10, "", "")
            .await
            .is_err()
    );

    verify_renewal(&owner, &both).await?;
    let reader = connect(&owner, &request(MCP, "content:read"), Channel::Mcp).await?;
    let writer = connect(&owner, &request(MCP, "draft:write"), Channel::Mcp).await?;
    let api = connect(
        &owner,
        &request(API, "content:read draft:write"),
        Channel::Api,
    )
    .await?;
    let mut draft: store::Draft = serde_json::from_value(json!({
            "operation_id":Uuid::new_v4(),"content_id":Uuid::new_v4(),"expected_head":null,
            "kind":"post","schema_version":1,"title":"OAuth آزمایش","description":"","route":"/oauth-test",
            "language":"fa","direction":"rtl","document":store::new_document()}))?;
    assert!(reader.target(None)?.save(draft.clone()).await.is_err());
    assert!(
        writer
            .target(None)?
            .list(Kind::Post, None, 10, "", "")
            .await
            .is_err()
    );
    let SaveOutcome::Saved { receipt } = writer.target(None)?.save(draft.clone()).await? else {
        panic!("not saved")
    };
    assert!(
        writer
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    assert!(
        reader
            .target(None)?
            .receipt(&draft.operation_id)
            .await
            .is_err()
    );
    assert_eq!(
        writer.target(None)?.receipt(&draft.operation_id).await?,
        Some(receipt.clone())
    );
    assert_eq!(api.target(None)?.receipt(&draft.operation_id).await?, None);
    assert_eq!(store::receipt(&owner, a, &draft.operation_id).await?, None);
    assert_eq!(
        reader
            .target(None)?
            .list(Kind::Post, None, 10, "آزمایش", "")
            .await?
            .items
            .len(),
        1
    );
    assert_eq!(
        api.target(None)?
            .open(&draft.content_id, Some(&receipt.revision_id))
            .await?
            .title,
        draft.title
    );
    assert!(reader.sites().await.is_err());
    assert!(reader.target(Some(b)).is_err());
    network(&control, &owner, &client, &draft, &reader).await?;
    let nested = connect(&sibling, &request(NESTED, "content:read"), Channel::Mcp).await?;
    assert!(
        nested
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    assert!(matches!(
        writer.target(None)?.save(draft.clone()).await?,
        SaveOutcome::Replayed { .. }
    ));
    draft.title = "Changed".into();
    assert!(matches!(
        writer.target(None)?.save(draft.clone()).await?,
        SaveOutcome::OperationConflict
    ));
    draft.operation_id = Uuid::new_v4().to_string();
    assert!(matches!(
        writer.target(None)?.save(draft.clone()).await?,
        SaveOutcome::HeadConflict
    ));
    draft.expected_head = Some(receipt.revision_id.clone());
    draft.document["attrs"] = json!({"featuredImage":{"mediaId":Uuid::new_v4(),"sourceRevision":Uuid::new_v4(),"alt":"Test"}});
    let err = writer.target(None)?.save(draft.clone()).await.unwrap_err();
    assert_eq!(err.status().as_u16(), 403);
    draft.document = store::new_document();
    let conn = db::connection("control")?;
    let mine = connections(&owner).await?;
    assert_eq!(mine.len(), 3);
    assert!(mine.iter().all(|c| !c.pending));
    assert_eq!(connections(&sibling).await?.len(), 1);
    let id = mine
        .iter()
        .find(|c| c.scope == "draft:write")
        .unwrap()
        .id
        .parse()
        .unwrap();
    assert!(disconnect(&sibling, id).await.is_err());
    disconnect(&owner, id).await?;
    assert!(
        writer
            .target(None)?
            .receipt(&receipt.operation_id)
            .await
            .is_err()
    );
    assert!(writer.target(None)?.save(draft.clone()).await.is_err());
    let reconnected = connect(&owner, &both, Channel::Mcp).await?;
    assert_eq!(
        reconnected
            .target(None)?
            .receipt(&receipt.operation_id)
            .await?,
        Some(receipt.clone())
    );
    let twin = connect(&owner, &both, Channel::Mcp).await?;
    let same = draft.clone();
    let other = laravel::task::spawn(async move { twin.target(None)?.save(same).await });
    let first = reconnected.target(None)?.save(draft.clone()).await?;
    let second = other.await.unwrap()?;
    match (first, second) {
        (SaveOutcome::Saved { receipt: a }, SaveOutcome::Replayed { receipt: b })
        | (SaveOutcome::Replayed { receipt: a }, SaveOutcome::Saved { receipt: b }) => {
            assert_eq!(a, b)
        }
        other => panic!("expected exactly one commit, got {other:?}"),
    }

    let password = Password::from("synthetic-oauth-test-password".to_owned());
    accounts::create_local(
        &owner,
        site(A),
        create(8226, "delegated", &password, MEMBER),
    )
    .await?;
    let member = fixture_principal(site(A), LoginNamespace::Local, "delegated").await;
    assert!(consent(&member, &both).await.is_err());
    for scope in [
        "media:manage",
        "content:publish",
        "theme:author",
        "theme:publish",
        "taxonomy:manage",
        "taxonomy:publish",
    ] {
        assert!(consent(&member, &request(MCP, scope)).await.is_err());
    }
    accounts::set_grants(
        &owner,
        site(A),
        member.account_id(),
        accounts::Grants {
            theme_author: true,
            media_select: true,
            ..MEMBER
        },
    )
    .await?;
    let author = fixture_principal(site(A), LoginNamespace::Local, "delegated").await;
    assert!(author.grants().can_select_media());
    assert!(
        consent(&author, &request(MCP, "media:manage"))
            .await
            .is_err()
    );
    let picker = approved(&author, &request(MCP, "media:read")).await?;
    assert!(
        consent(&author, &request(MCP, "theme:author theme:publish"))
            .await
            .is_err()
    );
    let theme = approved(&author, &request(MCP, "theme:author")).await?;
    accounts::set_grants(&owner, site(A), member.account_id(), MEMBER).await?;
    assert!(exchange(site(A), &picker).await.is_err());
    assert!(exchange(site(A), &theme).await.is_err());
    let member = fixture_principal(site(A), LoginNamespace::Local, "delegated").await;
    let member_pair = exchange(
        site(A),
        &approved(&member, &request(MCP, "content:read")).await?,
    )
    .await?;
    let grant = Access::authenticate(site(A), Channel::Mcp, &member_pair.access_token).await?;
    grant.target(None)?.open(&draft.content_id, None).await?;
    accounts::set_grants(&owner, site(A), member.account_id(), EDITOR).await?;
    assert!(refresh(site(A), &renewal(&member_pair)).await.is_err());
    assert!(
        grant
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    assert!(grant.target(None)?.save(draft.clone()).await.is_err());
    let member_pair = exchange(
        site(A),
        &approved(&member, &request(MCP, "draft:write")).await?,
    )
    .await?;
    let grant = Access::authenticate(site(A), Channel::Mcp, &member_pair.access_token).await?;
    assert_eq!(
        grant.target(None)?.receipt(&receipt.operation_id).await?,
        None
    );
    let mut own = draft.clone();
    own.operation_id = Uuid::new_v4().to_string();
    own.content_id = Uuid::new_v4().to_string();
    own.expected_head = None;
    own.route = "/oauth-recovery".to_owned();
    let SaveOutcome::Saved { receipt: saved } = grant.target(None)?.save(own.clone()).await? else {
        panic!("member draft not committed")
    };
    accounts::set_account_enabled(&owner, site(A), member.account_id(), false).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), true).await?;
    assert!(refresh(site(A), &renewal(&member_pair)).await.is_err());
    assert!(
        grant
            .target(None)?
            .receipt(&own.operation_id)
            .await
            .is_err()
    );
    let member = fixture_principal(site(A), LoginNamespace::Local, "delegated").await;
    let renewed = connect(&member, &request(MCP, "draft:write"), Channel::Mcp).await?;
    assert_eq!(
        renewed.target(None)?.receipt(&own.operation_id).await?,
        Some(saved.clone())
    );
    assert!(
        matches!(renewed.target(None)?.save(own).await?,SaveOutcome::Replayed{receipt} if receipt==saved)
    );
    accounts::set_grants(&owner, site(A), member.account_id(), MEMBER).await?;
    assert!(
        grant
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    let grant = connect(&member, &request(MCP, "content:read"), Channel::Mcp).await?;
    grant.target(None)?.open(&draft.content_id, None).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), false).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), true).await?;
    assert!(
        grant
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    enable(&owner, Scope::Site(a), false).await?;
    enable(&owner, Scope::Site(a), true).await?;
    assert!(
        api.target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    nested
        .target(None)?
        .list(Kind::Post, None, 10, "", "")
        .await?;
    let fresh = connect(&owner, &both, Channel::Mcp).await?;
    conn.query("UPDATE oauth_connections SET expires_at=clock_timestamp() WHERE scope LIKE '%draft:write%'")
        .statement()
        .await?;
    assert!(fresh.target(None)?.save(draft.clone()).await.is_err());
    let fresh = connect(&owner, &both, Channel::Mcp).await?;
    unregister(&owner, Scope::Site(a), "test").await?;
    assert!(
        fresh
            .target(None)?
            .open(&draft.content_id, None)
            .await
            .is_err()
    );
    register(&owner, Scope::Site(a), &client).await?;
    let replacement = connect(&owner, &both, Channel::Mcp).await?;
    assert_eq!(
        replacement
            .target(None)?
            .receipt(&receipt.operation_id)
            .await?,
        None
    );
    unregister(&owner, Scope::Site(a), "test").await?;
    unregister(&control, Scope::Site(b), "test").await?;
    enable(&owner, Scope::Site(a), false).await?;
    enable(&control, Scope::Site(b), false).await?;
    println!("PASS: OAuth PKCE, two sites and channels, scoped draft recovery and live revocation");
    Ok(())
}

async fn network(
    admin: &Principal,
    owner: &Principal,
    client: &Client,
    original: &store::Draft,
    direct: &Access,
) -> Result<()> {
    const NETWORK: &str = "https://control.other.test:8443/control/mcp";
    let c = Scope::Control;
    let a = A.parse::<Uuid>().unwrap();
    let b = B.parse::<Uuid>().unwrap();
    let both = request(NETWORK, "content:read draft:write");
    assert!(enable(owner, c, true).await.is_err());
    assert!(register(admin, c, client).await.is_err());
    enable(admin, c, true).await?;
    register(admin, c, client).await?;
    assert!(consent(owner, &both).await.is_err());
    let req = approved(admin, &both).await?;
    assert!(exchange(site(A), &req).await.is_err());
    let token = exchange(c, &req).await?.access_token;
    assert!(
        Access::authenticate(site(A), Channel::Mcp, &token)
            .await
            .is_err()
    );
    assert!(Access::authenticate(c, Channel::Api, &token).await.is_err());
    let access = Access::authenticate(c, Channel::Mcp, &token).await?;
    assert!(access.target(None).is_err());
    let main = access.target(Some(a))?;
    let sibling = access.target(Some(b))?;
    assert!(
        access
            .target(Some(Uuid::new_v4()))?
            .list(Kind::Post, None, 10, "", "")
            .await
            .is_err()
    );
    assert_eq!(main.receipt(&original.operation_id).await?, None);
    main.open(&original.content_id, None).await?;
    assert!(sibling.open(&original.content_id, None).await.is_err());
    let conn = db::connection("control")?;
    // Change the disposable catalog after consent. No synthetic data store
    // is needed for discovery, and the removed target must fail admission.
    let later = Uuid::new_v4();
    let key = later.to_string();
    db::query!(conn,"INSERT INTO sites(id,public_origin,management_origin,data_pool_id,data_epoch)
        SELECT {key}::uuid,'https://added.example.test','https://manage-added.example.test',data_pool_id,data_epoch FROM sites WHERE id={B}::uuid").statement().await?;
    assert!(access.sites().await?.iter().any(|d| d.site_id == key));
    assert!(direct.target(Some(later)).is_err());
    let removed = access.target(Some(later))?;
    db::query!(conn, "DELETE FROM sites WHERE id={key}::uuid")
        .statement()
        .await?;
    assert!(!access.sites().await?.iter().any(|d| d.site_id == key));
    assert!(removed.receipt(&original.operation_id).await.is_err());
    enable(admin, site(B), false).await?;
    db::query!(conn, "UPDATE sites SET enabled=false WHERE id={B}::uuid")
        .statement()
        .await?;
    assert!(!access.sites().await?.iter().any(|d| d.site_id == B));
    assert!(sibling.list(Kind::Post, None, 10, "", "").await.is_err());
    let mut draft = original.clone();
    draft.operation_id = Uuid::new_v4().to_string();
    draft.content_id = Uuid::new_v4().to_string();
    draft.route = "/network-fixture".into();
    draft.title = "Network fixture".into();
    assert!(sibling.save(draft.clone()).await.is_err());
    db::query!(conn, "UPDATE sites SET enabled=true WHERE id={B}::uuid")
        .statement()
        .await?;
    assert!(access.sites().await?.iter().any(|d| d.site_id == B));
    let SaveOutcome::Saved { receipt } = sibling.save(draft.clone()).await? else {
        panic!("missing network save")
    };
    assert_eq!(main.receipt(&draft.operation_id).await?, None);
    assert_eq!(sibling.receipt(&draft.operation_id).await?, Some(receipt));
    let id = connections(admin).await?[0].id.parse().unwrap();
    assert!(disconnect(owner, id).await.is_err());
    disconnect(admin, id).await?;
    assert!(access.sites().await.is_err());
    assert!(main.open(&original.content_id, None).await.is_err());
    assert!(sibling.save(draft.clone()).await.is_err());
    let reader = connect(admin, &request(NETWORK, "content:read"), Channel::Mcp).await?;
    assert!(reader.target(Some(b))?.save(draft.clone()).await.is_err());
    let writer = connect(admin, &request(NETWORK, "draft:write"), Channel::Mcp).await?;
    let target = writer.target(Some(b))?;
    assert!(target.open(&draft.content_id, None).await.is_err());
    assert!(matches!(
        target.save(draft.clone()).await?,
        SaveOutcome::Replayed { .. }
    ));
    let admin_id = admin.account_id();
    db::query!(
        conn,
        "UPDATE accounts SET administrator=false WHERE id={admin_id}"
    )
    .statement()
    .await?;
    assert!(writer.sites().await.is_err());
    assert!(consent(admin, &both).await.is_err());
    assert!(target.receipt(&draft.operation_id).await.is_err());
    db::query!(
        conn,
        "UPDATE accounts SET administrator=true WHERE id={admin_id}"
    )
    .statement()
    .await?;
    enable(admin, c, false).await?;
    enable(admin, c, true).await?;
    assert!(reader.sites().await.is_err());
    assert!(target.receipt(&draft.operation_id).await.is_err());
    direct
        .target(None)?
        .open(&original.content_id, None)
        .await?;
    unregister(admin, c, &client.client_id).await?;
    enable(admin, c, false).await?;
    enable(admin, site(B), true).await?;
    println!(
        "PASS: Control discovery after grant, disabled and removed targets, direct independence, live role and grant checks, scoped recovery"
    );
    Ok(())
}
