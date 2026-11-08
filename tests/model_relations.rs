use std::sync::{Arc, Mutex};

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, col};
use laravel::model::{
    BelongsTo, BelongsToMany, Fill, HasMany, HasOne, LoadRelations, Relation, SyncChanges, create, model, update,
};
use laravel::stream::TryStreamExt;
use laravel::testing::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[model]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub name: String,
    #[has_many]
    pub posts: HasMany<Post>,
    #[has_one]
    pub profile: HasOne<Option<Profile>>,
}

#[model]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: i64,
    pub user_id: i64,
    pub bio: String,
}

#[model]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub editor_id: Option<i64>,
    pub title: String,
    #[default]
    pub votes: i64,
    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub editor: BelongsTo<Option<User>>,
    #[has_many]
    pub comments: HasMany<Comment>,
    #[belongs_to_many]
    pub tags: BelongsToMany<Tag>,
}

#[model]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Comment {
    pub id: i64,
    pub post_id: i64,
    pub body: String,
}

#[model]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tag {
    pub id: i64,
    pub name: String,
    #[belongs_to_many]
    pub posts: BelongsToMany<Post>,
}

#[model(table = "categories")]
#[derive(Clone, Debug)]
pub struct Category {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    #[belongs_to(foreign_key = "parent_id")]
    pub parent: BelongsTo<Option<Category>>,
    #[has_many(foreign_key = "parent_id")]
    pub children: HasMany<Category>,
}

#[model(table = "users")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Writer {
    pub id: i64,
    pub name: String,
    #[has_many(foreign_key = "user_id")]
    pub blog_posts: HasMany<Post>,
}

/// Models whose relations, `User::post_tags` and `UserPost::tags`, snake-case to the same name.
mod similar_relation_names {
    use laravel::model::{BelongsToMany, HasMany, model};

    use super::{Post, Tag};

    #[model(table = "users")]
    #[derive(Clone, Debug)]
    pub struct User {
        pub id: i64,
        pub name: String,
        #[has_many(foreign_key = "user_id")]
        pub post_tags: HasMany<Post>,
    }

    #[model(table = "posts")]
    #[derive(Clone, Debug)]
    pub struct UserPost {
        pub id: i64,
        pub user_id: i64,
        pub title: String,
        #[belongs_to_many(table = "post_tag", parent_column = "post_id")]
        pub tags: BelongsToMany<Tag>,
    }
}

#[derive(Fill)]
#[fills(Post)]
pub struct NewPost {
    pub title: String,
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
        .create()
}

/// Taylor has 3 posts, Abigail 1, and James none. Taylor's posts have 3, 1, and 0 comments, and
/// one comment belongs to no post. Post 1 has tags 1 and 2, post 2 has tag 2.
async fn seed() -> laravel::Result<()> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("users", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    connection
        .schema()
        .create("profiles", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("bio");
        })
        .await?;
    connection
        .schema()
        .create("posts", |table| {
            table.id();
            table.big_integer("user_id");
            table.big_integer("editor_id").nullable();
            table.string("title");
            table.big_integer("votes").default(0);
        })
        .await?;
    connection
        .schema()
        .create("comments", |table| {
            table.id();
            table.big_integer("post_id");
            table.string("body");
        })
        .await?;
    connection
        .schema()
        .create("tags", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    connection
        .schema()
        .create("post_tag", |table| {
            table.big_integer("post_id");
            table.big_integer("tag_id");
            table.boolean("pinned").default(false);
        })
        .await?;
    connection
        .schema()
        .create("categories", |table| {
            table.id();
            table.big_integer("parent_id").nullable();
            table.string("name");
        })
        .await?;

    db::table("users")
        .insert([
            db::values! { name: "Taylor" },
            db::values! { name: "Abigail" },
            db::values! { name: "James" },
        ])
        .await?;
    db::table("profiles")
        .insert(db::values! { user_id: 2, bio: "Hi" })
        .await?;
    db::table("posts")
        .insert([
            db::values! { user_id: 1, editor_id: 2, title: "One", votes: 10 },
            db::values! { user_id: 1, editor_id: None::<i64>, title: "Two", votes: 30 },
            db::values! { user_id: 1, editor_id: None::<i64>, title: "Three", votes: 20 },
            db::values! { user_id: 2, editor_id: None::<i64>, title: "Four", votes: 5 },
        ])
        .await?;
    db::table("comments")
        .insert([
            db::values! { post_id: 1, body: "a" },
            db::values! { post_id: 1, body: "b" },
            db::values! { post_id: 1, body: "c" },
            db::values! { post_id: 2, body: "d" },
            db::values! { post_id: 99, body: "orphan" },
        ])
        .await?;
    db::table("tags")
        .insert([
            db::values! { name: "rust" },
            db::values! { name: "php" },
            db::values! { name: "go" },
        ])
        .await?;
    db::table("post_tag")
        .insert([
            db::values! { post_id: 1, tag_id: 1 },
            db::values! { post_id: 1, tag_id: 2 },
            db::values! { post_id: 2, tag_id: 2 },
        ])
        .await?;
    db::table("categories")
        .insert([
            db::values! { parent_id: None::<i64>, name: "Root" },
            db::values! { parent_id: 1, name: "Child" },
            db::values! { parent_id: None::<i64>, name: "Lonely" },
        ])
        .await?;

    Ok(())
}

