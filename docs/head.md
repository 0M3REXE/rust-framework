# Head metadata

- [Introduction](#introduction)
- [Setting defaults](#setting-defaults)
    - [Titles](#titles)
    - [Error pages](#error-pages)
- [Metadata for routes](#metadata-for-routes)
- [Metadata for a page](#metadata-for-a-page)
    - [How layers combine](#how-layers-combine)
- [Open Graph and Twitter](#open-graph-and-twitter)
- [Icons, hints, and other tags](#icons-hints-and-other-tags)
- [Structured data](#structured-data)
- [Rendering the head](#rendering-the-head)
    - [In views](#in-views)
    - [In Inertia pages](#in-inertia-pages)
- [Metadata from packages](#metadata-from-packages)
- [Testing the head](#testing-the-head)

<a name="introduction"></a>
## Introduction

Search engines and link previews read a page's `<head>`: its title, description, canonical URL, robots rules, and social tags. `laravel::head` builds these tags on the server, so the first HTML response carries them, whether the page is a [view](views.md) or an [Inertia](inertia.md) page.

Every layer of metadata is a `Head`. The application sets defaults, routes add their own, handlers add the page's, and error pages add theirs:

```rust
use laravel::head::{self, Head};

pub async fn show(Params(id): Params<u64>, posts: Inject<Posts>) -> laravel::Result<View> {
    let post = posts.find(id).await?.or_abort(404)?;

    head::merge(Head::new().title(&post.title).description(&post.excerpt));

    Ok(view("posts.show", data! { post }))
}
```

Each tag has one owner. `description(..)` and `meta("description", ..)` write the same entry, so the later call wins and one tag renders.

<a name="setting-defaults"></a>
## Setting defaults

Without any configuration, a page's title ends with your application's name, such as `About · Laravel`, and a page without a title uses the name alone. To change the defaults, call `with_head` in `src/app.rs`. The callback receives the head configuration and the final config:

```rust
use laravel::head::{Head, OgType, Robots, TwitterCard};

Application::configure()
    .with_head(|head, config| {
        let name = &config.app.name;

        head.defaults(
            Head::new()
                .description("Build something great.")
                .canonical()
                .og_type(OgType::Website)
                .og_site_name(name)
                .twitter_card(TwitterCard::SummaryLargeImage)
                .preconnect("https://fonts.bunny.net"),
        );

        head.errors(Head::new().robots([Robots::NoIndex, Robots::Follow]));
    })
```

`canonical()` links to the current page's URL without its query string. The URL starts with the request's root, as [`url::to`](urls.md) does, so it follows your trusted proxies. To link elsewhere, use `canonical_url("/posts/1")`.

`canonical_with_query(["page"])` also links to the current page, but keeps the listed query parameters, so page 2 of a list links to `https://example.com/blog?page=2` while tracking parameters, such as `utm_source`, drop out. The kept parameters follow the order of your list, so the URL stays the same whatever order the request uses. A parameter that the request doesn't have is left out, and without any, the URL has no `?`.

<a name="titles"></a>
### Titles

A title in the defaults renders as written. Without one, the page's title is your application's name, such as `Laravel`. A title from any other layer renders through the title template, where `%s` stands for the page's title. The template defaults to `%s · {app name}`, so `title("About")` renders `About · Laravel`. The highest layer's template wins, so a route group can set `title_template("%s · Admin")`. To render titles as written everywhere, set the defaults' template to `%s`. To skip the template on one page, use `exact_title`.

A template must contain `%s` exactly once. Otherwise, `title_template` panics.

<a name="error-pages"></a>
### Error pages

Every error page gets its status reason as its title, such as `Not Found · Laravel`. `errors` adds metadata to every error page. `error` adds metadata to one status, and wins over `errors`:

```rust
head.errors(Head::new().robots([Robots::NoIndex, Robots::Follow]));
head.error(404, Head::new().description("The page you are looking for could not be found."));
```

The error handler records the status of each error it renders, so [error views](errors.md#error-pages), the Inertia error page, and your own [renderers](errors.md#rendering-errors) all get this metadata. Error metadata wins over route and handler metadata. On routes that run your Inertia middleware, its error page renders instead of error views. See [Error pages](errors.md#error-pages).

An error page has no canonical URL, so it leaves out the canonical link that the defaults, the route, or a handler added. To give error pages one, set it in the error metadata, such as `head.error(404, Head::new().canonical_url("/not-found"))`.

<a name="metadata-for-routes"></a>
## Metadata for routes

Routes, route groups, and resource routes take a `Head` with `with_head`:

```rust
use laravel::head::{Head, Robots};

route.get("/", welcome::show).with_head(Head::new().title("Welcome"));

route.view("/contact", "contact").with_head(Head::new().title("Contact Us").description("Get in touch."));

route.with_head(Head::new().robots(Robots::None)).prefix("/admin").group(|route| {
    route.get("/dashboard", admin::dashboard).with_head(Head::new().title("Dashboard"));
});
```

Groups nest, and an inner group's or a route's metadata wins over an outer group's. The method is `with_head` because `head` would read as the HTTP `HEAD` method.

<a name="metadata-for-a-page"></a>
## Metadata for a page

`head::merge` adds metadata to the current request. Call it in a handler or a middleware before the response renders:

```rust
use laravel::head::{self, Head, OgImage, OgType};

head::merge(
    Head::new()
        .title(&post.title)
        .og_type(OgType::Article)
        .og_image(OgImage::new(&post.hero_url).alt(&post.hero_alt).size(1200, 630)),
);

if post.is_draft() {
    head::merge(Head::new().hidden_from_robots());
}
```

`head::merge` takes anything that converts into a `Head`, so a model can describe its own page. Implement `From<&Post> for Head`, then call `head::merge(&post)`:

```rust
impl From<&Post> for Head {
    fn from(post: &Post) -> Self {
        Head::new().title(&post.title).description(&post.excerpt)
    }
}

head::merge(&post);
```

Calling `head::merge` outside a request panics.

<a name="how-layers-combine"></a>
### How layers combine

From lowest to highest, the layers are:

1. Your application's name as the title.
2. The defaults.
3. The route's groups and the route.
4. Every `head::merge` call, in order.
5. On an error page, the status reason as the title, then `errors`, then `error(status)`.

For a single value, such as the title or the description, the highest layer wins. A repeatable value, such as an Open Graph image or an alternate language, has a key that identifies it. Adding the same key again replaces the earlier entry in its position. A page's Open Graph images replace the defaults' images, and the same goes for videos and audio files.

<a name="open-graph-and-twitter"></a>
## Open Graph and Twitter

With the defaults above, this page:

```rust
head::merge(
    Head::new()
        .title("Introducing head metadata")
        .description("A fluent API for document head metadata.")
        .og_image(OgImage::new("https://example.com/social.jpg").alt("Introducing head metadata"))
        .og_image("https://example.com/gallery.jpg"),
);
```

renders these tags:

```html
<title>Introducing head metadata · Laravel</title>
<meta name="description" content="A fluent API for document head metadata.">
<link rel="canonical" href="https://example.com/posts/1">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Laravel">
<meta property="og:title" content="Introducing head metadata · Laravel">
<meta property="og:description" content="A fluent API for document head metadata.">
<meta property="og:image" content="https://example.com/social.jpg">
<meta property="og:image:alt" content="Introducing head metadata">
<meta property="og:image" content="https://example.com/gallery.jpg">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="Introducing head metadata · Laravel">
<meta name="twitter:description" content="A fluent API for document head metadata.">
<meta name="twitter:image" content="https://example.com/social.jpg">
<meta name="twitter:image:alt" content="Introducing head metadata">
<link rel="preconnect" href="https://fonts.bunny.net">
```

Crawlers need absolute URLs, so a path, such as `og_image("/images/social.jpg")`, resolves against the request's root when the head renders, as [`url::to`](urls.md) does. Outside a request, it resolves against `app.url`. Open Graph images, videos, audio files, their secure URLs, and `twitter_image` all resolve this way. A media entry's key is its URL as written, so the same image replaces itself across layers.

Once a head has an Open Graph tag, `og:title` and `og:description` fall back to the page's title and description. Once it has a Twitter tag, such as `twitter:card`, the Twitter title and description fall back to the Open Graph values, then to the page's, and `twitter:image` falls back to the first Open Graph image. A value you set always wins over a fallback.

<a name="icons-hints-and-other-tags"></a>
## Icons, hints, and other tags

`Head` has methods for the other common tags:

```rust
use laravel::head::{Feed, Head, Icon, ImageType, Link, Media, Preload};

Head::new()
    .theme_color("#ffffff")
    .theme_color_for(Media::Dark, "#111827")
    .application_name("Laravel")
    .color_scheme("light dark")
    .web_app_capable()
    .icon(Icon::new("/favicon.svg").mime(ImageType::Svg))
    .apple_touch_icon(Icon::new("/apple-touch-icon.png").sizes("180x180"))
    .manifest("/site.webmanifest")
    .preload("/fonts/inter.woff2", Preload::Font)
    .prev_page("/posts?page=1")
    .next_page("/posts?page=3")
    .alternate("fr", "https://example.com/fr/about")
    .feed(Feed::atom("/feed.atom").title("Laravel Atom"))
    .meta("format-detection", "telephone=no")
    .link(Link::new("search", "/opensearch.xml").attr("type", "application/opensearchdescription+xml"))
```

A font preload also gets `crossorigin`. On a paginated list, pair `prev_page` and `next_page` with `canonical_with_query(["page"])`, so each page is its own canonical URL instead of pointing at the first page. `meta` writes `property` for Open Graph names, such as `og:locale:alternate` and `article:author`, and `name` for the rest. Names that have a method of their own write the same entry, so `meta("og:image", url)` is `og_image(url)`. To choose the attribute or add a media query, use `meta_tag(Meta::property(..))` or `meta_tag(Meta::name(..).media(..))`.

Static tags, such as `charset` and `viewport`, belong in your layout.

<a name="structured-data"></a>
## Structured data

`schema` adds JSON-LD. The built-in types are `Article`, `BlogPosting`, `Product`, `Offer`, `Brand`, `Breadcrumbs`, `Faq`, `Organization`, `Person`, `WebPage`, and `WebSite`:

```rust
use laravel::head::schema::{Availability, Breadcrumbs, Offer, Product};

head::merge(
    Head::new()
        .schema(
            Product::new()
                .name(&product.name)
                .offers(Offer::new().price(product.price).currency("USD").availability(Availability::InStock)),
        )
        .schema(Breadcrumbs::new().item("Home", "https://example.com").item("Shop", "https://example.com/shop")),
);
```

`Thing::new("Recipe").set("name", "Pancakes")` builds any other type. For a type you use often, implement `Schema` for a `Serialize` struct:

```rust
use laravel::head::schema::Schema;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JobPosting {
    title: String,
}

impl Schema for JobPosting {
    fn schema_type(&self) -> &str {
        "JobPosting"
    }
}
```

A schema with an empty `@type`, or a null or empty value at any depth, is invalid. In [debug mode](configuration.md#debug-mode), an invalid schema fails the render with its type and the path of the bad value, such as ``the `Event` schema has an empty string at `name` ``. Outside debug mode, the head logs a warning and leaves the schema out.

<a name="rendering-the-head"></a>
## Rendering the head

<a name="in-views"></a>
### In views

Call `head()` in your layout's `<head>`:

```html
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    {{ head() }}
</head>
```

Load your assets after it with [`vite(..)`](templates.md#assets-with-vite). The skeleton builds one Vite entry, `resources/js/app.tsx`, which imports `resources/css/app.css` and starts the Inertia app. To load the stylesheet on its own in a server-rendered layout, add `resources/css/app.css` to the `input` list in `vite.config.ts`, then call `{{ vite("resources/css/app.css") }}`.

The head renders with the view, so call `head::merge` before your handler returns. Outside a request, such as in an email, `head()` renders the defaults without a canonical link. Another template engine can call `laravel::head::render()`.

<a name="in-inertia-pages"></a>
### In Inertia pages

The [root view](inertia.md#the-root-view) renders the head with `{{ inertia_head }}`. Each tag carries a `data-inertia` key, which the Inertia client uses to update the tag on later visits. When the page is [server-side rendered](inertia.md#server-side-rendering), `inertia_head` adds the elements that the SSR render added and the head doesn't own. Calling `head()` in a root view is an error, because `inertia_head` already renders the head.

Every page also gets the tags in a `head` prop, which the client reads with its `serverHead` option:

```ts
createInertiaApp({
    serverHead: true,
    // ...
});
```

The client owns no part of the title. Leave out the `title` callback, because it would decorate the server's title a second time. Partial reloads leave the prop out unless they ask for it, so the client keeps the last page's head. To rename the prop, call `head.inertia_prop("_head")` in `with_head`, and pass `serverHead: '_head'` to the client.

The client applies a page's `<Head>` elements after the server's head. A `<title>` in `<Head>`, or an element whose `head-key` is a key the server renders, such as `description`, wins once the page hydrates. The first HTML response still carries the server's tags, so a crawler that reads the HTML sees one value and the browser shows another. Set those values with `head::merge`, and keep `<Head>` for tags the server doesn't render.

<a name="metadata-from-packages"></a>
## Metadata from packages

A [package](packages.md) sets defaults and error metadata in its service provider's `register` method with `app.head()`:

```rust
fn register(&self, app: &mut Registrar) {
    app.head().defaults(Head::new().theme_color("#ffffff"));
}
```

The application's `with_head` runs after every package, so its settings win.

<a name="testing-the-head"></a>
## Testing the head

`assert_head` reads the `<head>` of an HTML response, or the `head` prop of an Inertia visit, so one test covers both:

```rust
#[laravel::test]
async fn post_pages_have_social_tags(app: Application) {
    app.get("/posts/1")
        .await
        .assert_head()
        .title("Hello World · Laravel")
        .meta("og:title", "Hello World · Laravel")
        .link("canonical", "http://localhost/posts/1")
        .missing("robots");
}
```

| Assertion | What it checks |
| --- | --- |
| `title(text)` | That the head has one `<title>`, with this text. |
| `meta(name, content)` | That a `<meta>` tag with this `name` or `property` has this content. |
| `link(rel, href)` | That a `<link>` tag has this `rel` and URL. |
| `has(key)` | That a tag matches the key. |
| `missing(key)` | That no tag matches the key. |
| `schema(type)` | That a JSON-LD schema has this `@type`, such as `Product`. |

A tag matches a key when its `data-inertia` key is the key, when it's the `<title>` and the key is `title`, when it's a `<meta>` tag whose `name` or `property` is the key, or when it's a `<link>` tag whose `rel` is the key. So `robots`, `og:title`, and `canonical` work for views and Inertia pages alike.

There is no request helper for Inertia visits, so send the headers that the Inertia client sends. A visit needs `x-inertia` and the current asset version, which a first visit's page carries. Without the version, the response is `409 Conflict`:

```rust
let version = app.get("/").await.assert_inertia().page().version.clone();

app.get("/posts/1")
    .header("x-inertia", "true")
    .header("x-inertia-version", &version)
    .await
    .assert_head()
    .title("Hello World · Laravel");
```

To check that a [partial reload](testing.md#testing-inertia-pages) leaves the head out, so the client keeps the last page's head, reload the page with `reload_only`:

```rust
app.get("/posts/1")
    .await
    .assert_inertia()
    .reload_only(&["reviews"])
    .await
    .missing("head");
```

`assert_head` fails on a response that's neither a `text/html` document nor an Inertia page, such as JSON or a feed. In an HTML document, it reads only the `<head>`, so a `<title>` inside an SVG in the body doesn't count.
