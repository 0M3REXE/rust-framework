//! Model writes and relation loading on each database. Eager loading builds window functions,
//! joins, grouped counts, and correlated subqueries, whose SQL differs by database.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, col};
use laravel::model::{BelongsTo, BelongsToMany, HasMany, HasOne, Relation, create, model, update};
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::{Sometimes, Valid};
use serde_json::json;

#[model]
#[derive(Clone, Debug)]
pub struct Team {
    #[key]
    pub uuid: Uuid,
    pub name: String,
    #[has_many(foreign_key = "team_uuid", local_key = "uuid")]
    pub members: HasMany<Member>,
    #[has_one(foreign_key = "team_uuid", local_key = "uuid")]
    pub captain: HasOne<Option<Member>>,
    #[belongs_to_many(parent_column = "team_uuid", related_column = "label_code")]
    pub labels: BelongsToMany<Label>,
}

#[model]
#[derive(Clone, Debug)]
pub struct Member {
    pub id: i64,
    pub team_uuid: Uuid,
    pub name: String,
    #[default]
    pub points: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[belongs_to(foreign_key = "team_uuid")]
    pub team: BelongsTo<Team>,
}

#[model]
#[derive(Clone, Debug)]
pub struct Label {
    #[key]
    pub code: String,
    pub name: String,
}

#[model]
#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    #[belongs_to(foreign_key = "parent_id")]
    pub parent: BelongsTo<Option<Node>>,
    #[has_many(foreign_key = "parent_id")]
    pub children: HasMany<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize, db::Enum)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Urgent,
    High,
    Medium,
    Low,
}

#[model]
#[derive(Clone, Debug)]
pub struct Ticket {
    pub id: i64,
    pub priority: Priority,
}

#[model]
#[derive(Clone, Debug)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    pub bio: Option<String>,
}

#[laravel::form(fills = Profile)]
#[validate(anyone)]
pub struct EditProfile {
    #[validate(required, max_length = 20)]
    pub name: Sometimes<String>,
    #[validate(max_length = 20)]
    pub bio: Sometimes<Option<String>>,
}

fn app(connection: ConnectionConfig) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/profiles", store_profile);
                route.patch("/profiles/{profile}", edit_profile);
            });
        })
        .create()
}

async fn store_profile(Valid(input): Valid<EditProfile>) -> laravel::Result<String> {
    let profile = Profile::create().fill(input).await?;

    Ok(profile.id.to_string())
}

async fn edit_profile(mut profile: Profile, Valid(input): Valid<EditProfile>) -> laravel::Result<&'static str> {
    update!(profile { ..input }).await?;

    Ok("saved")
}

async fn create_tables() -> laravel::Result<()> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("teams", |table| {
            table.uuid("uuid").primary();
            table.string("name").unique();
        })
        .await?;
    connection
        .schema()
        .create("members", |table| {
            table.id();
            table.uuid("team_uuid");
            table.string("name");
            table.big_integer("points").default(0);
            table.timestamps();
        })
        .await?;
    connection
        .schema()
        .create("labels", |table| {
            table.string("code").primary();
            table.string("name");
        })
        .await?;
    connection
        .schema()
        .create("label_team", |table| {
            table.uuid("team_uuid");
            table.string("label_code");
            table.boolean("pinned").default(false);
            table.unique(["team_uuid", "label_code"]);
        })
        .await?;
    connection
        .schema()
        .create("nodes", |table| {
            table.id();
            table.big_integer("parent_id").nullable();
            table.string("name");
        })
        .await?;
    connection
        .schema()
        .create("tickets", |table| {
            table.id();
            table.string("priority");
        })
        .await?;
    connection
        .schema()
        .create("profiles", |table| {
            table.id();
            table.string("name");
            table.string("bio").nullable();
        })
        .await?;

    Ok(())
}

fn names<'a>(models: impl IntoIterator<Item = &'a Member>) -> Vec<&'a str> {
    models.into_iter().map(|member| member.name.as_str()).collect()
}

