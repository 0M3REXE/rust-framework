use std::sync::Mutex;

use laravel::config::database::ConnectionConfig;
use laravel::container::Inject;
use laravel::db::{self, Builder, Condition, Value, col};
use laravel::event::{Event, listener};
use laravel::model::{
    self, BelongsTo, Changes, Created, Deleted, Draft, Fill, HasMany, Hooks, Relation, Updated, model,
};
use laravel::str::Str;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

#[model(hooks)]
#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[default]
    pub votes: i64,
    pub kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[has_many]
    pub articles: HasMany<Article>,
    #[has_many]
    pub notes: HasMany<Note>,
}

impl Hooks for User {
    async fn updating(&mut self, _changes: &Changes<Self>) -> laravel::Result<()> {
        self.votes = self.votes.min(1000);
        Ok(())
    }
}

impl User {
    pub fn popular() -> Condition {
        User::votes.gt(100)
    }

    pub fn of_type(kind: &str) -> Condition {
        User::kind.eq(kind)
    }
}

#[derive(Fill)]
#[fill(User)]
pub struct NewUser {
    pub name: String,
    pub email: String,
    pub kind: String,
}

#[derive(Fill)]
#[fill(User)]
pub struct Rename {
    pub name: String,
}

#[derive(Fill)]
#[fill(User)]
pub struct SignUp {
    pub name: String,
    pub email: String,
    pub kind: String,
    #[fill(skip)]
    pub newsletter: bool,
}

#[model(hooks)]
#[derive(Clone, Debug)]
pub struct Article {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
    pub slug: String,
    pub locked: bool,
    pub archived: bool,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

#[derive(Fill)]
#[fill(Article)]
pub struct NewArticle {
    pub title: String,
    pub locked: bool,
    pub archived: bool,
}

impl Hooks for Article {
    async fn creating(article: &mut Draft<Self>) -> laravel::Result<()> {
        record(format!("create {article:?}")).await?;
        let title = article.get(Article::title).cloned().unwrap_or_default();
        let author = article.get(Article::user_id).copied().unwrap_or_default();
        article.set(Article::slug, slug(author, &title)?);
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        let columns: Vec<&str> = changes.iter().map(|change| change.column).collect();
        record(format!("update {columns:?}")).await?;
        if changes.has(Article::locked) && !self.locked {
            self.locked = true;
        }
        if changes.has(Article::title) {
            self.title = self.title.trim().to_owned();
            self.slug = slug(self.user_id, &self.title)?;
        }
        Ok(())
    }

    async fn deleting(&self) -> laravel::Result<()> {
        laravel::abort_if(self.locked, 409)
    }

    fn global_scope(query: Builder<Self>) -> Builder<Self> {
        query.filter(Article::archived.eq(false))
    }
}

async fn record(write: String) -> laravel::Result<()> {
    laravel::resolve::<Recorded>().await?.hooks.lock().unwrap().push(write);
    Ok(())
}

fn slug(author: i64, title: &str) -> laravel::Result<String> {
    if title == "Forbidden" {
        return Err(laravel::abort_with(422, "That title is forbidden."));
    }
    Ok(format!("{author}-{}", title.slug()))
}

/// A note whose global scope hides the notes of banned users, by joining their table.
#[model(hooks)]
#[derive(Clone, Debug)]
pub struct Note {
    pub id: i64,
    pub user_id: i64,
}

impl Hooks for Note {
    fn global_scope(query: Builder<Self>) -> Builder<Self> {
        query
            .join("users", User::id.eq(Note::user_id))
            .filter(User::kind.ne("banned"))
    }
}

#[model]
#[derive(Clone, Debug)]
pub struct Member {
    pub id: i64,
    pub name: String,
}

#[derive(Fill)]
#[fill(Member)]
pub struct NewMember {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, db::Enum)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    Done,
}

#[model]
#[derive(Clone, Debug)]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub priority: i64,
    pub due_at: Option<Timestamp>,
    pub status: Status,
}

#[derive(Fill)]
#[fill(Task)]
pub struct NewTask {
    pub title: String,
    pub priority: i64,
    pub status: Status,
}

#[derive(Default)]
struct Recorded {
    events: Mutex<Vec<String>>,
    updates: Mutex<Vec<Updated<User>>>,
    hooks: Mutex<Vec<String>>,
    tasks: Mutex<Vec<Updated<Task>>>,
}

