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

async fn aggregates_of_derived_queries_read_qualified_columns_inside_expressions(
    app: Application,
) -> laravel::Result<()> {
    app.scope(async || {
        orders().await?;
        let distinct = db::table("orders").select(["orders.total"]).distinct();

        assert_eq!(distinct.sum::<i64>("orders.total").await?, Some(390));
        assert_eq!(distinct.sum::<i64>(col("orders.total") * 2).await?, Some(780));
        let first_two = db::table("orders").order_by("orders.id").limit(2);
        assert_eq!(
            first_two.max::<i64>(col("orders.total") - col("orders.id")).await?,
            Some(248)
        );

        Ok(())
    })
    .await
}

async fn aggregates_of_a_union_read_its_rows_when_its_first_query_is_grouped(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        orders().await?;
        let per_status = || {
            db::table("orders")
                .select(("status", col("total").sum().alias("revenue")))
                .group_by(["status"])
        };
        let union = db::union_all([
            per_status(),
            db::table("orders")
                .select(["status", "total"])
                .filter(col("total").lt(50)),
        ]);

        assert_eq!(union.count().await?, 3);
        assert_eq!(union.sum::<i64>("revenue").await?, Some(530));
        assert_eq!(union.max::<i64>("revenue").await?, Some(450));
        assert!(
            per_status().sum::<i64>("revenue").await.is_err(),
            "a grouped query still can't aggregate"
        );

        Ok(())
    })
    .await
}

async fn aggregates_of_a_union_read_columns_any_member_qualifies(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        orders().await?;
        let union = db::union_all([
            db::table("orders as paid")
                .select(["paid.total"])
                .filter(col("paid.status").eq("paid")),
            db::table("orders as refunded")
                .select(["refunded.total"])
                .filter(col("refunded.status").eq("refunded")),
        ]);

        assert_eq!(union.sum::<i64>("refunded.total").await?, Some(490));
        assert_eq!(union.max::<i64>(col("paid.total") * 2).await?, Some(500));

        Ok(())
    })
    .await
}

async fn queries_order_by_a_subquerys_value(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        orders().await?;
        let peers = || {
            db::table("orders as peers")
                .select([col("*").count()])
                .filter(col("peers.status").eq(col("orders.status")))
        };

        let rarest_first = db::table("orders").order_by(peers().asc()).order_by(col("id").desc());
        assert_eq!(rarest_first.pluck::<i64>("id").await?, [3, 4, 2, 1]);
        let commonest_first = db::table("orders").order_by(peers().desc()).order_by("id");
        assert_eq!(commonest_first.pluck::<i64>("id").await?, [1, 2, 4, 3]);

        Ok(())
    })
    .await
}

on_each_database! {
    count_reads_the_rows_a_query_with_having_but_no_grouping_returns => "laravel_aggregates_having",
    aggregates_of_derived_queries_read_qualified_columns_inside_expressions => "laravel_aggregates_derived",
    aggregates_of_a_union_read_its_rows_when_its_first_query_is_grouped => "laravel_aggregates_union",
    aggregates_of_a_union_read_columns_any_member_qualifies => "laravel_aggregates_union_qualified",
    queries_order_by_a_subquerys_value => "laravel_aggregates_subquery_order",
}
