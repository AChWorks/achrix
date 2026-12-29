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
    let Scope::Site(id) = actor.scope() else {
        unreachable!()
    };
    let token = exchange(id, &approved(actor, req).await?).await?;
    Access::authenticate(id, channel, &token.access_token).await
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
    assert!(register(&owner, a, &client).await.is_err());
    assert!(enable(&owner, b, true).await.is_err());
    enable(&owner, a, true).await?;
    enable(&control, b, true).await?;
    assert!(consent(&owner, &both).await.is_err());
    register(&owner, a, &client).await?;
    register(&control, b, &client).await?;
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
    assert!(exchange(a, &cancelled).await.is_err());
    let mut req = approved(&owner, &both).await?;
    assert!(exchange(b, &req).await.is_err());
    req.resource = API.into();
    assert!(exchange(a, &req).await.is_err());
    req.resource = MCP.into();
    req.code_verifier = "a".repeat(43);
    assert!(exchange(a, &req).await.is_err());
    req.code_verifier = VERIFIER.into();
    let token = exchange(a, &req).await?.access_token;
    assert!(Access::authenticate(b, Channel::Mcp, &token).await.is_err());
    assert!(Access::authenticate(a, Channel::Api, &token).await.is_err());
    let stale = Access::authenticate(a, Channel::Mcp, &token).await?;
    assert!(exchange(a, &req).await.is_err());
    assert!(stale.list(Kind::Post, None, 10, "", "").await.is_err());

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
    assert!(reader.save(draft.clone()).await.is_err());
    assert!(writer.list(Kind::Post, None, 10, "", "").await.is_err());
    let SaveOutcome::Saved { receipt } = writer.save(draft.clone()).await? else {
        panic!("not saved")
    };
    assert!(writer.open(&draft.content_id, None).await.is_err());
    assert!(reader.receipt(&draft.operation_id).await.is_err());
    assert_eq!(
        writer.receipt(&draft.operation_id).await?,
        Some(receipt.clone())
    );
    assert_eq!(api.receipt(&draft.operation_id).await?, None);
    assert_eq!(store::receipt(&owner, a, &draft.operation_id).await?, None);
    assert_eq!(
        reader
            .list(Kind::Post, None, 10, "آزمایش", "")
            .await?
            .items
            .len(),
        1
    );
    assert_eq!(
        api.open(&draft.content_id, Some(&receipt.revision_id))
            .await?
            .title,
        draft.title
    );
    let nested = connect(&sibling, &request(NESTED, "content:read"), Channel::Mcp).await?;
    assert!(nested.open(&draft.content_id, None).await.is_err());
    assert!(matches!(
        writer.save(draft.clone()).await?,
        SaveOutcome::Replayed { .. }
    ));
    draft.title = "Changed".into();
    assert!(matches!(
        writer.save(draft.clone()).await?,
        SaveOutcome::OperationConflict
    ));
    draft.operation_id = Uuid::new_v4().to_string();
    assert!(matches!(
        writer.save(draft.clone()).await?,
        SaveOutcome::HeadConflict
    ));
    draft.expected_head = Some(receipt.revision_id.clone());
    draft.document["attrs"] = json!({"featuredImage":{"mediaId":Uuid::new_v4(),"sourceRevision":Uuid::new_v4(),"alt":"Test"}});
    let err = writer.save(draft.clone()).await.unwrap_err();
    assert_eq!(err.status().as_u16(), 403);
    draft.document = store::new_document();
    let conn = db::connection("control")?;
    let mine = connections(&owner).await?;
    assert_eq!(mine.len(), 3);
    assert!(mine.iter().all(|c| !c.pending));
    assert_eq!(connections(&sibling).await?.len(), 1);
    let id = mine
        .iter()
        .find(|c| c.draft_edit && !c.content_read)
        .unwrap()
        .id
        .parse()
        .unwrap();
    assert!(disconnect(&sibling, id).await.is_err());
    disconnect(&owner, id).await?;
    assert!(writer.receipt(&receipt.operation_id).await.is_err());
    assert!(writer.save(draft.clone()).await.is_err());
    let reconnected = connect(&owner, &both, Channel::Mcp).await?;
    assert_eq!(
        reconnected.receipt(&receipt.operation_id).await?,
        Some(receipt.clone())
    );
    let twin = connect(&owner, &both, Channel::Mcp).await?;
    let same = draft.clone();
    let other = laravel::task::spawn(async move { twin.save(same).await });
    let first = reconnected.save(draft.clone()).await?;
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
    let grant = connect(&member, &request(MCP, "content:read"), Channel::Mcp).await?;
    grant.open(&draft.content_id, None).await?;
    accounts::set_grants(&owner, site(A), member.account_id(), EDITOR).await?;
    assert!(grant.open(&draft.content_id, None).await.is_err());
    assert!(grant.save(draft.clone()).await.is_err());
    let grant = connect(&member, &request(MCP, "draft:write"), Channel::Mcp).await?;
    assert_eq!(grant.receipt(&receipt.operation_id).await?, None);
    let mut own = draft.clone();
    own.operation_id = Uuid::new_v4().to_string();
    own.content_id = Uuid::new_v4().to_string();
    own.expected_head = None;
    own.route = "/oauth-recovery".to_owned();
    let SaveOutcome::Saved { receipt: saved } = grant.save(own.clone()).await? else {
        panic!("member draft not committed")
    };
    accounts::set_account_enabled(&owner, site(A), member.account_id(), false).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), true).await?;
    assert!(grant.receipt(&own.operation_id).await.is_err());
    let member = fixture_principal(site(A), LoginNamespace::Local, "delegated").await;
    let renewed = connect(&member, &request(MCP, "draft:write"), Channel::Mcp).await?;
    assert_eq!(
        renewed.receipt(&own.operation_id).await?,
        Some(saved.clone())
    );
    assert!(matches!(renewed.save(own).await?,SaveOutcome::Replayed{receipt} if receipt==saved));
    accounts::set_grants(&owner, site(A), member.account_id(), MEMBER).await?;
    assert!(grant.open(&draft.content_id, None).await.is_err());
    let grant = connect(&member, &request(MCP, "content:read"), Channel::Mcp).await?;
    grant.open(&draft.content_id, None).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), false).await?;
    accounts::set_account_enabled(&owner, site(A), member.account_id(), true).await?;
    assert!(grant.open(&draft.content_id, None).await.is_err());
    enable(&owner, a, false).await?;
    enable(&owner, a, true).await?;
    assert!(api.open(&draft.content_id, None).await.is_err());
    nested.list(Kind::Post, None, 10, "", "").await?;
    let fresh = connect(&owner, &both, Channel::Mcp).await?;
    conn.query("UPDATE oauth_connections SET expires_at=clock_timestamp() WHERE draft_edit")
        .statement()
        .await?;
    assert!(fresh.save(draft.clone()).await.is_err());
    let fresh = connect(&owner, &both, Channel::Mcp).await?;
    unregister(&owner, a, "test").await?;
    assert!(fresh.open(&draft.content_id, None).await.is_err());
    register(&owner, a, &client).await?;
    let replacement = connect(&owner, &both, Channel::Mcp).await?;
    assert_eq!(replacement.receipt(&receipt.operation_id).await?, None);
    unregister(&owner, a, "test").await?;
    unregister(&control, b, "test").await?;
    enable(&owner, a, false).await?;
    enable(&control, b, false).await?;
    println!("PASS: OAuth PKCE, two sites and channels, scoped draft recovery and live revocation");
    Ok(())
}
