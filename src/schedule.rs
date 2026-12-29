// SPDX-License-Identifier: MPL-2.0
//! Installation-owned, one-shot post publication. The Control database
//! indexes due intents. The site retains its articles and publication journal.
use crate::{
    accounts::{self,Principal,ScheduledAuthority,SiteCapability,oauth::SiteAccess},
    config::topology::{Scope,parse_id}, editorial::store::invalid, publication::store,
    sites::data::Data,
};
use laravel::{Result,Error,db};
use schemars::JsonSchema;
use serde::{Serialize,Deserialize};
use serde_json::{Value,json};
use uuid::Uuid;
mod runner;
pub(crate) use runner::start;

#[derive(JsonSchema,Serialize,Deserialize,Clone,db::FromRow)]
pub(crate) struct Schedule{
    schedule_id:String,
    content_id:String,
    revision_id:String,
    title:String,
    local_time:String,
    time_zone:String,
    publish_at:String,
    state:String,
    error:Option<String>,
    public_url:Option<String>,
}
#[derive(JsonSchema,Serialize)]
pub(crate) struct Page{
    time_zone:String,
    items:Vec<Schedule>,
    next:Option<String>,
}
#[derive(JsonSchema,Serialize)]
pub(crate) struct Zones{zones:Vec<String>}
#[derive(JsonSchema,Serialize,Deserialize)]
pub(crate) struct Zone{time_zone:String}

#[derive(JsonSchema,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    content_id:Option<String>,
    /// Include a specific schedule even after confirmation or cancellation.
    schedule_id:Option<String>,
    after:Option<String>,
}
#[derive(JsonSchema,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ZoneList{}
#[derive(JsonSchema,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetZone{
    operation_id:String, expected_zone:String,time_zone:String,
}
#[derive(JsonSchema,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Save{
    operation_id:String,
    content_id:String,
    revision_id:String,
    /// Current schedule UUID when rescheduling, null for a new schedule.
    expected_schedule:Option<String>,
    /// Site-local Gregorian YYYY-MM-DDTHH:mm, without an offset.
    local_time:String,
    /// IANA time zone from schedule_list. Stored with this exact instant.
    time_zone:String,
}
#[derive(JsonSchema,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cancel{
    operation_id:String,content_id:String,expected_schedule:String,
}
#[derive(JsonSchema,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishNow{
    operation_id:String,content_id:String,expected_schedule:String,
}

macro_rules! entrypoints {
    ($($op:ident ($input:ident) -> $output:ident;)+)=>{
        $(impl $input{
            pub(crate) async fn run(self,a:SiteAccess<'_>)->Result<$output>{
                let (actor,site)=a.schedule_target();
                self.execute(actor,site).await
            }
        })+
        pub(crate) async fn panel(actor:&Principal,site:Uuid,name:&str,input:Value)->Result<Value>{
            match name{
                $(stringify!($op)=>{
                    let body:$input=serde_json::from_value(input).map_err(|_|invalid("invalid_schedule"))?;
                    Ok(serde_json::to_value(body.execute(actor,site).await?)?)
                })+
                _=>Err(laravel::abort(404))
            }
        }
    }
}
entrypoints!{
    schedule_list(List)->Page;
    schedule_zones(ZoneList)->Zones;
    schedule_timezone(SetZone)->Zone;
    schedule_save(Save)->Schedule;
    schedule_cancel(Cancel)->Schedule;
    schedule_publish_now(PublishNow)->Schedule;
}

fn conflict()->Error{laravel::abort_with(409,"schedule_conflict")}
fn id(raw:&str)->Result<String>{Ok(parse_id(raw).map_err(|_|invalid("invalid_identity"))?.to_string())}
async fn authorize(actor:&Principal,site:Uuid)->Result<()>{
    accounts::admit_site_mutation(actor,site,SiteCapability::PublishContent).await
}

async fn zone(conn:&db::Connection,site:&str)->Result<String>{
    db::query!(conn,"SELECT publication_zone FROM sites WHERE id={site}::uuid AND enabled")
        .scalar::<String>().await?.ok_or_else(||laravel::abort(404))
}

impl ZoneList{
    async fn execute(self,actor:&Principal,site:Uuid)->Result<Zones>{
        authorize(actor,site).await?;
        #[derive(db::FromRow)] struct Name{name:String}
        let zones:Vec<Name>=db::connection("control")?.query(
            "SELECT name FROM pg_timezone_names WHERE name NOT LIKE 'posix/%' AND name NOT LIKE 'right/%' ORDER BY name"
        ).select_as().await?;
        Ok(Zones{zones:zones.into_iter().map(|z|z.name).collect()})
    }
}
// Never expose a draft title under a publish-only grant. Read titles in
// one scoped query from the corresponding immutable revisions.
async fn titles(actor:&Principal,site:Uuid,items:&mut [Schedule])->Result<()>{
    if items.is_empty(){return Ok(())}
    #[derive(db::FromRow)] struct Title{id:String,title:String}
    let ids=serde_json::to_value(items.iter().map(|s|&s.revision_id).collect::<Vec<_>>())?;
    let rows:Vec<Title>=accounts::read_site(actor,site,SiteCapability::ReadContent,async |conn|{
        db::query!(conn,"SELECT id::text AS id,title FROM editorial_revisions WHERE id IN (
            SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))").select_as().await
    }).await?;
    let mut map=rows.into_iter().map(|r|(r.id,r.title)).collect::<std::collections::BTreeMap<_,_>>();
    for i in items{i.title=map.remove(&i.revision_id).unwrap_or_default();}
    Ok(())
}

async fn rows(conn:&db::Connection,site:&str,content:Option<&str>,schedule:Option<&str>,after:Option<&str>)->Result<Vec<Schedule>>{
    db::query!(conn,r#"SELECT id::text AS schedule_id,content_id::text AS content_id,revision_id::text AS revision_id,
       ''::text AS title,local_time,time_zone,to_char(scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS publish_at,
       state,error,public_url FROM scheduled_posts WHERE site_id={site}::uuid
       AND ({content}::uuid IS NULL OR content_id={content}::uuid)
       AND (CASE WHEN {schedule}::uuid IS NULL THEN state IN ('scheduled','attention','processing') ELSE id={schedule}::uuid END)
       AND ({after}::uuid IS NULL OR (scheduled_at,id)>(SELECT scheduled_at,id FROM scheduled_posts WHERE site_id={site}::uuid AND id={after}::uuid))
       ORDER BY scheduled_at,id LIMIT 26"#).select_as().await
}
impl List{
    async fn execute(self,actor:&Principal,site:Uuid)->Result<Page>{
        authorize(actor,site).await?;
        accounts::authorize_site(actor,site,SiteCapability::ReadContent).await?;
        let conn=db::connection("control")?;
        let key=site.to_string();
        let time_zone=zone(&conn,&key).await?;
        let mut items=rows(&conn,&key,self.content_id.as_deref().map(id).transpose()?.as_deref(),
            self.schedule_id.as_deref().map(id).transpose()?.as_deref(),
            self.after.as_deref().map(id).transpose()?.as_deref()).await?;
        let next=if items.len()>25{items.pop();items.last().map(|s|s.schedule_id.clone())}else{None};
        titles(actor,site,&mut items).await?;
        Ok(Page{time_zone,items,next})
    }
}