async fn contract(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;

        let red = create!(Team {
            name: "Red",
            members: [Member { name: "Ann" }, Member { name: "Bob" }, Member { name: "Cy" }],
        })
        .await?;
        let blue = create!(Team {
            name: "Blue",
            members: [Member { name: "Dee" }],
        })
        .await?;
        let rust = create!(Label {
            code: "rs",
            name: "Rust"
        })
        .await?;
        let php = create!(Label {
            code: "php",
            name: "PHP"
        })
        .await?;
        assert_eq!(
            (blue.name.as_str(), rust.code.as_str()),
            ("Blue", "rs"),
            "creates read generated and given keys back"
        );

        let linked = red.labels().sync([&rust, &php]).await?;
        assert_eq!(linked.attached, ["rs", "php"]);
        blue.labels().attach(&rust).await?;
        red.labels()
            .update_join_row(&rust, db::values! { pinned: true })
            .await?;

        let teams = Team::query()
            .with(Team::members.query(|members| members.order_by(Member::name.desc()).limit(2)))
            .with(Team::labels.query(|labels| labels.order_by(Label::name).limit(1)))
            .with(Team::captain)
            .with_count(Team::labels.query(|labels| labels.filter(col("label_team.pinned").eq(true))))
            .order_by(Team::name)
            .get()
            .await?;
        let loaded: Vec<(Vec<&str>, Vec<&str>, u64, bool)> = teams
            .iter()
            .map(|team| {
                (
                    names(&team.members),
                    team.labels.iter().map(|label| label.name.as_str()).collect(),
                    team.labels.count(),
                    team.captain.is_some(),
                )
            })
            .collect();
        assert_eq!(
            loaded,
            [
                (vec!["Dee"], vec!["Rust"], 0, true),
                (vec!["Cy", "Bob"], vec!["PHP"], 1, true)
            ],
            "limits apply to each team, and the count reads the join table"
        );

        let members = Member::query()
            .with(Member::team.with(Team::labels))
            .order_by(Member::id)
            .get()
            .await?;
        let teams: Vec<(&str, usize)> = members
            .iter()
            .map(|member| (member.team.name.as_str(), member.team.labels.len()))
            .collect();
        assert_eq!(teams, [("Red", 2), ("Red", 2), ("Red", 2), ("Blue", 1)]);

        let labelled = Team::query()
            .has_where(Team::labels, Label::name.eq("PHP"))
            .pluck(Team::name)
            .await?;
        assert_eq!(labelled, ["Red"]);

        let root = create!(Node { name: "Root" }).await?;
        let child = create!(root.children() { name: "Child" }).await?;
        create!(child.children() { name: "Leaf" }).await?;
        let grandparents = Node::query()
            .has_where(Node::children, Node::children.exists())
            .pluck(Node::name)
            .await?;
        assert_eq!(grandparents, ["Root"]);
        let nodes = Node::query()
            .with(Node::parent.with(Node::parent))
            .with_count(Node::children)
            .order_by(Node::id)
            .get()
            .await?;
        let tree: Vec<(Option<&str>, u64)> = nodes
            .iter()
            .map(|node| {
                (
                    node.parent.as_ref().map(|parent| parent.name.as_str()),
                    node.children.count(),
                )
            })
            .collect();
        assert_eq!(tree, [(None, 1), (Some("Root"), 1), (Some("Child"), 0)]);

        let mut ann = members[0].clone();
        update!(ann { team: &blue, points += 3 }).await?;
        let stored = Member::find_or_fail(ann.id).await?;
        assert_eq!((stored.team_uuid, stored.points), (blue.uuid, 3));

        let found = Team::first_or_create(Team::name.eq("Red"), create!(Team { .. })).await?;
        assert_eq!(found.uuid, red.uuid);
        let green = Team::update_or_create(Team::name.eq("Green"), create!(Team { .. })).await?;
        Label::upsert(
            [
                create!(Label {
                    code: "rs",
                    name: "Rustlang"
                }),
                create!(Label {
                    code: "zig",
                    name: "Zig"
                }),
            ],
            [Label::code],
            [Label::name],
        )
        .await?;
        let codes = Label::query().order_by(Label::code).pluck(Label::name).await?;
        assert_eq!(codes, ["PHP", "Rustlang", "Zig"]);

        let toggled = green.labels().toggle(["zig".to_owned(), "rs".to_owned()]).await?;
        assert_eq!(toggled.attached, ["zig", "rs"]);
        let synced = green.labels().sync(["php".to_owned(), "rs".to_owned()]).await?;
        assert_eq!(
            (synced.attached, synced.detached),
            (vec!["php".to_owned()], vec!["zig".to_owned()])
        );
        assert_eq!(red.labels().detach([&rust, &php]).await?, 2);

        assert_eq!(Team::destroy([blue.uuid]).await?, 1);
        assert_eq!(Team::query().count().await?, 2);

        use Priority::{High, Low, Medium, Urgent};
        for priority in [Low, Urgent, Medium, High, Urgent] {
            db::table("tickets").insert(db::values! { priority: priority }).await?;
        }
        let tickets = Ticket::query()
            .in_order_of(Ticket::priority, [Urgent, High])
            .order_by(Ticket::id)
            .get()
            .await?;
        let ordered: Vec<(i64, Priority)> = tickets.iter().map(|ticket| (ticket.id, ticket.priority)).collect();
        assert_eq!(ordered, [(2, Urgent), (5, Urgent), (4, High), (1, Low), (3, Medium)]);
        let ids: Vec<i64> = db::table("tickets")
            .in_order_of("priority", [Medium])
            .order_by("id")
            .pluck("id")
            .await?;
        assert_eq!(ids, [3, 1, 2, 4, 5]);

        Ok(())
    })
    .await
}

