//! Model queries in shapes that combine several queries, on each database.

use crate::support::on_each_database;
use laravel::config::database::ConnectionConfig;
use laravel::db;
use laravel::model::{create, model};
use laravel::testing::prelude::*;

#[model]
pub struct Song {
    pub id: i64,
    pub title: String,
    pub plays: i64,
}

fn app(connection: ConnectionConfig) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .create()
}

async fn create_songs() -> laravel::Result<Vec<i64>> {
    db::default_connection()?
        .schema()
        .create("songs", |table| {
            table.id();
            table.string("title");
            table.big_integer("plays");
        })
        .await?;
    let mut ids = Vec::new();
    for (title, plays) in [("One", 5), ("Two", 50), ("Three", 0), ("Four", 70)] {
        ids.push(create!(Song { title, plays }).await?.id);
    }

    Ok(ids)
}

/// The ordering of a union applies to its combined rows, where a typed column's table no longer exists.
async fn unions_of_model_queries_order_by_typed_columns(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        let ids = create_songs().await?;
        let union = Song::query()
            .filter(Song::plays.ge(50))
            .union(Song::query().filter(Song::title.eq("Three")));

        let songs = union.order_by(Song::id.desc()).get().await?;
        assert_eq!(
            songs.iter().map(|song| song.id).collect::<Vec<_>>(),
            [ids[3], ids[2], ids[1]]
        );

        let songs = Song::query()
            .filter(Song::plays.eq(5))
            .union_all(Song::query().filter(Song::plays.eq(70)))
            .latest(Song::plays)
            .get()
            .await?;
        assert_eq!(
            songs.iter().map(|song| song.title.as_str()).collect::<Vec<_>>(),
            ["Four", "One"]
        );

        Ok(())
    })
    .await
}

on_each_database! {
    unions_of_model_queries_order_by_typed_columns => "omega_model_union_orders",
}