impl Recorded {
    fn push(&self, event: impl Into<String>) {
        self.events.lock().unwrap().push(event.into());
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}

#[listener]
async fn greet_member(event: Event<Created<Member>>, recorded: Inject<Recorded>) {
    recorded.push(format!("created {}", event.model.name));
}

#[listener(after_commit)]
async fn welcome_member(event: Event<Created<Member>>, recorded: Inject<Recorded>) {
    recorded.push(format!("welcome {}", event.model.name));
}

fn connection() -> ConnectionConfig {
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;
    connection
}

fn configure() -> laravel::foundation::ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection());
        })
        .with_services(|app| {
            app.instance(Recorded::default());
        })
}

fn app() -> Application {
    configure()
        .with_events(|events, _| {
            events.listen(|event: Event<Created<User>>, recorded: Inject<Recorded>| async move {
                recorded.push(format!("created {}", event.model.name));
            });
            events.listen(|event: Event<Updated<User>>, recorded: Inject<Recorded>| async move {
                let columns: Vec<&str> = event.changes.iter().map(|change| change.column).collect();
                recorded.push(format!("updated {} {columns:?}", event.model.name));
                recorded.updates.lock().unwrap().push((*event).clone());
            });
            events.listen(|event: Event<Updated<Task>>, recorded: Inject<Recorded>| async move {
                recorded.tasks.lock().unwrap().push((*event).clone());
            });
            events.listen(|event: Event<Deleted<User>>, recorded: Inject<Recorded>| async move {
                recorded.push(format!("deleted {}", event.model.name));
            });
            events.listen(
                |event: Event<Created<Article>>, recorded: Inject<Recorded>| async move {
                    recorded.push(format!("created {}", event.model.slug));
                },
            );
            events.listen(
                |event: Event<Updated<Article>>, recorded: Inject<Recorded>| async move {
                    recorded.push(format!("updated {}", event.model.slug));
                },
            );
            events.listen(
                |event: Event<Deleted<Article>>, recorded: Inject<Recorded>| async move {
                    recorded.push(format!("deleted {}", event.model.slug));
                },
            );
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/articles/{article}", |article: Article| async move { article.title });
            });
        })
        .create()
}

async fn create_tables() -> laravel::Result<()> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.big_integer("votes").default(0);
            table.string("kind");
            table.timestamps();
        })
        .await?;
    connection
        .schema()
        .create("articles", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("title");
            table.string("slug");
            table.boolean("locked");
            table.boolean("archived");
        })
        .await?;
    connection
        .schema()
        .create("notes", |table| {
            table.id();
            table.big_integer("user_id");
        })
        .await?;
    connection
        .schema()
        .create("tasks", |table| {
            table.id();
            table.string("title");
            table.big_integer("priority");
            table.timestamp("due_at").nullable();
            table.string("status");
        })
        .await?;
    connection
        .schema()
        .create("members", |table| {
            table.id();
            table.string("name");
        })
        .await?;

    Ok(())
}

fn new_user(name: &str) -> NewUser {
    NewUser {
        name: name.into(),
        email: format!("{}@laravel.com", name.to_lowercase()),
        kind: "member".into(),
    }
}

fn new_article(title: &str) -> NewArticle {
    NewArticle {
        title: title.into(),
        locked: false,
        archived: false,
    }
}