/// The SQL of every query that runs while `run` does.
async fn statements<T>(run: impl AsyncFnOnce() -> laravel::Result<T>) -> laravel::Result<(T, Vec<String>)> {
    let statements = Arc::new(Mutex::new(Vec::new()));
    let listening = Arc::new(Mutex::new(true));
    db::listen({
        let statements = Arc::clone(&statements);
        let listening = Arc::clone(&listening);
        move |query| {
            if *listening.lock().unwrap() {
                statements.lock().unwrap().push(query.sql.clone());
            }
        }
    });
    let result = run().await?;
    *listening.lock().unwrap() = false;
    let statements = statements.lock().unwrap().clone();

    Ok((result, statements))
}

fn titles(posts: &[Post]) -> Vec<&str> {
    posts.iter().map(|post| post.title.as_str()).collect()
}

fn names<'a>(users: impl IntoIterator<Item = &'a User>) -> Vec<&'a str> {
    users.into_iter().map(|user| user.name.as_str()).collect()
}

#[tokio::test]
async fn eager_loading_fills_each_parents_relations() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let users = User::query()
                .with(User::posts)
                .with(User::profile)
                .order_by(User::id)
                .get()
                .await?;
            let posts: Vec<Vec<&str>> = users.iter().map(|user| titles(&user.posts)).collect();
            assert_eq!(posts, [vec!["One", "Two", "Three"], vec!["Four"], vec![]]);
            let bios: Vec<Option<&str>> = users
                .iter()
                .map(|user| user.profile.as_ref().map(|profile| profile.bio.as_str()))
                .collect();
            assert_eq!(bios, [None, Some("Hi"), None]);

            let posts = Post::query()
                .with(Post::user)
                .with(Post::editor)
                .with(Post::tags)
                .order_by(Post::id)
                .get()
                .await?;
            let authors: Vec<&str> = posts.iter().map(|post| post.user.name.as_str()).collect();
            assert_eq!(authors, ["Taylor", "Taylor", "Taylor", "Abigail"]);
            let editors: Vec<Option<&str>> = posts
                .iter()
                .map(|post| post.editor.as_ref().map(|editor| editor.name.as_str()))
                .collect();
            assert_eq!(editors, [Some("Abigail"), None, None, None]);
            let tags: Vec<Vec<&str>> = posts
                .iter()
                .map(|post| post.tags.iter().map(|tag| tag.name.as_str()).collect())
                .collect();
            assert_eq!(tags, [vec!["rust", "php"], vec!["php"], vec![], vec![]]);

            let tag = Tag::query().with(Tag::posts).find_or_fail(2).await?;
            assert_eq!(titles(&tag.posts), ["One", "Two"]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn each_level_of_a_nested_eager_load_runs_one_query() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let (users, sql) = statements(async || {
                User::query()
                    .with(User::posts.with(Post::comments))
                    .order_by(User::id)
                    .get()
                    .await
            })
            .await?;
            assert_eq!(
                sql,
                [
                    "select `users`.* from `users` order by `users`.`id` asc",
                    "select `posts`.*, `posts`.`user_id` as `laravel_through_key` from `posts` where `posts`.`user_id` \
                     in (?, ?, ?)",
                    "select `comments`.*, `comments`.`post_id` as `laravel_through_key` from `comments` where \
                     `comments`.`post_id` in (?, ?, ?, ?)",
                ]
            );
            let comments: Vec<Vec<usize>> = users
                .iter()
                .map(|user| user.posts.iter().map(|post| post.comments.len()).collect())
                .collect();
            assert_eq!(comments, [vec![3, 1, 0], vec![0], vec![]]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn repeated_eager_loads_of_a_relation_load_it_once_with_every_nested_relation() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let (users, sql) = statements(async || {
                User::query()
                    .with(User::posts.with(Post::comments))
                    .with(User::posts.with(Post::tags))
                    .with(User::posts)
                    .order_by(User::id)
                    .get()
                    .await
            })
            .await?;
            assert_eq!(sql.len(), 4, "users, posts, comments, and tags: {sql:#?}");
            let post = &users[0].posts[0];
            assert_eq!((post.comments.len(), post.tags.len()), (3, 2));

            let users = User::query()
                .with(User::posts.query(|posts| posts.filter(Post::votes.gt(10))))
                .with(User::posts.with(Post::comments))
                .order_by(User::id)
                .get()
                .await?;
            assert_eq!(
                titles(&users[0].posts),
                ["Two", "Three"],
                "a load without clauses keeps them"
            );
            assert_eq!(users[0].posts[0].comments.len(), 1);

            let users = User::query()
                .with(User::posts.query(|posts| posts.filter(Post::votes.gt(10))))
                .with(User::posts.query(|posts| posts.filter(Post::votes.le(10))))
                .order_by(User::id)
                .get()
                .await?;
            assert_eq!(titles(&users[0].posts), ["One"], "the later clauses apply");

            let mut users = User::query().order_by(User::id).get().await?;
            let ((), sql) = statements(async || {
                users
                    .load(User::posts.with(Post::tags).with(Post::tags.with(Tag::posts)))
                    .await
            })
            .await?;
            assert_eq!(sql.len(), 3, "posts, tags, and the tags' posts: {sql:#?}");
            assert_eq!(titles(&users[0].posts[0].tags[0].posts), ["One"]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_limit_in_a_constrained_eager_load_applies_to_each_parent() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            db::table("posts")
                .insert(db::values! { user_id: 2, title: "Five", votes: 50 })
                .await?;
            let users = User::query()
                .with(User::posts.query(|posts| posts.filter(Post::votes.ge(10)).order_by(Post::votes.desc()).limit(2)))
                .order_by(User::id)
                .get()
                .await?;
            let posts: Vec<Vec<&str>> = users.iter().map(|user| titles(&user.posts)).collect();
            assert_eq!(posts, [vec!["Two", "Three"], vec!["Five"], vec![]]);

            let users = User::query()
                .with(User::posts.query(|posts| posts.order_by(Post::id).offset(1).limit(1)))
                .order_by(User::id)
                .get()
                .await?;
            let posts: Vec<Vec<&str>> = users.iter().map(|user| titles(&user.posts)).collect();
            assert_eq!(posts, [vec!["Two"], vec!["Five"], vec![]]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn add_select_keeps_the_model_columns_and_its_relations() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let post_count = db::table("posts")
                .select([col("*").count()])
                .filter(col("posts.user_id").eq(col("users.id")));
            let users = User::query()
                .add_select([post_count.alias("total")])
                .with(User::posts)
                .order_by(User::id)
                .get()
                .await?;
            assert_eq!(
                (users[1].name.as_str(), titles(&users[1].posts)),
                ("Abigail", vec!["Four"]),
                "the model's columns stay selected"
            );

            let user = User::query()
                .with(
                    User::posts
                        .with(Post::comments)
                        .query(|posts| posts.order_by(Post::id).limit(1)),
                )
                .find_or_fail(1)
                .await?;
            let bodies: Vec<&str> = user.posts[0]
                .comments
                .iter()
                .map(|comment| comment.body.as_str())
                .collect();
            assert_eq!((titles(&user.posts), bodies), (vec!["One"], vec!["a", "b", "c"]));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn with_count_and_load() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let posts = Post::query()
                .with_count(Post::comments)
                .with_count(Post::tags)
                .order_by(Post::id)
                .get()
                .await?;
            let counts: Vec<(u64, u64, bool)> = posts
                .iter()
                .map(|post| (post.comments.count(), post.tags.count(), post.comments.is_loaded()))
                .collect();
            assert_eq!(counts, [(3, 2, false), (1, 1, false), (0, 0, false), (0, 0, false)]);

            let categories = Category::query()
                .with_count(Category::parent)
                .order_by(Category::id)
                .get()
                .await?;
            let parents: Vec<u64> = categories.iter().map(|category| category.parent.count()).collect();
            assert_eq!(parents, [0, 1, 0]);

            let mut users = User::query().order_by(User::id).get().await?;
            users.load(User::posts).await?;
            assert_eq!(users[0].posts.count(), 3);
            let mut post = Post::find_or_fail(1).await?;
            assert!(!post.comments.is_loaded());
            assert_eq!(post.comments.try_loaded().map(<[_]>::len), None);
            post.load(Post::comments).await?;
            assert_eq!(post.comments.try_loaded().map(<[_]>::len), Some(3));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_tuple_of_relations_loads_each_with_one_query_per_level() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let mut post = Post::find_or_fail(1).await?;
            let ((), sql) = statements(async || post.load((Post::user, Post::comments, Post::tags)).await).await?;
            assert_eq!(sql.len(), 3);
            assert_eq!(post.user.name, "Taylor");
            assert_eq!(post.comments.len(), 3);
            assert_eq!(post.tags.len(), 2);

            let mut users = User::query().order_by(User::id).get().await?;
            users.load((User::posts.with(Post::comments), User::profile)).await?;
            let comments: Vec<Vec<usize>> = users
                .iter()
                .map(|user| user.posts.iter().map(|post| post.comments.len()).collect())
                .collect();
            assert_eq!(comments, [vec![3, 1, 0], vec![0], vec![]]);
            assert_eq!(
                users[1].profile.as_ref().map(|profile| profile.bio.as_str()),
                Some("Hi")
            );

            let page = Post::query()
                .with((Post::user, Post::tags.query(|tags| tags.order_by(Tag::name))))
                .order_by(Post::id)
                .paginate(2)
                .await?;
            let loaded: Vec<(&str, Vec<&str>)> = page
                .items()
                .iter()
                .map(|post| {
                    (
                        post.user.name.as_str(),
                        post.tags.iter().map(|tag| tag.name.as_str()).collect(),
                    )
                })
                .collect();
            assert_eq!(loaded, [("Taylor", vec!["php", "rust"]), ("Taylor", vec!["php"])]);

            let posts = Post::query()
                .with_count((Post::comments, Post::tags))
                .order_by(Post::id)
                .get()
                .await?;
            let counts: Vec<(u64, u64)> = posts
                .iter()
                .map(|post| (post.comments.count(), post.tags.count()))
                .collect();
            assert_eq!(counts, [(3, 2), (1, 1), (0, 0), (0, 0)]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn load_missing_queries_only_the_models_that_dont_hold_the_relation() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let mut users = User::query().with_count(User::posts).order_by(User::id).get().await?;
            users[0].load(User::posts).await?;

            let ((), sql) = statements(async || {
                users
                    .load_missing(User::posts.query(|posts| posts.filter(Post::votes.lt(10))))
                    .await
            })
            .await?;
            assert_eq!(
                sql,
                [
                    "select `posts`.*, `posts`.`user_id` as `laravel_through_key` from `posts` where `posts`.`votes` < \
                     ? and `posts`.`user_id` in (?, ?)"
                ]
            );
            let loaded: Vec<(&str, Vec<&str>, u64)> = users
                .iter()
                .map(|user| (user.name.as_str(), titles(&user.posts), user.posts.count()))
                .collect();
            assert_eq!(
                loaded,
                [
                    ("Taylor", vec!["One", "Two", "Three"], 3),
                    ("Abigail", vec!["Four"], 1),
                    ("James", vec![], 0),
                ]
            );

            Ok(())
        })
        .await
}

#[tokio::test]
async fn load_missing_loads_each_nested_level_into_the_models_that_dont_hold_it() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let only_a = User::posts.with(Post::comments.query(|comments| comments.filter(Comment::body.eq("a"))));
            let mut users = User::query().with(only_a).filter(User::id.eq(1)).get().await?;
            users.extend(User::query().with(User::posts).filter(User::id.eq(1)).get().await?);
            users.extend(User::query().filter(User::id.eq(2)).get().await?);
            users.extend(User::query().with(User::posts).filter(User::id.eq(3)).get().await?);

            let ((), sql) = statements(async || users.load_missing(User::posts.with(Post::comments)).await).await?;
            assert_eq!(
                sql,
                [
                    "select `posts`.*, `posts`.`user_id` as `laravel_through_key` from `posts` where `posts`.`user_id` \
                     in (?)",
                    "select `comments`.*, `comments`.`post_id` as `laravel_through_key` from `comments` where \
                     `comments`.`post_id` in (?, ?, ?, ?)",
                ]
            );
            let comments: Vec<(&str, Vec<Vec<&str>>)> = users
                .iter()
                .map(|user| {
                    let bodies = user
                        .posts
                        .iter()
                        .map(|post| post.comments.iter().map(|comment| comment.body.as_str()).collect())
                        .collect();
                    (user.name.as_str(), bodies)
                })
                .collect();
            assert_eq!(
                comments,
                [
                    ("Taylor", vec![vec!["a"], vec![], vec![]]),
                    ("Taylor", vec![vec!["a", "b", "c"], vec!["d"], vec![]]),
                    ("Abigail", vec![vec![]]),
                    ("James", vec![]),
                ]
            );

            Ok(())
        })
        .await
}

