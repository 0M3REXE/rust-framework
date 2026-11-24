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

async fn typed_columns_compare_with_subqueries(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_songs().await?;
        let titles = |condition| Song::query().filter(condition).order_by(Song::id).pluck(Song::title);

        let quiet = db::table("songs").filter(db::col("plays").lt(10)).select(["id"]);
        assert_eq!(titles(Song::id.is_in(quiet)).await?, ["One", "Three"]);
        let average = db::table("songs").select([db::col("plays").avg()]);
        assert_eq!(titles(Song::plays.gt(average)).await?, ["Two", "Four"]);
        let most = db::table("songs").select([db::col("plays").max()]);
        assert_eq!(titles(Song::plays.eq(most)).await?, ["Four"]);

        let quiet_models = Song::query().filter(Song::plays.lt(10)).select_column(Song::id);
        assert_eq!(titles(Song::id.is_in(quiet_models)).await?, ["One", "Three"]);
        let average_models = Song::query().select_column(Song::plays.avg());
        assert_eq!(titles(Song::plays.gt(average_models)).await?, ["Two", "Four"]);
        let most_models = Song::query().select_column(Song::plays.max());
        assert_eq!(titles(Song::plays.eq(most_models)).await?, ["Four"]);
        let least_models = Song::query().select_column(Song::plays.min());
        assert_eq!(titles(Song::plays.eq(least_models)).await?, ["Three"]);
        let quiet_sum = Song::query()
            .filter(Song::plays.lt(10))
            .select_column(Song::plays.sum());
        assert_eq!(titles(Song::plays.eq(quiet_sum)).await?, ["One"]);
        let song_count = Song::query().select_column(Song::id.count());
        assert_eq!(titles(Song::plays.lt(song_count)).await?, ["Three"]);
        let distinct_plays = Song::query().select_column(Song::plays.count_distinct());
        assert_eq!(titles(Song::plays.lt(distinct_plays)).await?, ["Three"]);

        Ok(())
    })
    .await
}

/// A union of model queries plucks from its combined rows, after its ordering, limit, and offset.
async fn unions_of_model_queries_pluck_typed_columns(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        let ids = create_songs().await?;
        let union = || {
            db::union([
                Song::query().filter(Song::plays.ge(50)),
                Song::query().filter(Song::title.eq("Three")),
            ])
        };

        let titles = union().order_by(Song::plays.desc()).pluck(Song::title).await?;
        assert_eq!(titles, ["Four", "Two", "Three"]);
        let plays = union().order_by(Song::id).offset(1).limit(1).pluck(Song::plays).await?;
        assert_eq!(plays, [0]);
        let first = union().order_by(Song::id.desc()).value(Song::id).await?;
        assert_eq!(first, Some(ids[3]));
        let repeated = db::union_all([
            Song::query().filter(Song::plays.eq(5)),
            Song::query().filter(Song::plays.lt(10)),
        ])
        .order_by(Song::id)
        .pluck(Song::title)
        .await?;
        assert_eq!(repeated, ["One", "One", "Three"], "union_all keeps duplicate rows");

        Ok(())
    })
    .await
}

/// The ordering of a union applies to its combined rows, where a typed column's table no longer exists.
async fn unions_of_model_queries_order_by_typed_columns(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        let ids = create_songs().await?;
        let union = db::union([
            Song::query().filter(Song::plays.ge(50)),
            Song::query().filter(Song::title.eq("Three")),
        ]);

        let songs = union.order_by(Song::id.desc()).get().await?;
        assert_eq!(
            songs.iter().map(|song| song.id).collect::<Vec<_>>(),
            [ids[3], ids[2], ids[1]]
        );

        let songs = db::union_all([
            Song::query().filter(Song::plays.eq(5)),
            Song::query().filter(Song::plays.eq(70)),
        ])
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

#[model]
pub struct Album {
    pub id: i64,
    pub name: String,
}

/// PostgreSQL and MySQL reject `select *` from a grouped join, whose joined columns aren't grouped.
async fn grouped_model_queries_check_existence(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        let connection = db::default_connection()?;
        connection
            .schema()
            .create("albums", |table| {
                table.id();
                table.string("name");
            })
            .await?;
        connection
            .schema()
            .create("tracks", |table| {
                table.id();
                table.big_integer("album_id");
            })
            .await?;
        let red = create!(Album { name: "Red" }).await?;
        let blue = create!(Album { name: "Blue" }).await?;
        db::table("tracks")
            .insert([
                db::values! { album_id: red.id },
                db::values! { album_id: red.id },
                db::values! { album_id: blue.id },
            ])
            .await?;
        let with_tracks = |count: i64| {
            Album::query()
                .join("tracks", db::col("tracks.album_id").eq(db::col("albums.id")))
                .group_by([Album::id])
                .having(db::col("tracks.id").count().ge(count))
        };

        assert!(with_tracks(2).exists().await?);
        assert!(!with_tracks(3).exists().await?);
        assert_eq!(with_tracks(2).count().await?, 1);

        Ok(())
    })
    .await
}

on_each_database! {
    typed_columns_compare_with_subqueries => "laravel_model_subqueries",
    unions_of_model_queries_pluck_typed_columns => "laravel_model_union_pluck",
    grouped_model_queries_check_existence => "laravel_model_grouped_exists",
    unions_of_model_queries_order_by_typed_columns => "laravel_model_union_orders",
}
