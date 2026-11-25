# Authorization

- [Introduction](#introduction)
- [Writing policies](#writing-policies)
    - [Policy responses](#denying-with-a-message)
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

While [authentication](authentication.md) identifies who the current user is, authorization determines which actions they are permitted to perform. For example, in a blog application, any user may read a published post, while only its author may edit or delete it.

Laravel organizes authorization rules into policies. Each policy is a struct whose methods define abilities (such as `update` or `delete`) for a specific model or resource. Because you pass the policy method itself when checking an ability, misspelled names or mismatched model types are caught at compile time:

```rust
user.authorize(PostPolicy::update, &post).await?;
```

<a name="writing-policies"></a>
## Writing policies

Define a policy by annotating an `impl` block with `#[policy]`, typically on a unit struct named after the model. Each method accepts the user first, followed by the model (if applicable), and returns whether the action is allowed.

For example, suppose each `Post` model stores the author's `user_id`. This policy in `src/policies/post.rs` allows only the author to update or delete a post:

```rust
use laravel::auth::policy;

use crate::models::{Post, User};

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

Declare the `policies` module in `src/lib.rs`, as [adding your own modules](structure.md#adding-your-own-modules) describes. There's nothing to register: you import a policy with `use` wherever you check it.

Name each method after the action it allows. The usual names are `view_any`, `view`, `create`, `update`, `delete`, `restore`, and `force_delete`, but you may add any ability your application needs.

> [!NOTE]
> `#[policy]` treats every function in the block as an ability, so put helper functions in a separate `impl` block.

<a name="denying-with-a-message"></a>
### Policy responses

A policy method returning `false` denies the action with a `403` status and the default message "This action is unauthorized." To return a custom denial message or status code, return an `Access` response instead:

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

Choose the appropriate `Access` constructor for the response you want:

| Constructor | Behavior |
| --- | --- |
| `Access::allow()` | Allows the action. |
| `Access::deny("...")` | Returns `403` with the given message. |
| `Access::deny_as_not_found()` | Returns `404`, hiding whether the record exists. |
| `Access::deny_with_status(401)` | Returns the given status code using its standard reason phrase. |

Use `deny_as_not_found` to hide records from users who shouldn't know they exist, such as another team's projects.

<a name="abilities-without-a-record"></a>
### Abilities without a record

Some abilities don't involve a record yet, such as creating a post. Their methods take only the user. This one lets users create posts once they've verified their email:

```rust
#[policy]
impl PostPolicy {
    pub fn create(user: &User) -> bool {
        user.email_verified_at.is_some()
    }

    // ...
}
```

Abilities that don't involve a specific model, such as viewing an admin dashboard, go in their own policy. For example, suppose your users have an `is_admin` column:

```rust
use laravel::auth::policy;

use crate::models::User;

pub struct AdminPolicy;

#[policy]
impl AdminPolicy {
    pub fn view_dashboard(user: &User) -> bool {
        user.is_admin
    }
}
```

<a name="guests"></a>
### Guests

By default, a policy method accepting `&User` automatically denies guests without running. To evaluate guests explicitly, accept `Option<&User>`, which receives `None` for unauthenticated visitors. For example, suppose posts have a `published` column so anyone may view published posts while only authors may view drafts:

```rust
#[policy]
impl PostPolicy {
    pub fn view(user: Option<&User>, post: &Post) -> bool {
        post.published || user.is_some_and(|user| user.id == post.user_id)
    }

    // ...
}
```

<a name="before"></a>
### Allowing administrators everything

You'll often want administrators to perform every action a policy covers. Rather than check `is_admin` in every method, add a `before` method. It takes the user and returns an `Option<bool>`:

```rust
#[policy]
impl PostPolicy {
    fn before(user: &User) -> Option<bool> {
        user.is_admin.then_some(true)
    }

    // ...
}
```

`before` runs at the start of every other method of the policy. `Some(true)` allows the action, `Some(false)` denies it, and `None` lets the method decide. It doesn't run for guests.

To decide by ability, take the ability's name as a second argument, as in `fn before(user: &User, ability: &str)`. The name is the method's name, such as `"delete"`.

<a name="asynchronous-checks"></a>
### Asynchronous checks

When an authorization check needs to query the database, make the policy method `async` and return `laravel::Result`. For example, this policy allows authors to delete a post only while it has no comments:

```rust
use laravel::auth::{Access, policy};

use crate::models::{Comment, Post, User};

#[policy]
impl PostPolicy {
    pub async fn delete(user: &User, post: &Post) -> laravel::Result<Access> {
        if user.id != post.user_id {
            return Ok(Access::deny("You do not own this post."));
        }

        if Comment::query().filter(Comment::post_id.eq(post.id)).exists().await? {
            return Ok(Access::deny("You can't delete a post with comments."));
        }

        Ok(Access::allow())
    }

    // ...
}
```

An error, such as a database outage, fails the request with a server error rather than denying it.

<a name="checking-abilities"></a>
## Checking abilities

Once your policy is defined, check abilities in your handlers using `authorize` or `can` on your user type, passing the policy method followed by any additional arguments.

In a handler, extract the signed-in user with `Authenticated<User>` and resolve the target model via [route model binding](models.md#route-model-binding):

```rust
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::models::{Post, User};
use crate::policies::post::PostPolicy;

pub async fn edit(user: Authenticated<User>, post: Post) -> laravel::Result<inertia::Response> {
    user.authorize(PostPolicy::update, &post).await?;

    inertia::render("Posts/Edit", props! { "post" => &post })
}

pub async fn show(user: Authenticated<User>, post: Post) -> laravel::Result<inertia::Response> {
    let can_delete = user.can(PostPolicy::delete, &post).await?;

    inertia::render("Posts/Show", props! { "post" => &post, "canDelete" => can_delete })
}
```

`authorize` returns an error when denied so `?` aborts the handler with the [configured status and message](#denying-with-a-message), while `can` returns a `bool` so you can branch on it yourself.

Both methods come from the `Authorizable` trait imported by the [prelude](prelude.md) and automatically implemented for every `Authenticatable` model.

<a name="checking-the-current-user"></a>
### Checking the current user

When a route is accessible to guests as well as signed-in users, call `can` or `authorize` on `Auth<User>` or `Request`. Pass `()` for abilities that take no arguments beyond the user:

```rust
use laravel::auth::Auth;
use laravel::inertia;
use laravel::prelude::*;

use crate::models::{Post, User};
use crate::policies::post::PostPolicy;

pub async fn show(auth: Auth<User>, post: Post) -> laravel::Result<inertia::Response> {
    auth.authorize(PostPolicy::view, &post).await?;

    // ...
}

pub async fn create(request: Request) -> laravel::Result<inertia::Response> {
    request.authorize(PostPolicy::create, ()).await?;

    // ...
}
```

Guests receive a `403` from `authorize` and `false` from `can` unless the policy method accepts [`Option<&User>`](#guests).

<a name="passing-more-arguments"></a>
### Passing more arguments

A policy method may accept up to three additional arguments after the user when a decision depends on multiple models. For example, suppose an author may move a post into a `Category` only if that category is unlocked:

```rust
use laravel::auth::policy;

use crate::models::{Category, Post, User};

#[policy]
impl PostPolicy {
    pub fn move_to(user: &User, post: &Post, category: &Category) -> bool {
        user.id == post.user_id && !category.locked
    }

    // ...
}
```

Pass two or three arguments as a tuple, in the method's order:

```rust
user.authorize(PostPolicy::move_to, (&post, &category)).await?;
```

<a name="authorizing-a-form"></a>
### Authorizing a form

A [form type](validation.md#authorizing-the-request) may name the policy method that decides who may submit it, so the handler doesn't call `authorize` itself. Give each argument after the user as `route("...")`, the route parameter that names a record:

```rust
use laravel::prelude::*;

use crate::models::Post;
use crate::policies::post::PostPolicy;

#[laravel::input]
#[validate(authorize(PostPolicy::update, route("post")))]
pub struct UpdatePost {
    #[validate(required, max_length = 255)]
    title: String,
}

pub async fn update(post: Post, Valid(input): Valid<UpdatePost>) -> laravel::Result<Redirect> {
    // Only users who may update the post get here, with a valid title...

    Ok(Redirect::back())
}
```

`Valid<UpdatePost>` checks `PostPolicy::update` for the current user before it validates the input. A user who may not update the post gets the denial's response, not validation errors.

For an ability without a record, leave out the arguments, as in `#[validate(authorize(PostPolicy::create))]`. List several records in the method's order, as in `authorize(PostPolicy::move_to, route("post"), route("category"))`.

<a name="checking-types-other-than-users"></a>
### Checking types other than users

A policy may decide abilities for a type other than your user, such as a team whose plan limits how many projects it has. Implement `Authorizable` for the type with an empty `impl`, and write the policy with the type first:

```rust
use laravel::auth::{Authorizable, policy};

use crate::models::Team;

impl Authorizable for Team {}

pub struct ProjectPolicy;

#[policy]
impl ProjectPolicy {
    pub fn create(team: &Team) -> bool {
        team.projects_count < team.project_limit
    }
}
```

Then check the team as you would a user, such as in a handler for the route `/teams/{team}/projects`:

```rust
pub async fn store(team: Team) -> laravel::Result<Redirect> {
    team.authorize(ProjectPolicy::create, ()).await?;

    // ...
}
```

Every method of a policy takes the same type first. To check abilities for both users and teams, write a policy for each.

<a name="sharing-abilities-with-the-frontend"></a>
## Sharing abilities with the frontend

Your pages often need to know what the user may do, so they can hide an **Edit** button from someone who can't edit. Check the abilities on the server, and send the results to the page. With [Inertia](inertia.md), pass them as props:

```rust
use laravel::inertia::{self, props};
use laravel::prelude::*;
use serde_json::json;

use crate::models::{Post, User};
use crate::policies::post::PostPolicy;

pub async fn show(user: Authenticated<User>, post: Post) -> laravel::Result<inertia::Response> {
    let can = json!({
        "update": user.can(PostPolicy::update, &post).await?,
        "delete": user.can(PostPolicy::delete, &post).await?,
    });

    inertia::render("Posts/Show", props! { "post" => &post, "can" => can })
}
```

For abilities that every page needs, such as whether the user may create posts, return them from your Inertia middleware's [`share`](inertia.md#shared-data) method, in `src/http/middleware`:

```rust
use laravel::http::Request;
use laravel::inertia::{self, Props, props};
use serde_json::json;

use crate::models::User;
use crate::policies::post::PostPolicy;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;

        Ok(props! {
            auth => json!({
                "user": user,
                "permissions": {
                    "post": { "create": request.can(PostPolicy::create, ()).await? },
                },
            }),
        })
    }
}
```

A hidden button doesn't protect anything, so the handler for the action must still call `authorize`.

<a name="testing"></a>
## Testing

To test a handler's authorization, send requests as different users with [`acting_as`](authentication.md#testing), and check each response:

```rust
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn only_the_author_may_update_a_post(app: Application) -> laravel::Result<()> {
    let author = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;
    let other = create!(User { name: "Abigail", email: "abigail@laravel.com", password: "password" }).await?;
    let post = create!(Post { user_id: author.id, title: "Hello", published: true }).await?;

    app.put(format!("/posts/{}", post.id))
        .acting_as(&other)
        .json(json!({ "title": "Goodbye" }))
        .await
        .assert_forbidden()
        .assert_json_path("message", "You do not own this post.");

    app.put(format!("/posts/{}", post.id))
        .acting_as(&author)
        .json(json!({ "title": "Goodbye" }))
        .await
        .assert_redirect();

    Ok(())
}
```

A policy method is an ordinary function, so a unit test may also call it directly with records you build in the test, as in `PostPolicy::update(&user, &post)`. `before` runs in a direct call too.
