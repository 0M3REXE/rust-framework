use std::sync::{Arc, Mutex};

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, col, values};
use laravel::http::Json;
use laravel::inertia::{ProvidesScrollMetadata, ScrollMetadata};
use laravel::model::{BelongsTo, model};
use laravel::pagination::Paginator;
use laravel::testing::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Author {
    pub id: i64,
    pub name: String,
}

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Book {
    pub id: i64,
    pub author_id: i64,
    pub title: String,
    #[belongs_to]
    pub author: BelongsTo<Author>,
}

#[derive(db::FromRow, Serialize)]
struct Row {
    title: String,
}

fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut connection = ConnectionConfig::new("sqlite::memory:");
            connection.max_connections = 1;
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/books", async || {
                    let books = db::table("books")
                        .select(["title"])
                        .order_by("id")
                        .paginate::<Row>(3)
                        .await?;
                    Ok::<_, laravel::Error>(Json(books))
                });
                route.get("/books/filtered", async || {
                    let books = db::table("books")
                        .select(["title"])
                        .order_by("id")
                        .paginate::<Row>(3)
                        .await?
                        .with_query_string()
                        .appends("view", "grid list");
                    Ok::<_, laravel::Error>(Json(books))
                });
                route.get("/books/models", async || {
                    let books = Book::query()
                        .with(Book::author)
                        .order_by(Book::id.desc())
                        .limit(1)
                        .paginate(2)
                        .page_name("shelf")
                        .await?;
                    Ok::<_, laravel::Error>(Json(books))
                });
                route.get("/books/simple", async || {
                    let books = Book::query().order_by(Book::id).simple_paginate(3).await?;
                    Ok::<_, laravel::Error>(Json(books))
                });
            });
        })
        .create()
}