#[tokio::test]
async fn load_missing_runs_no_query_when_every_model_holds_the_relation() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let counted_tags = || {
                User::posts
                    .with(Post::comments)
                    .query(|posts| posts.with_count(Post::tags))
            };
            let mut users = User::query().with(counted_tags()).get().await?;
            let ((), sql) = statements(async || users.load_missing(counted_tags()).await).await?;
            assert_eq!(sql, Vec::<String>::new());

            let mut posts = Post::query()
                .with((Post::user, Post::editor))
                .order_by(Post::id)
                .limit(2)
                .get()
                .await?;
            let ((), sql) = statements(async || posts[1].load_missing((Post::user, Post::editor)).await).await?;
            assert_eq!(sql, Vec::<String>::new());
            assert!(posts[1].editor.is_none());

            let mut post = Post::find_or_fail(1).await?;
            let ((), sql) = statements(async || post.load_missing(Post::editor).await).await?;
            assert_eq!(sql.len(), 1);
            assert_eq!(post.editor.as_ref().map(|editor| editor.name.as_str()), Some("Abigail"));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn chunked_reads_load_relations_into_each_page() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let query = User::query().with(User::posts);

            let pages: Vec<Vec<User>> = query.chunk_by_id(2).try_collect().await?;
            let posts: Vec<Vec<usize>> = pages
                .iter()
                .map(|page| page.iter().map(|user| user.posts.len()).collect())
                .collect();
            assert_eq!(posts, [vec![3, 1], vec![0]]);

            let pages: Vec<Vec<User>> = query.clone().order_by(User::id).chunk(2).try_collect().await?;
            assert_eq!(pages[0][0].posts.len(), 3);

            let users: Vec<User> = query.lazy_by_id(2).try_collect().await?;
            let posts: Vec<usize> = users.iter().map(|user| user.posts.len()).collect();
            assert_eq!(posts, [3, 1, 0]);

            let error = query.cursor().try_collect::<Vec<User>>().await.unwrap_err();
            assert!(error.to_string().contains("lazy_by_id"), "{error}");

            Ok(())
        })
        .await
}

