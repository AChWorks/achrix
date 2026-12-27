// SPDX-License-Identifier: MPL-2.0
//! Independent disposable-fixture observer. Never use this connection for
//! application requests or transaction-admission assertions.
use app::config::topology::{Scope, database_connection};
use laravel::{
    Error, Result,
    config::database::Source,
    db::{self, Connection},
};

pub fn fixture_connection(scope: Scope) -> Result<Connection> {
    let connection = database_connection(scope)?;
    let Scope::Site(site) = scope else {
        return Ok(connection);
    };
    let mut config = connection.configuration().clone();
    let Source::Url(ref mut dsn) = config.source else {
        return Err(Error::msg("Expected disposable PostgreSQL URL"));
    };
    let mut url = url::Url::parse(dsn).map_err(|_| Error::msg("Invalid fixture URL"))?;
    url.query_pairs_mut()
        .append_pair("options", &format!("-c achrix.site_id={site}"));
    *dsn = url.to_string();
    config.max_connections = 1;
    db::manager().connect(config)
}