async fn profile(app: &Application, id: i64) -> laravel::Result<(String, Option<String>)> {
    app.scope(async || {
        let profile = Profile::find_or_fail(id).await?;
        Ok((profile.name, profile.bio))
    })
    .await
}

/// A `Sometimes` field fills its column only when the request sends it, and a sent `null` clears it.
async fn sometimes_contract(app: Application) -> laravel::Result<()> {
    app.scope(async || create_tables().await).await?;
    app.post("/profiles")
        .json(json!({ "name": "Taylor", "bio": "Builds Laravel" }))
        .await
        .assert_ok()
        .assert_see("1");

    let saved = [
        (
            json!({ "name": "Taylor Otwell" }),
            ("Taylor Otwell", Some("Builds Laravel")),
        ),
        (json!({}), ("Taylor Otwell", Some("Builds Laravel"))),
        (json!({ "bio": "Builds Rust" }), ("Taylor Otwell", Some("Builds Rust"))),
        (json!({ "bio": null }), ("Taylor Otwell", None)),
        (json!({ "name": "Taylor", "bio": "Back" }), ("Taylor", Some("Back"))),
    ];
    for (body, (name, bio)) in saved {
        app.patch("/profiles/1")
            .json(&body)
            .await
            .assert_ok()
            .assert_see("saved");
        assert_eq!(
            profile(&app, 1).await?,
            (name.to_owned(), bio.map(str::to_owned)),
            "after PATCH {body}"
        );
    }

    app.patch("/profiles/1")
        .form([("name", "Taylor Otwell")])
        .await
        .assert_ok();
    assert_eq!(
        profile(&app, 1).await?,
        ("Taylor Otwell".to_owned(), Some("Back".to_owned())),
        "a form without the field keeps the column"
    );
    app.patch("/profiles/1")
        .form([("name", "Taylor"), ("bio", "")])
        .await
        .assert_ok();
    assert_eq!(
        profile(&app, 1).await?,
        ("Taylor".to_owned(), None),
        "an empty text input arrives as null and clears the column"
    );

    let invalid = [
        (
            json!({ "name": null }),
            json!({ "name": ["The name field is required."] }),
        ),
        (
            json!({ "name": "  " }),
            json!({ "name": ["The name field is required."] }),
        ),
        (
            json!({ "name": "Taylor Otwell, Builder of Laravel" }),
            json!({ "name": ["The name field must not be greater than 20 characters."] }),
        ),
        (
            json!({ "name": ["Taylor"] }),
            json!({ "name": ["The name field must be a string."] }),
        ),
        (
            json!({ "bio": "Builds Laravel and Laravel Rust" }),
            json!({ "bio": ["The bio field must not be greater than 20 characters."] }),
        ),
    ];
    for (body, errors) in invalid {
        app.patch("/profiles/1")
            .json(&body)
            .await
            .assert_unprocessable()
            .assert_json_path("errors", errors);
    }
    assert_eq!(profile(&app, 1).await?, ("Taylor".to_owned(), None));

    let created = app.post("/profiles").json(json!({ "name": "Abigail" })).await;
    created.assert_ok();
    assert_eq!(
        profile(&app, created.text().parse()?).await?,
        ("Abigail".to_owned(), None),
        "a create leaves a missing field's column to its default"
    );

    let error = app
        .scope(async || {
            let input = EditProfile {
                name: Sometimes::Missing,
                bio: Sometimes::Present(Some("Writes docs".to_owned())),
            };
            Ok::<_, laravel::Error>(create!(Profile { ..input }).await.unwrap_err().to_string())
        })
        .await?;
    assert!(
        error.contains(
            "can't create a `Profile` without `name`; the request left out the `Sometimes` field for `name`, so \
             declare a field that a create needs without `Sometimes`"
        ),
        "{error}"
    );

    Ok(())
}