fn value(value: impl Into<Value<'static>>) -> Value<'static> {
    value.into()
}

fn at(time: &str) -> Timestamp {
    time.parse().unwrap()
}

#[tokio::test]
async fn each_write_dispatches_its_event_once_with_the_model() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;
    app.travel_to(at("2026-11-03T09:00:00Z"));

    app.scope(async || {
        create_tables().await?;
        let mut taylor = User::create(new_user("Taylor")).await?;
        assert_eq!(recorded.take(), ["created Taylor"]);

        app.travel_to(at("2026-11-03T10:00:00Z"));
        taylor.update_with(Rename { name: "Otwell".into() }).await?;
        assert_eq!(recorded.take(), [r#"updated Otwell ["name", "updated_at"]"#]);
        let update = recorded.updates.lock().unwrap().remove(0);
        assert!(update.changes.has(User::name));
        assert!(update.changes.has(User::updated_at));
        assert!(!update.changes.has(User::email));
        assert!(!update.changes.has(User::votes));
        assert_eq!(update.changes.old(User::name), "Taylor");
        assert_eq!(update.changes.new(User::name), "Otwell");
        assert_eq!(update.changes.old(User::email), "taylor@laravel.com");
        assert_eq!(update.changes.new(User::email), "taylor@laravel.com");
        assert_eq!(update.model.name, "Otwell");
        assert_eq!(update.model.updated_at, at("2026-11-03T10:00:00Z"));

        taylor.update_with(Rename { name: "Otwell".into() }).await?;
        taylor.update(|user| user.votes += 0).await?;
        assert_eq!(recorded.take(), Vec::<String>::new(), "nothing changed");

        taylor.increment(User::votes, 5).await?;
        assert_eq!(
            recorded.take(),
            [r#"updated Otwell ["votes"]"#],
            "`updated_at` already holds the time"
        );
        let update = recorded.updates.lock().unwrap().remove(0);
        assert_eq!(*update.changes.old(User::votes), 0);
        assert_eq!(*update.changes.new(User::votes), 5);
        assert_eq!(User::find_or_fail(taylor.id).await?.votes, 5);
        taylor.increment(User::votes, 5000).await?;
        assert_eq!(taylor.votes, 1000);
        assert_eq!(
            User::find_or_fail(taylor.id).await?.votes,
            1000,
            "the `updating` hook's value replaces the increment"
        );
        recorded.take();
        recorded.updates.lock().unwrap().clear();

        taylor.delete().await?;
        assert_eq!(recorded.take(), ["deleted Otwell"]);

        User::create(new_user("Abigail")).await?;
        User::create(new_user("James")).await?;
        recorded.take();
        assert_eq!(User::destroy([2, 3, 4]).await?, 2);
        assert_eq!(recorded.take(), ["deleted Abigail", "deleted James"]);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn changes_read_typed_values_from_before_and_after_the_update() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        let mut task = Task::create(NewTask {
            title: "Write docs".into(),
            priority: 1,
            status: Status::Open,
        })
        .await?;
        task.update(|task| {
            task.title = "Ship docs".into();
            task.priority = 3;
            task.due_at = Some(at("2026-11-04T17:00:00Z"));
            task.status = Status::Done;
        })
        .await?;

        let update = recorded.tasks.lock().unwrap().remove(0);
        let changes = &update.changes;
        assert_eq!(
            (changes.old(Task::title).as_str(), changes.new(Task::title).as_str()),
            ("Write docs", "Ship docs")
        );
        assert_eq!((*changes.old(Task::priority), *changes.new(Task::priority)), (1, 3));
        assert_eq!(
            (*changes.old(Task::due_at), *changes.new(Task::due_at)),
            (None, Some(at("2026-11-04T17:00:00Z")))
        );
        assert_eq!(
            (changes.old(Task::status), changes.new(Task::status)),
            (&Status::Open, &Status::Done)
        );
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.column, change.new.clone()))
                .collect::<Vec<_>>(),
            [
                ("title", value("Ship docs")),
                ("priority", value(3_i64)),
                ("due_at", value(at("2026-11-04T17:00:00Z"))),
                ("status", value("done")),
            ]
        );

        task.update(|task| task.priority = 2).await?;
        let update = recorded.tasks.lock().unwrap().remove(0);
        assert!(!update.changes.has(Task::title));
        assert_eq!(
            update.changes.old(Task::title),
            "Ship docs",
            "an unchanged column reads the same before and after"
        );
        assert_eq!(update.changes.new(Task::title), "Ship docs");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn creating_functions_dispatch_created_only_when_they_insert() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;
    app.travel_to(at("2026-11-03T09:00:00Z"));

    app.scope(async || {
        create_tables().await?;
        let taylor = User::first_or_create(User::email.eq("taylor@laravel.com"), new_user("Taylor")).await?;
        User::first_or_create(User::email.eq("taylor@laravel.com"), new_user("Taylor")).await?;
        assert_eq!(recorded.take(), ["created Taylor"]);

        User::create_or_first(User::email.eq("abigail@laravel.com"), new_user("Abigail")).await?;
        User::create_or_first(User::email.eq("abigail@laravel.com"), new_user("Abigail")).await?;
        assert_eq!(recorded.take(), ["created Abigail"]);

        User::update_or_create(User::email.eq("james@laravel.com"), new_user("James")).await?;
        let mut renamed = new_user("James");
        renamed.kind = "admin".into();
        User::update_or_create(User::email.eq("james@laravel.com"), renamed).await?;
        assert_eq!(recorded.take(), ["created James", r#"updated James ["kind"]"#]);

        let article = taylor.articles().create(new_article("Hello World")).await?;
        taylor.articles().create_many([new_article("Second")]).await?;
        assert_eq!(recorded.take(), ["created 1-hello-world", "created 1-second"]);
        assert_eq!(article.user_id, taylor.id);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn query_writes_dispatch_no_events() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        User::query()
            .insert(db::values! { name: "Taylor", email: "taylor@laravel.com", kind: "member" })
            .await?;
        User::upsert([new_user("Abigail"), new_user("Taylor")], [User::email], [User::name]).await?;
        User::query()
            .filter(User::name.eq("Taylor"))
            .update(db::values! { votes: col("votes") + 1 })
            .await?;
        User::query().filter(User::name.eq("Abigail")).delete().await?;

        assert_eq!(User::query().count().await?, 1);
        assert_eq!(recorded.events(), Vec::<String>::new());

        Ok(())
    })
    .await
}

#[tokio::test]
async fn after_commit_listeners_wait_for_the_transaction_and_skip_rollbacks() -> laravel::Result<()> {
    let app = configure()
        .with_events(|events, _| {
            events.discover(env!("CARGO_CRATE_NAME"));
        })
        .create();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        db::transaction(async |_| {
            Member::create(NewMember { name: "Ada".into() }).await?;
            assert_eq!(recorded.events(), ["created Ada"]);
            Ok(())
        })
        .await?;
        assert_eq!(recorded.take(), ["created Ada", "welcome Ada"]);

        let rolled_back = db::transaction(async |_| {
            Member::create(NewMember { name: "Grace".into() }).await?;
            Err::<(), _>(laravel::abort_with(409, "Rolled back."))
        })
        .await;
        assert!(rolled_back.is_err());
        assert_eq!(recorded.take(), ["created Grace"]);
        assert_eq!(Member::query().count().await?, 1);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn creating_and_updating_set_columns_that_the_write_stores() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;
    let hooks = || std::mem::take(&mut *recorded.hooks.lock().unwrap());

    app.scope(async || {
        create_tables().await?;
        let taylor = User::create(new_user("Taylor")).await?;
        let mut article = taylor.articles().create(new_article("Hello World")).await?;
        assert_eq!(article.slug, "1-hello-world");
        assert_eq!(Article::find_or_fail(article.id).await?.slug, "1-hello-world");
        assert_eq!(hooks(), [r#"create ["title", "locked", "archived", "user_id"]"#]);

        recorded.take();
        article.update(|article| article.archived = true).await?;
        assert_eq!(article.slug, "1-hello-world");
        assert_eq!(hooks(), [r#"update ["archived"]"#]);

        article
            .update(|article| article.title = "  Second Draft ".into())
            .await?;
        assert_eq!(article.title, "Second Draft", "`updating` changes what's written");
        assert_eq!(article.slug, "1-second-draft");
        let stored = Article::query().without_global_scope().find_or_fail(article.id).await?;
        assert_eq!(
            (stored.title.as_str(), stored.slug.as_str()),
            ("Second Draft", "1-second-draft")
        );
        assert_eq!(hooks(), [r#"update ["title"]"#]);
        assert_eq!(recorded.take(), ["updated 1-hello-world", "updated 1-second-draft"]);

        article.update(|article| article.locked = true).await?;
        article.update(|article| article.locked = false).await?;
        assert!(article.locked, "`updating` set the column back, so nothing changed");
        assert_eq!(hooks(), [r#"update ["locked"]"#, r#"update ["locked"]"#]);
        assert_eq!(
            recorded.take(),
            ["updated 1-second-draft"],
            "the undone update dispatches nothing"
        );
        let stored = Article::query().without_global_scope().find_or_fail(article.id).await?;
        assert!(stored.locked);

        article.update(|article| article.archived = true).await?;
        assert_eq!(
            hooks(),
            Vec::<String>::new(),
            "an update that changes nothing runs no hook"
        );

        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_hook_error_stops_the_write_and_reaches_the_caller() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        let taylor = User::create(new_user("Taylor")).await?;
        recorded.take();

        let error = taylor.articles().create(new_article("Forbidden")).await.unwrap_err();
        assert_eq!(error.status(), 422);
        assert_eq!(error.to_string(), "That title is forbidden.");
        assert_eq!(Article::query().without_global_scope().count().await?, 0);

        let mut article = taylor.articles().create(new_article("Hello")).await?;
        let error = article
            .update(|article| article.title = "Forbidden".into())
            .await
            .unwrap_err();
        assert_eq!(error.status(), 422);
        assert_eq!(Article::find_or_fail(article.id).await?.title, "Hello");

        let mut locked = new_article("Locked");
        locked.locked = true;
        let locked = taylor.articles().create(locked).await?;
        let id = locked.id;
        assert_eq!(locked.delete().await.unwrap_err().status(), 409);
        assert_eq!(Article::destroy([id]).await.unwrap_err().status(), 409);
        assert!(Article::find(id).await?.is_some());
        assert_eq!(recorded.take(), ["created 1-hello", "created 1-locked"]);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn the_global_scope_applies_to_every_query_until_removed() -> laravel::Result<()> {
    let app = app();

    app.scope(async || {
        create_tables().await?;
        let taylor = User::create(new_user("Taylor")).await?;
        taylor.articles().create(new_article("Visible")).await?;
        let mut archived = new_article("Archived");
        archived.archived = true;
        let archived = taylor.articles().create(archived).await?;
        let abigail = User::create(new_user("Abigail")).await?;
        let mut hidden = new_article("Hidden");
        hidden.archived = true;
        abigail.articles().create(hidden).await?;

        let titles = |articles: &[Article]| articles.iter().map(|article| article.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&Article::all().await?), ["Visible"]);
        assert_eq!(Article::query().count().await?, 1);
        assert!(Article::find(archived.id).await?.is_none());
        assert_eq!(titles(&taylor.articles().get().await?), ["Visible"]);
        let users = User::query().with(User::articles).order_by(User::id).get().await?;
        assert_eq!(titles(&users[0].articles), ["Visible"]);
        assert_eq!(titles(&users[1].articles), Vec::<String>::new());
        let authors = User::query().has(User::articles).get().await?;
        assert_eq!(authors.iter().map(|user| user.id).collect::<Vec<_>>(), [taylor.id]);

        assert_eq!(
            titles(
                &Article::query()
                    .without_global_scope()
                    .order_by(Article::id)
                    .get()
                    .await?
            ),
            ["Visible", "Archived", "Hidden"]
        );
        assert_eq!(
            Article::query()
                .without_global_scope()
                .find_or_fail(archived.id)
                .await?
                .title,
            "Archived"
        );
        assert_eq!(taylor.articles().without_global_scope().count().await?, 2);
        let users = User::query()
            .with(User::articles.query(|articles| articles.without_global_scope()))
            .order_by(User::id)
            .get()
            .await?;
        assert_eq!(titles(&users[1].articles), ["Hidden"]);
        assert_eq!(
            Article::query()
                .filter(Article::id.gt(0))
                .without_global_scope()
                .to_sql()?
                .text(),
            "select * from `articles` where `articles`.`id` > ?"
        );
        assert_eq!(
            archived.fresh().await?.map(|article| article.title),
            Some("Archived".into())
        );

        Ok::<_, laravel::Error>(())
    })
    .await?;

    app.get("/articles/1").await.assert_ok().assert_see("Visible");
    app.get("/articles/2").await.assert_not_found();

    Ok(())
}

#[tokio::test]
async fn a_global_scope_that_joins_the_parents_table_keeps_relation_filters_correlated() -> laravel::Result<()> {
    app()
        .scope(async || {
            create_tables().await?;
            let taylor = User::create(new_user("Taylor")).await?;
            let abigail = User::create(new_user("Abigail")).await?;
            let mut banned = new_user("Banned");
            banned.kind = "banned".into();
            let banned = User::create(banned).await?;
            for user in [taylor.id, banned.id] {
                db::table("notes").insert(db::values! { user_id: user }).await?;
            }

            let ids = |users: Vec<User>| users.iter().map(|user| user.id).collect::<Vec<_>>();
            let with_notes = User::query().has(User::notes).order_by(User::id).get().await?;
            assert_eq!(ids(with_notes), [taylor.id], "only Taylor has a note the scope keeps");
            let without = User::query().doesnt_have(User::notes).order_by(User::id).get().await?;
            assert_eq!(ids(without), [abigail.id, banned.id]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn without_events_mutes_events_but_runs_hooks() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        let article = model::without_events(async {
            let mut taylor = User::create(new_user("Taylor")).await?;
            taylor.update_with(Rename { name: "Otwell".into() }).await?;
            let article = taylor.articles().create(new_article("Muted")).await?;
            User::create(new_user("Abigail")).await?.delete().await?;
            Ok::<_, laravel::Error>(article)
        })
        .await?;
        assert_eq!(article.slug, "1-muted");
        assert_eq!(recorded.events(), Vec::<String>::new());

        User::create(new_user("James")).await?;
        assert_eq!(recorded.events(), ["created James"]);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn quiet_writes_skip_their_own_event_but_run_hooks() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        let mut taylor = User::create_quietly(new_user("Taylor")).await?;
        taylor.update_with_quietly(Rename { name: "Otwell".into() }).await?;
        taylor.update_quietly(|user| user.kind = "admin".into()).await?;
        taylor.increment_quietly(User::votes, 3).await?;
        let article = taylor.articles().create_quietly(new_article("Quiet")).await?;
        assert_eq!(article.slug, "1-quiet", "`creating` still runs");
        article.delete_quietly().await?;
        assert_eq!(recorded.take(), Vec::<String>::new());

        let taylor = User::find_or_fail(taylor.id).await?;
        assert_eq!(
            (taylor.name.as_str(), taylor.kind.as_str(), taylor.votes),
            ("Otwell", "admin", 3)
        );
        User::create(new_user("James")).await?;
        assert_eq!(recorded.take(), ["created James"]);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn create_sets_columns_the_input_lacks() -> laravel::Result<()> {
    let app = app();
    let recorded = app.resolve::<Recorded>().await;

    app.scope(async || {
        create_tables().await?;
        let user = User::create(Rename { name: "Taylor".into() })
            .set(User::email, "taylor@laravel.com".to_owned())
            .set(User::kind, "admin".to_owned())
            .await?;
        assert_eq!(
            (user.email.as_str(), user.kind.as_str()),
            ("taylor@laravel.com", "admin")
        );
        assert_eq!(recorded.take(), ["created Taylor"]);

        let sign_up = SignUp {
            name: "James".into(),
            email: "james@laravel.com".into(),
            kind: "member".into(),
            newsletter: true,
        };
        assert!(sign_up.newsletter);
        let james = User::create(sign_up).await?;
        assert_eq!(james.name, "James", "a skipped field fills no column");

        let renamed = User::create(new_user("Abigail"))
            .set(User::name, "Abby".to_owned())
            .await?;
        assert_eq!(renamed.name, "Abby", "`set` replaces the input's value");

        let article = user
            .articles()
            .create(new_article("Draft"))
            .set(Article::title, "Final".to_owned())
            .await?;
        assert_eq!(
            (article.user_id, article.slug.as_str()),
            (user.id, "1-final"),
            "`creating` sees it"
        );

        Ok(())
    })
    .await
}

#[tokio::test]
async fn local_scopes_combine_in_filters_and_relation_filters() -> laravel::Result<()> {
    let app = app();

    app.scope(async || {
        create_tables().await?;
        for (name, kind, votes) in [
            ("Taylor", "admin", 150),
            ("Abigail", "admin", 50),
            ("James", "member", 200),
        ] {
            let mut input = new_user(name);
            input.kind = kind.into();
            let user = User::create(input).await?;
            User::query()
                .filter(User::id.eq(user.id))
                .update(db::values! { votes: votes })
                .await?;
            user.articles().create(new_article(name)).await?;
        }

        let users = User::query()
            .filter(User::popular() & User::of_type("admin"))
            .get()
            .await?;
        assert_eq!(
            users.iter().map(|user| user.name.as_str()).collect::<Vec<_>>(),
            ["Taylor"]
        );
        let articles = Article::query()
            .has_where(Article::user, User::popular() & User::of_type("admin"))
            .get()
            .await?;
        assert_eq!(
            articles
                .iter()
                .map(|article| article.title.as_str())
                .collect::<Vec<_>>(),
            ["Taylor"]
        );

        Ok(())
    })
    .await
}