#[tokio::test]
async fn has_has_where_and_doesnt_have_filter_by_related_rows() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let by_id = |query: db::Builder<User>| query.order_by(User::id);
            assert_eq!(
                names(&by_id(User::query().has(User::posts)).get().await?),
                ["Taylor", "Abigail"]
            );
            assert_eq!(names(&User::query().doesnt_have(User::posts).get().await?), ["James"]);
            assert_eq!(
                names(&User::query().has_where(User::posts, Post::votes.ge(30)).get().await?),
                ["Taylor"]
            );
            assert_eq!(
                names(
                    &by_id(User::query().has_where(User::posts, Post::comments.exists()))
                        .get()
                        .await?
                ),
                ["Taylor"]
            );
            assert_eq!(
                names(
                    &by_id(User::query().filter(User::profile.exists() | User::name.eq("James")))
                        .get()
                        .await?
                ),
                ["Abigail", "James"]
            );
            let tagged = Post::query()
                .has(Post::tags)
                .order_by(Post::id)
                .pluck(Post::title)
                .await?;
            assert_eq!(tagged, ["One", "Two"]);

            let parents = Category::query().has(Category::children).pluck(Category::name).await?;
            assert_eq!(parents, ["Root"], "a self relation compares with the outer row");
            let leaves = Category::query()
                .doesnt_have(Category::children)
                .order_by(Category::id)
                .pluck(Category::name)
                .await?;
            assert_eq!(leaves, ["Child", "Lonely"]);
            let child = Category::query().with(Category::parent).find_or_fail(2).await?;
            assert_eq!(child.parent.as_ref().map(|parent| parent.name.as_str()), Some("Root"));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_relation_query_keeps_its_constraint_around_an_or() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let abigail = User::find_or_fail(2).await?;
            let query = abigail.posts().filter(Post::votes.gt(100) | Post::title.eq("One"));
            assert_eq!(
                query.to_sql()?.text(),
                "select * from `posts` where `posts`.`user_id` = ? and (`posts`.`votes` > ? or `posts`.`title` = ?)"
            );
            assert_eq!(query.count().await?, 0, "Taylor's post `One` stays out");

            let taylor = User::find_or_fail(1).await?;
            let popular = taylor
                .posts()
                .filter(Post::votes.ge(20))
                .order_by(Post::votes.desc())
                .get()
                .await?;
            assert_eq!(titles(&popular), ["Two", "Three"]);
            assert_eq!(taylor.posts().count().await?, 3);
            assert_eq!(taylor.posts().filter(Post::votes.lt(15)).delete().await?, 1);
            assert_eq!(Post::query().count().await?, 3);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn creating_through_a_relation_sets_the_foreign_key() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let james = User::find_or_fail(3).await?;
            let post = create!(james.posts() { ..NewPost { title: "Hello".into() } }).await?;
            assert_eq!(
                (post.id, post.user_id, post.title.as_str(), post.votes),
                (5, 3, "Hello", 0)
            );

            let comments = create!([post.comments() { body: "x" }, post.comments() { body: "y" }]).await?;
            let created: Vec<(i64, &str)> = comments
                .iter()
                .map(|comment| (comment.post_id, comment.body.as_str()))
                .collect();
            assert_eq!(created, [(5, "x"), (5, "y")]);
            assert_eq!(post.comments().count().await?, 2);

            let tag = create!(post.tags() { name: "new" }).await?;
            let tags = post
                .tags()
                .create_many([Tag::create().name("x"), Tag::create().name("y")])
                .await?;
            let linked = post.tags().query().order_by(Tag::id).pluck(Tag::name).await?;
            assert_eq!((tag.id, tags.len()), (4, 2));
            assert_eq!(
                linked,
                ["new", "x", "y"],
                "creating through a join table attaches the new rows"
            );

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_nested_create_makes_parents_first_and_children_after() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let jess = create!(User {
                name: "Jess",
                profile: Profile { bio: "Hi" },
                posts: [
                    Post {
                        title: "One",
                        tags: [Tag { name: "rust" }]
                    },
                    Post { title: "Two" }
                ],
            })
            .await?;
            let mut posts = jess.posts().order_by(Post::id).get().await?;
            posts.load(Post::tags).await?;
            let titles: Vec<(&str, Vec<&str>)> = posts
                .iter()
                .map(|post| {
                    (
                        post.title.as_str(),
                        post.tags.iter().map(|tag| tag.name.as_str()).collect(),
                    )
                })
                .collect();
            assert_eq!(titles, [("One", vec!["rust"]), ("Two", vec![])]);
            assert_eq!(jess.profile().value(Profile::bio).await?.as_deref(), Some("Hi"));

            let post = create!(Post {
                title: "Hi",
                user: User { name: "Dries" }
            })
            .await?;
            let author = post.user().sole().await?;
            assert_eq!((author.name.as_str(), post.user_id), ("Dries", author.id));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_replaced_parent_isnt_created() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let taylor = User::find_or_fail(1).await?;

            let post = Post::create()
                .title("Hi")
                .user(User::create().name("Ghost"))
                .user(&taylor)
                .await?;
            let comment = post.comments().create().body("First").await?;

            assert_eq!(post.user_id, taylor.id);
            assert_eq!(comment.post_id, post.id);
            assert_eq!(User::query().filter(User::name.eq("Ghost")).count().await?, 0);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_created_model_holds_the_parents_and_children_it_wrote() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let taylor = User::find_or_fail(1).await?;

            let post = create!(Post {
                title: "Hi",
                user: &taylor
            })
            .await?;
            let nested = create!(Post {
                title: "Hey",
                user: User { name: "Dries" }
            })
            .await?;
            let jess = create!(User {
                name: "Jess",
                profile: Profile { bio: "Hi" },
                posts: [
                    Post {
                        title: "One",
                        tags: [Tag { name: "rust" }]
                    },
                    Post { title: "Two" }
                ],
            })
            .await?;

            assert_eq!(post.user.name, "Taylor");
            assert_eq!(nested.user.name, "Dries");
            assert_eq!(jess.profile.as_ref().map(|profile| profile.bio.as_str()), Some("Hi"));
            assert_eq!(titles(&jess.posts), ["One", "Two"]);
            assert_eq!(jess.posts[0].tags.len(), 1);
            assert!(!jess.posts[1].tags.is_loaded());

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_nested_create_rolls_back_every_row_when_a_child_fails() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let counts = async || {
                Ok::<_, laravel::Error>((
                    User::query().count().await?,
                    Post::query().count().await?,
                    Comment::query().count().await?,
                ))
            };
            let before = counts().await?;

            let error = create!(User {
                name: "Jess",
                posts: [
                    Post {
                        title: "One",
                        comments: [Comment { body: "Kept?" }]
                    },
                    Post {
                        title: "Two",
                        comments: [Comment {}]
                    },
                ],
            })
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), "can't create a `Comment` without `body`");
            assert_eq!(
                counts().await?,
                before,
                "the user, both posts, and the first comment roll back"
            );

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_batch_creates_every_row_or_none() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let james = User::find_or_fail(3).await?;

            let error = create!([james.posts() { title: "One" }, james.posts() {}])
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "can't create a `Post` without `title`");
            assert_eq!(james.posts().count().await?, 0, "the first post rolls back");

            let posts = create!([
                Post {
                    title: "One",
                    user: &james
                },
                Post {
                    title: "Two",
                    user: &james
                }
            ])
            .await?;
            let titles: Vec<&str> = posts.iter().map(|post| post.title.as_str()).collect();
            assert_eq!(titles, ["One", "Two"]);
            assert_eq!(james.posts().count().await?, 2);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_nested_create_inside_a_transaction_uses_a_savepoint() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let users = User::query().count().await?;

            db::transaction(async |_| {
                create!(User {
                    name: "Jess",
                    posts: [Post { title: "Jess's post" }]
                })
                .await?;
                let failed = create!(User {
                    name: "Nuno",
                    posts: [Post { title: "Nuno's post" }, Post {}]
                })
                .await;
                assert!(failed.is_err());
                Ok(())
            })
            .await?;
            let names = User::query().order_by(User::id).pluck(User::name).await?;
            assert_eq!(names.len(), users as usize + 1);
            assert_eq!(
                names.last().map(String::as_str),
                Some("Jess"),
                "only the failed create rolls back"
            );
            assert_eq!(Post::query().filter(Post::title.eq("Jess's post")).count().await?, 1);
            assert_eq!(Post::query().filter(Post::title.eq("Nuno's post")).count().await?, 0);

            let rolled_back = db::transaction(async |_| {
                create!(User {
                    name: "Dries",
                    posts: [Post { title: "Dries's post" }]
                })
                .await?;
                Err::<(), _>(laravel::abort_with(409, "Rolled back."))
            })
            .await;
            assert!(rolled_back.is_err());
            assert_eq!(User::query().filter(User::name.eq("Dries")).count().await?, 0);
            assert_eq!(Post::query().filter(Post::title.eq("Dries's post")).count().await?, 0);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn join_table_writes_attach_detach_sync_and_toggle() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let post = Post::find_or_fail(3).await?;
            let tags = async || post.tags().query().order_by(Tag::id).pluck(Tag::id).await;

            post.tags().attach([1, 3]).await?;
            assert_eq!(tags().await?, [1, 3]);
            assert_eq!(post.tags().detach([3, 2]).await?, 1);
            assert_eq!(tags().await?, [1]);

            let changes = post.tags().sync([2, 3, 2]).await?;
            assert_eq!(
                changes,
                SyncChanges {
                    attached: vec![2, 3],
                    detached: vec![1],
                    updated: vec![],
                }
            );
            assert_eq!(tags().await?, [2, 3]);
            let unchanged = post.tags().sync([3, 2]).await?;
            assert_eq!(unchanged, SyncChanges::default());

            let toggled = post.tags().toggle([1, 3]).await?;
            assert_eq!(
                toggled,
                SyncChanges {
                    attached: vec![1],
                    detached: vec![3],
                    updated: vec![],
                }
            );
            assert_eq!(tags().await?, [1, 2]);
            assert_eq!(post.tags().count().await?, 2);

            assert_eq!(post.tags().update_join_row(2, db::values! { pinned: true }).await?, 1);
            let pinned: Vec<i64> = db::table("post_tag")
                .filter(db::col("pinned").eq(true))
                .pluck("tag_id")
                .await?;
            assert_eq!(pinned, [2]);
            let others = Post::find_or_fail(1)
                .await?
                .tags()
                .query()
                .order_by(Tag::id)
                .pluck(Tag::id)
                .await?;
            assert_eq!(others, [1, 2], "another post's join rows stay");

            Ok(())
        })
        .await
}