/// Seven books by two authors, in title order A to G.
async fn seed(app: &Application) {
    app.scope(async || {
        let connection = db::default_connection()?;
        connection
            .schema()
            .create("authors", |table| {
                table.id();
                table.string("name");
            })
            .await?;
        connection
            .schema()
            .create("books", |table| {
                table.id();
                table.big_integer("author_id");
                table.string("title");
            })
            .await?;
        db::table("authors")
            .insert([values! { name: "Ursula" }, values! { name: "Octavia" }])
            .await?;
        let books: Vec<_> = ["A", "B", "C", "D", "E", "F", "G"]
            .into_iter()
            .enumerate()
            .map(|(index, title)| values! { author_id: index as i64 % 2 + 1, title: title })
            .collect();
        db::table("books").insert(books).await?;

        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}

fn titles(page: &Value) -> Vec<&str> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|book| book["title"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_query_reads_its_page_from_the_request_and_links_every_page() {
    let app = app();
    seed(&app).await;

    let page = app.get("/books?page=2&sort=title").await.assert_ok().json();

    assert_eq!(
        page,
        json!({
            "current_page": 2,
            "data": [{ "title": "D" }, { "title": "E" }, { "title": "F" }],
            "first_page_url": "http://localhost/books?page=1",
            "from": 4,
            "last_page": 3,
            "last_page_url": "http://localhost/books?page=3",
            "links": [
                { "url": "http://localhost/books?page=1", "label": "&laquo; Previous", "page": 1, "active": false },
                { "url": "http://localhost/books?page=1", "label": "1", "page": 1, "active": false },
                { "url": "http://localhost/books?page=2", "label": "2", "page": 2, "active": true },
                { "url": "http://localhost/books?page=3", "label": "3", "page": 3, "active": false },
                { "url": "http://localhost/books?page=3", "label": "Next &raquo;", "page": 3, "active": false },
            ],
            "next_page_url": "http://localhost/books?page=3",
            "path": "http://localhost/books",
            "per_page": 3,
            "prev_page_url": "http://localhost/books?page=1",
            "to": 6,
            "total": 7,
        })
    );
}

#[tokio::test]
async fn the_last_page_holds_the_remaining_rows_and_links_no_next_page() {
    let app = app();
    seed(&app).await;

    let page = app.get("/books?page=3").await.assert_ok().json();

    assert_eq!(titles(&page), ["G"]);
    assert_eq!((page["from"].clone(), page["to"].clone()), (json!(7), json!(7)));
    assert_eq!(page["next_page_url"], Value::Null);
    assert_eq!(
        page["links"][4],
        json!({ "url": null, "label": "Next &raquo;", "page": null, "active": false })
    );
}

#[tokio::test]
async fn a_page_that_isnt_a_whole_number_of_at_least_one_is_the_first_page() {
    let app = app();
    seed(&app).await;

    for page in ["0", "-2", "two", "2.5", ""] {
        let response = app.get(&format!("/books?page={page}")).await.assert_ok().json();
        assert_eq!(response["current_page"], 1, "page={page}");
        assert_eq!(titles(&response), ["A", "B", "C"], "page={page}");
    }
}

#[tokio::test]
async fn a_page_past_the_last_page_is_empty() {
    let app = app();
    seed(&app).await;

    let page = app.get("/books?page=9").await.assert_ok().json();

    assert_eq!(titles(&page), Vec::<&str>::new());
    assert_eq!((page["from"].clone(), page["to"].clone()), (Value::Null, Value::Null));
    assert_eq!(page["prev_page_url"], "http://localhost/books?page=8");
}

#[tokio::test]
async fn page_urls_keep_the_query_string_when_asked() {
    let app = app();
    seed(&app).await;

    let page = app
        .get("/books/filtered?filter%5Bauthor%5D=Ursula%20K&page=2&view=table")
        .await
        .assert_ok()
        .json();

    assert_eq!(
        page["next_page_url"],
        "http://localhost/books/filtered?filter%5Bauthor%5D=Ursula%20K&view=grid%20list&page=3"
    );
}

#[tokio::test]
async fn a_model_query_counts_without_its_limit_and_loads_relations_into_the_page() {
    let app = app();
    seed(&app).await;

    let (page, statements) = statements(&app, async || app.get("/books/models?shelf=2&page=4").await.json()).await;

    assert_eq!(titles(&page), ["E", "D"]);
    assert_eq!(page["data"][0]["author"]["name"], "Ursula");
    assert_eq!(page["data"][1]["author"]["name"], "Octavia");
    assert_eq!(page["total"], 7);
    assert_eq!(page["last_page"], 4);
    assert_eq!(page["next_page_url"], "http://localhost/books/models?shelf=3");
    assert_eq!(statements.len(), 3, "count, page, and author queries: {statements:?}");
}

#[tokio::test]
async fn nothing_to_paginate_runs_only_the_count() {
    let app = app();
    seed(&app).await;
    app.scope(async || db::table("books").delete().await).await.unwrap();

    let (page, statements) = statements(&app, async || app.get("/books").await.json()).await;

    assert_eq!(page["data"], json!([]));
    assert_eq!(page["last_page"], 1);
    assert_eq!(page["last_page_url"], "http://localhost/books?page=1");
    assert_eq!(statements.len(), 1, "{statements:?}");
}

#[tokio::test]
async fn a_simple_page_knows_whether_another_page_follows_without_counting() {
    let app = app();
    seed(&app).await;
    app.scope(async || db::table("books").filter(col("title").eq("G")).delete().await)
        .await
        .unwrap();

    let (first, statements) = statements(&app, async || app.get("/books/simple").await.json()).await;
    let last = app.get("/books/simple?page=2").await.json();

    assert_eq!(statements.len(), 1, "{statements:?}");
    assert_eq!(
        first,
        json!({
            "current_page": 1,
            "current_page_url": "http://localhost/books/simple?page=1",
            "data": [
                { "id": 1, "author_id": 1, "title": "A" },
                { "id": 2, "author_id": 2, "title": "B" },
                { "id": 3, "author_id": 1, "title": "C" },
            ],
            "first_page_url": "http://localhost/books/simple?page=1",
            "from": 1,
            "next_page_url": "http://localhost/books/simple?page=2",
            "path": "http://localhost/books/simple",
            "per_page": 3,
            "prev_page_url": null,
            "to": 3,
        })
    );
    assert_eq!(titles(&last), ["D", "E", "F"]);
    assert_eq!(last["next_page_url"], Value::Null);
}

#[test]
fn links_leave_out_the_pages_far_from_the_current_page() {
    let labels = |page: Paginator<()>| {
        let page = serde_json::to_value(page).unwrap();
        let labels: Vec<String> = page["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|link| {
                link["label"]
                    .as_str()
                    .unwrap()
                    .replace(" &raquo;", "")
                    .replace("&laquo; ", "")
            })
            .collect();
        labels.join(" ")
    };
    let page = |current| Paginator::new(Vec::<()>::new(), 200, 10, current);

    assert_eq!(labels(page(10)), "Previous 1 2 ... 7 8 9 10 11 12 13 ... 19 20 Next");
    assert_eq!(labels(page(7)), "Previous 1 2 3 4 5 6 7 8 9 10 ... 19 20 Next");
    assert_eq!(labels(page(8)), "Previous 1 2 ... 5 6 7 8 9 10 11 ... 19 20 Next");
    assert_eq!(labels(page(14)), "Previous 1 2 ... 11 12 13 14 15 16 17 18 19 20 Next");
    assert_eq!(
        labels(page(10).on_each_side(1)),
        "Previous 1 2 ... 9 10 11 ... 19 20 Next"
    );
    assert_eq!(
        labels(Paginator::new(vec![(); 10], 130, 10, 1)),
        "Previous 1 2 3 4 5 6 7 8 9 10 11 12 13 Next"
    );
}

#[test]
fn a_paginator_describes_its_pages_to_inertias_infinite_scroll() {
    let middle = Paginator::new(vec![1, 2], 6, 2, 2).scroll_metadata();
    let last = Paginator::new(vec![5, 6], 6, 2, 3).scroll_metadata();

    assert_eq!(middle, ScrollMetadata::pages("page", 2, 3));
    assert_eq!((last.previous_page, last.next_page), (Some(json!(2)), None));
}

/// The SQL of every query that runs while `run` does.
async fn statements<T>(app: &Application, run: impl AsyncFnOnce() -> T) -> (T, Vec<String>) {
    let statements = Arc::new(Mutex::new(Vec::new()));
    let listening = Arc::new(Mutex::new(true));
    app.scope(async || {
        let statements = Arc::clone(&statements);
        let listening = Arc::clone(&listening);
        db::listen(move |query| {
            if *listening.lock().unwrap() {
                statements.lock().unwrap().push(query.sql.clone());
            }
        });
    })
    .await;
    let result = run().await;
    *listening.lock().unwrap() = false;
    let statements = statements.lock().unwrap().clone();

    (result, statements)
}
