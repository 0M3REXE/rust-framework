use crate::support::on_each_database;
use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, col, values};

fn app(connection: ConnectionConfig) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .create()
}

async fn orders() -> laravel::Result<()> {
    db::default_connection()?
        .schema()
        .create("orders", |table| {
            table.id();
            table.string("status");
            table.integer("total");
        })
        .await?;
    db::table("orders")
        .insert([
            values! { status: "paid", total: 100 },
            values! { status: "paid", total: 250 },
            values! { status: "refunded", total: 40 },
            values! { status: "paid", total: 100 },
        ])
        .await?;

    Ok(())
}

async fn count_reads_the_rows_a_query_with_having_but_no_grouping_returns(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        orders().await?;
        let totals = db::table("orders")
            .select([col("total").sum().alias("revenue")])
            .having(col("total").sum().gt(400));

        assert_eq!(totals.pluck::<i64>("revenue").await?, [490]);
        assert_eq!(totals.count().await?, 1);
        let none = totals.clone().unordered().having(col("total").sum().gt(1000));
        assert_eq!(none.count().await?, 0);

        Ok(())
    })
    .await
}

on_each_database! {
    count_reads_the_rows_a_query_with_having_but_no_grouping_returns => "omega_aggregates_having",
}