#[tokio::test]
async fn join_table_writes_take_pairs_of_related_models_and_join_row_values() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let post = Post::find_or_fail(3).await?;
            let pinned = async || -> laravel::Result<Vec<(i64, bool)>> {
                let rows: Vec<(i64, bool)> = db::table("post_tag")
                    .filter(db::col("post_id").eq(3))
                    .order_by("tag_id")
                    .select(["tag_id", "pinned"])
                    .get()
                    .await?;
                Ok(rows)
            };

            post.tags()
                .attach([(1, db::values! { pinned: true }), (2, db::values! { pinned: false })])
                .await?;
            post.tags().attach(3).await?;
            assert_eq!(pinned().await?, [(1, true), (2, false), (3, false)]);

            let changes = post.tags().sync(([1, 2], db::values! { pinned: true })).await?;
            assert_eq!(
                changes,
                SyncChanges {
                    attached: vec![],
                    detached: vec![3],
                    updated: vec![1, 2],
                }
            );
            assert_eq!(pinned().await?, [(1, true), (2, true)]);

            let toggled = post
                .tags()
                .toggle([(2, db::values! { pinned: false }), (3, db::values! { pinned: true })])
                .await?;
            assert_eq!((toggled.attached, toggled.detached), (vec![3], vec![2]));
            assert_eq!(pinned().await?, [(1, true), (3, true)]);

            Ok(())
        })
        .await
}

