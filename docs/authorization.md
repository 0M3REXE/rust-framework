# Authorization

- [Introduction](#introduction)
- [Writing policies](#writing-policies)
    - [Where policies live](#where-policies-live)
    - [Denying with a message or a 404](#denying-with-a-message)
    - [Abilities without a record](#abilities-without-a-record)
    - [Guests](#guests)
    - [Allowing administrators everything](#before)
    - [Asynchronous checks](#asynchronous-checks)
- [Checking abilities](#checking-abilities)
    - [Checking the current user](#checking-the-current-user)
    - [Passing more arguments](#passing-more-arguments)
    - [Authorizing a form](#authorizing-a-form)
    - [Checking types other than users](#checking-types-other-than-users)
- [Sharing abilities with the frontend](#sharing-abilities-with-the-frontend)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

[Authentication](authentication.md) tells you who the user is. Authorization decides what they may do, such as whether a user may edit a post. Laravel Omega groups these rules into policies. A policy is a type whose methods each decide one ability, such as `update` or `delete`, for one kind of record.

You check an ability by passing the policy method itself, so a misspelled ability or a record of the wrong type doesn't compile:

```rust
user.authorize(PostPolicy::update, &post).await?;
```

<a name="writing-policies"></a>
## Writing policies

A policy is an `impl` block marked `#[policy]`, usually on a unit struct named after the record. Each method takes the user first, then the record, and returns whether the user may act:

```rust
use laravel::auth::policy;

pub struct PostPolicy;

#[policy]
impl PostPolicy {
    pub fn update(user: &User, post: &Post) -> bool {
        user.id == post.user_id
    }

    pub fn delete(user: &User, post: &Post) -> bool {
        user.id == post.user_id
    }
}
```

A policy method is an ordinary function. The macro keeps its signature as you wrote it, so you can call it directly, and editors show it as written. Name the methods after the actions they allow. The usual ones are `view_any`, `view`, `create`, `update`, `delete`, `restore`, and `force_delete`.

`#[policy]` treats every function in the block as an ability, so put helper functions in another `impl` block.

<a name="where-policies-live"></a>
### Where policies live

A policy is an ordinary struct, so put it anywhere and import it with `use`. Laravel Omega doesn't register or discover policies.

When the policy lives in its record's module, you can name the struct `Policy`, because the module already names the record:

```rust
// src/models/post.rs
pub struct Post {
    pub id: i64,
    pub user_id: i64,
}

pub struct Policy;

#[policy]
impl Policy {
    pub fn update(user: &User, post: &Post) -> bool {
        user.id == post.user_id
    }
}
```

Import the module, and the policy reads as `post::Policy`:

```rust
use crate::models::post::{self, Post};

user.authorize(post::Policy::update, &post).await?;

#[derive(Deserialize, Validate)]
#[validate(authorize(post::Policy::update, route("post")))]
pub struct UpdatePost {
    // ...
}
```

Name a record's module in the singular, such as `post`, and its [resource handler module](routing.md#resource-routes) in the plural, such as `posts`. A file can then import both without renaming either. A `post` variable doesn't clash with the `post` module, because Rust keeps modules and variables apart. The rest of this guide names policies `PostPolicy`. Both names work the same way.

<a name="denying-with-a-message"></a>
### Denying with a message or a 404

A method that returns `false` denies the action with a `403` and the message "This action is unauthorized." To give another response, return an `Access`:

```rust
use laravel::auth::{Access, policy};

#[policy]
impl PostPolicy {
    pub fn update(user: &User, post: &Post) -> Access {
        if user.id == post.user_id {
            Access::allow()
        } else {
            Access::deny("You do not own this post.")
        }
    }
}
```

| Constructor | Response to a denial |
| --- | --- |
| `Access::allow()` | None. The action is allowed |
| `Access::deny("...")` | A `403` with the message |
| `Access::deny_as_not_found()` | A `404`, as if the record didn't exist |
| `Access::deny_with_status(401)` | The status, with the status's own message |
| `false.into()` | A `403` with "This action is unauthorized." |

Use `deny_as_not_found` to hide records from users who may not know they exist, such as another team's projects.

<a name="abilities-without-a-record"></a>
### Abilities without a record

Some abilities don't involve a record, such as creating a post. Their methods take only the user:

```rust
pub fn create(user: &User) -> bool {
    user.role == Role::Writer
}
```

An ability that isn't about any one kind of record, such as viewing the admin dashboard, goes in a policy of its own, such as `AdminPolicy::view_dashboard`.

<a name="guests"></a>
### Guests

A method that takes `&User` denies guests without running. To let guests through, take an `Option<&User>`, which is `None` for a guest:

```rust
pub fn view(user: Option<&User>, post: &Post) -> bool {
    post.published || user.is_some_and(|user| user.id == post.user_id)
}
```

<a name="before"></a>
### Allowing administrators everything

To allow or deny every ability of a policy for some users, add a `before` method. It takes the user and returns `Option<bool>`:

```rust
#[policy]
impl PostPolicy {
    fn before(user: &User) -> Option<bool> {
        user.is_admin.then_some(true)
    }

    // ...
}
```

`#[policy]` runs `before` at the start of every other method of the policy. `Some(true)` allows the action, `Some(false)` denies it, and `None` lets the method decide. `before` doesn't run for guests.

To decide by ability, take the ability's name as a second argument, such as `fn before(user: &User, ability: &str)`. The name is the method's name, such as `"delete"`.

<a name="asynchronous-checks"></a>
### Asynchronous checks

A policy method can be async and return a `laravel::Result`, so it can query the database or resolve a [service](container.md):

```rust
pub async fn delete(user: &User, post: &Post) -> laravel::Result<Access> {
    let teams = laravel::resolve::<Teams>().await?;

    Ok(match teams.is_owner(user.id, post.team_id).await? {
        true => Access::allow(),
        false => Access::deny_as_not_found(),
    })
}
```

A method's error, such as a database outage, stops the request as an [operational error](errors.md), not a denial. An async method's future must be `Send`, as a handler's must. If it isn't, `#[policy]` reports the error at the method.

A policy method returns `bool`, `Access`, `laravel::Result<bool>`, or `laravel::Result<Access>`. It can take up to three arguments after the user.

<a name="checking-abilities"></a>
## Checking abilities

Your user type has two methods for checking abilities. Pass each one the policy method, then the method's other arguments:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::routing::Bound;

pub async fn update(user: Authenticated<User>, Bound(post): Bound<Post>) -> laravel::Result<Redirect> {
    user.authorize(PostPolicy::update, &post).await?;

    // Update the post...
}

pub async fn show(user: Authenticated<User>, Bound(post): Bound<Post>) -> laravel::Result<Response> {
    let can_delete = user.can(PostPolicy::delete, &post).await?;

    // ...
}
```

`authorize` returns an error for a denial, so `?` ends the handler with the [denial's response](#denying-with-a-message). `can` returns whether the action is allowed, so `Ok(false)` is a denial. Both fail with the policy method's error if it can't decide.

The methods come from the `Authorizable` trait, which the [prelude](README.md#the-prelude) imports. Every type that implements `Authenticatable` implements it. [`Bound<Post>`](routing.md#records-in-route-parameters) finds the post that the route's `{post}` parameter names.

<a name="checking-the-current-user"></a>
### Checking the current user

`Auth<User>` and `Request` have `can` and `authorize` for the current user, who may be a guest:

```rust
auth.authorize(PostPolicy::view, &post).await?;
request.authorize(PostPolicy::create, ()).await?;
```

A guest gets a `403` from `authorize` and `false` from `can`, unless the method takes an [`Option<&User>`](#guests). Pass `()` when the method takes no arguments after the user.

<a name="passing-more-arguments"></a>
### Passing more arguments

A method can take more arguments after the record, such as the category a post moves to:

```rust
pub async fn move_to(user: &User, post: &Post, category: &Category) -> laravel::Result<bool> {
    Ok(user.id == post.user_id && category.accepts_posts_from(user.id))
}
```

Pass two or three arguments as a tuple:

```rust
user.authorize(PostPolicy::move_to, (&post, &category)).await?;
```

<a name="authorizing-a-form"></a>
### Authorizing a form

A [form type](validation.md#authorizing-the-request) can name the policy method that decides who may submit it. Give each argument after the user as `route("...")`, the route parameter that names a record:

```rust
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
#[validate(authorize(PostPolicy::update, route("post")))]
pub struct UpdatePost {
    #[validate(required, max_length = 255)]
    title: String,
}

pub async fn update(Bound(post): Bound<Post>, Valid(input): Valid<UpdatePost>) -> laravel::Result<Redirect> {
    // Only users who may update the post get here, with a valid title.
}
```

`Valid<UpdatePost>` finds the post with [`request.model("post")`](routing.md#records-in-route-parameters) and checks `PostPolicy::update` for the current user before it validates the input. A user who may not update the post gets the denial's response, not validation errors. `Bound<Post>` gets the same post without another query.

For an ability without a record, leave out the arguments, as in `#[validate(authorize(PostPolicy::create))]`. List several records in the method's order, as in `authorize(PostPolicy::move_to, route("post"), route("category"))`.

`route("...")` passes records only. When a method needs another value, such as a plain route parameter, implement `ValidatesRequest` yourself:

```rust
impl ValidatesRequest for PinPost {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        let post: Post = request.model("post").await?;
        request.authorize(PostPolicy::pin, (&post, request.route_as::<u8>("slot")?)).await?;

        Ok(true)
    }
}
```

<a name="checking-types-other-than-users"></a>
### Checking types other than users

A policy can decide abilities for a type other than your user, such as a team on a plan with a project limit. Implement `Authorizable` for the type with an empty `impl`, and write the policy with the type first:

```rust
use laravel::auth::{Authorizable, policy};

impl Authorizable for Team {}

pub struct ProjectPolicy;

#[policy]
impl ProjectPolicy {
    pub fn create(team: &Team) -> bool {
        team.projects_count < team.plan.project_limit()
    }
}

team.authorize(ProjectPolicy::create, ()).await?;
```

Every method of a policy takes the same type first, so `before` applies to all of them. A policy whose methods take different types doesn't compile. Write a policy for each type instead.

<a name="sharing-abilities-with-the-frontend"></a>
## Sharing abilities with the frontend

Check abilities on the server, and send the results to the frontend so it can hide links and buttons. With [Inertia](inertia.md), pass them as props:

```rust
use laravel::inertia::{self, Response, props};

pub async fn show(user: Authenticated<User>, Bound(post): Bound<Post>) -> laravel::Result<Response> {
    let can = serde_json::json!({
        "update": user.can(PostPolicy::update, &post).await?,
        "delete": user.can(PostPolicy::delete, &post).await?,
    });

    inertia::render("posts/Show", props! { "post" => &post, "can" => can })
}
```

For abilities that every page needs, such as whether the user can create posts, share them from your Inertia middleware's [`share`](inertia.md#shared-data) with `request.can(PostPolicy::create, ())`. A hidden button doesn't protect anything, so the handler for the action still calls `authorize`.

<a name="testing"></a>
## Testing

Policy methods are ordinary functions, so a unit test can call them directly. `before` runs in a direct call too:

```rust
#[test]
fn authors_can_update_their_posts() {
    let author = User { id: 1, is_admin: false, ..User::default() };
    let post = Post { user_id: 1, ..Post::default() };

    assert!(PostPolicy::update(&author, &post).allowed());
}
```

To test a handler's authorization, send requests as different users with [`acting_as`](authentication.md#testing), and check the response:

```rust
app.put("/posts/1")
    .acting_as(&other_user)
    .json(json!({ "title": "Hello" }))
    .await
    .assert_forbidden()
    .assert_json_path("message", "You do not own this post.");
```