/// A connection to a new, empty database named `name` on the server that `url` points at.
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
async fn fresh_database(url: &str, name: &str) -> laravel::Result<ConnectionConfig> {
    use laravel::config::database::Database;
    use laravel::db::DatabaseManager;
    use laravel::db::sqlx::AssertSqlSafe;

    let (server, _) = url.rsplit_once('/').expect("the URL names a database");
    let force = if url.starts_with("postgres") {
        " WITH (FORCE)"
    } else {
        ""
    };
    let connection = DatabaseManager::new(&Database::default(), "/tmp").connect(ConnectionConfig::new(url))?;
    for sql in [
        format!("DROP DATABASE IF EXISTS {name}{force}"),
        format!("CREATE DATABASE {name}"),
    ] {
        connection.query(AssertSqlSafe(sql)).statement().await?;
    }
    connection.close().await;

    Ok(ConnectionConfig::new(format!("{server}/{name}")))
}

#[tokio::test]
async fn models_write_and_load_relations_on_sqlite() -> laravel::Result<()> {
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;

    contract(app(connection)).await
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn models_write_and_load_relations_on_postgres() -> laravel::Result<()> {
    let connection = fresh_database(&std::env::var("OMEGA_TEST_POSTGRES_URL")?, "omega_models").await?;

    contract(app(connection)).await
}

#[cfg(feature = "database-mysql")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_MYSQL_URL pointing to a disposable MySQL or MariaDB database"]
async fn models_write_and_load_relations_on_mysql() -> laravel::Result<()> {
    let connection = fresh_database(&crate::support::mysql_or_mariadb_url().await?, "omega_models").await?;

    contract(app(connection)).await
}

#[tokio::test]
async fn sometimes_fields_fill_only_what_the_request_sends_on_sqlite() -> laravel::Result<()> {
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;

    sometimes_contract(app(connection)).await
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn sometimes_fields_fill_only_what_the_request_sends_on_postgres() -> laravel::Result<()> {
    let connection = fresh_database(&std::env::var("OMEGA_TEST_POSTGRES_URL")?, "omega_model_sometimes").await?;

    sometimes_contract(app(connection)).await
}

#[cfg(feature = "database-mysql")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_MYSQL_URL pointing to a disposable MySQL or MariaDB database"]
async fn sometimes_fields_fill_only_what_the_request_sends_on_mysql() -> laravel::Result<()> {
    let connection = fresh_database(&crate::support::mysql_or_mariadb_url().await?, "omega_model_sometimes").await?;

    sometimes_contract(app(connection)).await
}