#[tokio::test]
async fn join_table_writes_take_models_or_keys_alone_or_in_lists() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let post = Post::find_or_fail(3).await?;
            let linked = async || post.tags().query().order_by(Tag::id).pluck(Tag::id).await;
            let all = Tag::query().order_by(Tag::id).get().await?;
            let (rust, php, go) = (&all[0], &all[1], &all[2]);

            post.tags().attach([php, go]).await?;
            post.tags().attach(rust).await?;
            assert_eq!(linked().await?, [1, 2, 3]);
            assert_eq!(post.tags().detach(go.id).await?, 1);
            assert_eq!(post.tags().detach(&[1, 2]).await?, 2);
            assert_eq!(linked().await?, Vec::<i64>::new());

            let synced = post.tags().sync(&all).await?;
            assert_eq!(synced.attached, [1, 2, 3]);
            let toggled = post.tags().toggle(vec![php.clone()]).await?;
            assert_eq!((toggled.attached, toggled.detached), (vec![], vec![2]));

            let pinned = vec![1, 3];
            let values = || db::values! { pinned: true };
            assert_eq!(post.tags().update_join_row(&pinned, values()).await?, 2);
            assert_eq!(post.tags().update_join_row(go.clone(), values()).await?, 1);
            let pinned: Vec<i64> = db::table("post_tag")
                .filter(db::col("post_id").eq(3) & db::col("pinned").eq(true))
                .order_by("tag_id")
                .pluck("tag_id")
                .await?;
            assert_eq!(pinned, [1, 3]);
            assert_eq!(post.tags().detach(&all[..]).await?, 2);

            Ok(())
        })
        .await
}

#[tokio::test]
#[should_panic(expected = "Post::comments isn't loaded; add `.with(Post::comments)` to the query")]
async fn reading_an_unloaded_relation_panics_with_the_call_that_loads_it() {
    app()
        .scope(async || {
            seed().await?;
            let post = Post::find_or_fail(1).await?;
            let _ = post.comments.len();
            Ok::<_, laravel::Error>(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_required_relation_with_no_row_fails_to_load_at_the_query() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            db::table("posts")
                .insert(db::values! { user_id: 99, title: "Lost" })
                .await?;
            let error = Post::query().with(Post::user).get().await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Post::user found no `User`; declare the field `BelongsTo<Option<User>>`"),
                "{error}"
            );
            assert_eq!(error.location().map(|location| location.file()), Some(file!()));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn serialization_writes_loaded_relations_and_counts() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let user = User::find_or_fail(2).await?;
            assert_eq!(serde_json::to_value(&user)?, json!({ "id": 2, "name": "Abigail" }));

            let user = User::query()
                .with(User::posts)
                .with(User::profile)
                .find_or_fail(2)
                .await?;
            assert_eq!(
                serde_json::to_value(&user)?,
                json!({
                    "id": 2,
                    "name": "Abigail",
                    "posts": [{ "id": 4, "user_id": 2, "editor_id": null, "title": "Four", "votes": 5 }],
                    "profile": { "id": 1, "user_id": 2, "bio": "Hi" },
                })
            );
            assert_eq!(
                serde_json::to_value(user.without_relations())?,
                json!({ "id": 2, "name": "Abigail" })
            );
            assert_eq!(user.posts.len(), 1);

            let user = User::query()
                .with_count(User::posts)
                .with_count(User::profile)
                .find_or_fail(1)
                .await?;
            let counted = serde_json::to_value(&user)?;
            assert_eq!(
                counted,
                json!({ "id": 1, "name": "Taylor", "posts_count": 3, "profile_count": 0 })
            );
            assert_eq!(
                serde_json::to_value(user.without_relations())?,
                json!({ "id": 1, "name": "Taylor" })
            );

            let post = Post::query()
                .with_count(Post::user)
                .with_count(Post::editor)
                .with_count(Post::tags)
                .find_or_fail(2)
                .await?;
            assert_eq!(
                serde_json::to_value(&post)?,
                json!({
                    "id": 2,
                    "user_id": 1,
                    "editor_id": null,
                    "title": "Two",
                    "votes": 30,
                    "user_count": 1,
                    "editor_count": 0,
                    "tags_count": 1,
                })
            );

            let user = User::query()
                .with(User::posts)
                .with_count(User::posts)
                .find_or_fail(2)
                .await?;
            let both = serde_json::to_value(&user)?;
            assert_eq!(
                both,
                json!({
                    "id": 2,
                    "name": "Abigail",
                    "posts": [{ "id": 4, "user_id": 2, "editor_id": null, "title": "Four", "votes": 5 }],
                    "posts_count": 1,
                })
            );

            let restored: User = serde_json::from_value(both.clone())?;
            assert_eq!(titles(&restored.posts), ["Four"]);
            assert_eq!(restored.posts.count(), 1);
            assert!(!restored.profile.is_loaded());
            assert_eq!(serde_json::to_value(&restored)?, both);

            let restored: User = serde_json::from_value(counted.clone())?;
            assert!(!restored.posts.is_loaded());
            assert_eq!(restored.posts.count(), 3);
            assert_eq!(serde_json::to_value(&restored)?, counted);

            let james: User = serde_json::from_value(json!({ "id": 3, "name": "James" }))?;
            assert!(!james.posts.is_loaded());
            assert_eq!(serde_json::to_value(&james)?, json!({ "id": 3, "name": "James" }));

            Ok(())
        })
        .await
}

#[tokio::test]
async fn relations_whose_model_and_field_names_snake_case_alike_stay_apart() -> laravel::Result<()> {
    use similar_relation_names::{User, UserPost};

    app()
        .scope(async || {
            seed().await?;
            let user = User::query().with(User::post_tags).find_or_fail(2).await?;
            let post = UserPost::query().with(UserPost::tags).find_or_fail(1).await?;

            assert_eq!(titles(&user.post_tags), ["Four"]);
            let tags: Vec<i64> = post.tags.iter().map(|tag| tag.id).collect();
            assert_eq!(tags, [1, 2]);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn relations_serialize_under_the_names_of_the_models_serde_rename_all() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let writer = Writer::query()
                .with(Writer::blog_posts.query(|posts| posts.filter(Post::title.eq("Four"))))
                .with_count(Writer::blog_posts)
                .find_or_fail(2)
                .await?;
            let serialized = serde_json::to_value(&writer)?;
            assert_eq!(
                serialized,
                json!({
                    "id": 2,
                    "name": "Abigail",
                    "blogPosts": [{ "id": 4, "user_id": 2, "editor_id": null, "title": "Four", "votes": 5 }],
                    "blogPostsCount": 1,
                })
            );

            let restored: Writer = serde_json::from_value(serialized)?;
            assert_eq!(
                (titles(&restored.blog_posts), restored.blog_posts.count()),
                (vec!["Four"], 1)
            );
            Ok(())
        })
        .await
}

#[tokio::test]
async fn updating_a_belongs_to_relation_replaces_the_loaded_model() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let abigail = User::find_or_fail(2).await?;
            let mut post = Post::query()
                .with(Post::user)
                .with(Post::editor)
                .find_or_fail(2)
                .await?;
            assert_eq!(post.user.name, "Taylor");

            update!(post {
                user: &abigail,
                editor: &abigail
            })
            .await?;

            assert_eq!(post.user_id, 2);
            assert_eq!(post.user.name, "Abigail");
            assert_eq!(post.editor.as_ref().map(|editor| editor.name.as_str()), Some("Abigail"));
            Ok(())
        })
        .await
}

#[tokio::test]
async fn refresh_reloads_the_relations_that_were_loaded() -> laravel::Result<()> {
    app()
        .scope(async || {
            seed().await?;
            let mut user = User::query().with(User::posts).find_or_fail(2).await?;
            db::table("posts")
                .insert(db::values! { user_id: 2, title: "Five" })
                .await?;

            user.refresh().await?;

            assert_eq!(titles(&user.posts), ["Four", "Five"]);
            assert!(!user.profile.is_loaded());
            Ok(())
        })
        .await
}
