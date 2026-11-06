# File storage

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [The public disk](#the-public-disk)
    - [S3-compatible disks](#s3-compatible-disks)
- [Obtaining disk instances](#obtaining-disk-instances)
- [Retrieving files](#retrieving-files)
    - [Downloading files](#urls-and-http-responses)
    - [File URLs](#file-urls)
    - [Temporary URLs](#temporary-urls)
    - [File metadata](#file-metadata)
- [Storing files](#reads-writes-and-metadata)
    - [Streaming large files](#streaming-large-files)
    - [Copying and moving files](#copying-and-moving)
    - [File uploads](#uploaded-files)
- [Deleting files](#deleting-files)
- [Directories](#directories)
- [Read-through disks](#read-through-disks)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Applications store all kinds of files: avatars that users upload, invoices you generate, exports for a nightly report. Laravel Rust's storage gives you one API for files on your server's disk and in S3-compatible object storage, so your code reads and writes files the same way wherever they live. Switching from local storage in development to S3 in production is a configuration change.

<a name="configuration"></a>
## Configuration

Files live on named disks. Each disk is a directory on your server, or a bucket in S3-compatible storage. `FILESYSTEM_DISK` names the default disk, which the functions in `laravel::storage` use. Laravel Rust defines these disks for you:

| Disk | Keeps files | Who may download them |
| --- | --- | --- |
| `local` | In `storage/app/private`. The default | Your handlers, and anyone with a [temporary URL](#temporary-urls) |
| `public` | In `storage/app/public` | Anyone, from `/storage` |
| `s3` | In the S3 bucket that the `AWS_*` variables configure | Whoever your bucket's policy allows |

You may add disks of your own in `src/config/filesystems.rs`. A local disk's root is relative to your application's base path:

```rust
// src/config/filesystems.rs
use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::config::{self, Env};

#[config::section]
fn filesystems(env: &Env) -> Filesystems {
    let mut filesystems = Filesystems::from_env(env);

    filesystems.add_disk("documents", LocalDisk::new("storage/app/documents"));

    filesystems
}
```

<a name="the-public-disk"></a>
### The public disk

The `public` disk is for files anyone may download, such as avatars. Laravel Rust serves its files from your application at `/storage`, so a file stored at `avatars/1.png` is at `https://example.com/storage/avatars/1.png`. There's no symbolic link to create.

A local disk you add isn't served unless you give it a mount, the URL path to serve it from. Add `public()` to let anyone download its files. Without it, only [temporary URLs](#temporary-urls) work:

```rust
filesystems.add_disk("images", LocalDisk::new("storage/app/images").mount("/images").public());

filesystems.add_disk("documents", LocalDisk::new("storage/app/documents").mount("/documents"));
```

Your application's routes take precedence over disk mounts.

<a name="s3-compatible-disks"></a>
### S3-compatible disks

To store files in Amazon S3, enable the `s3` Cargo feature and fill in the `AWS_*` variables in your `.env` file:

```ini
FILESYSTEM_DISK=s3

AWS_ACCESS_KEY_ID=your-key
AWS_SECRET_ACCESS_KEY=your-secret
AWS_DEFAULT_REGION=us-east-1
AWS_BUCKET=your-bucket
```

When you leave out the keys, the AWS SDK finds credentials the usual way, such as from an IAM role. Other S3-compatible services, such as Cloudflare R2, DigitalOcean Spaces, or MinIO, also need their endpoint. MinIO and some others need path-style URLs too:

```ini
AWS_ENDPOINT=https://objects.example.com
AWS_USE_PATH_STYLE_ENDPOINT=true
AWS_URL=https://cdn.example.com
```

`AWS_URL` sets the base of the disk's [public URLs](#file-urls), such as your CDN. Your bucket's policy decides who may download its files. Laravel Rust doesn't change a file's permissions, so a public URL for a private file doesn't make it downloadable.

To define another S3 disk, use `S3Disk` in your config file:

```rust
use laravel::config::filesystems::S3Disk;

let mut documents = S3Disk::new("acme-documents", "eu-west-1");
documents.public_url = Some("https://documents.example.com".into());

filesystems.add_disk("documents", documents);
```

<a name="obtaining-disk-instances"></a>
## Obtaining disk instances

The functions in `laravel::storage` use the default disk. This handler writes a file to it:

```rust
use laravel::prelude::*;
use laravel::storage;

pub async fn store() -> laravel::Result<Redirect> {
    storage::put("reports/monthly.csv", "name,total\nTaylor,42\n").await?;

    Ok(Redirect::back())
}
```

To use another disk, pass its name to `storage::disk`. The disk has the same methods:

```rust
storage::disk("s3")?.put("reports/monthly.csv", "name,total\nTaylor,42\n").await?;
```

You may use storage in handlers, commands, jobs, and anywhere else your application's code runs. Paths are relative to the disk's root, such as `reports/monthly.csv`. A path with a `..` segment, a leading `/`, or a backslash fails with `storage::InvalidPath`.

<a name="retrieving-files"></a>
## Retrieving files

`get` reads a file's contents. `json` reads a JSON file into any type that implements `Deserialize`:

```rust
use laravel::storage;

let contents = storage::get("reports/monthly.csv").await?;

let settings: serde_json::Value = storage::json("settings.json").await?;
```

`get` and `json` read the whole file into memory, so they refuse files over 8 MiB with a `storage::TooLarge` error. Use `get_with_limit(path, bytes)` to allow a larger file, or [stream](#streaming-large-files) it.

`exists` and `missing` tell you whether a file is there:

```rust
if storage::exists("reports/monthly.csv").await? {
    // ...
}
```

Reading a missing file fails with `storage::NotFound`. Returned from a handler, it's a server error, since a file your application expects is usually one it stored itself. When the request names the file, check for `NotFound` and respond with a `404`:

```rust
use laravel::prelude::*;
use laravel::storage::{self, NotFound};

pub async fn show(Params(name): Params<String>) -> laravel::Result<Response> {
    match storage::get(&format!("reports/{name}")).await {
        Ok(contents) => Ok(contents.into_response()),
        Err(error) if error.is::<NotFound>() => Err(laravel::abort(404)),
        Err(error) => Err(error),
    }
}
```

<a name="urls-and-http-responses"></a>
### Downloading files

To send a file to the user, return `download` from a handler. The browser saves the file with its name, and you may choose another name or content type. `response` shows the file in the browser instead, such as a PDF or an image. A missing file responds with a `404`:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

pub async fn invoice(user: Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<FileResponse> {
    // Check that the user may see the invoice...

    Ok(storage::download(&format!("invoices/{id}.pdf"))?.name("Invoice.pdf"))
}
```

Because the file goes through your handler, you may check the user's permission on every download. The response supports range requests, so browsers can resume large downloads and seek within videos.

<a name="file-urls"></a>
### File URLs

`url` returns a file's public URL. It works for the `public` disk, other local disks with `public()`, and S3 disks:

```rust
use laravel::storage;

let url = storage::disk("public")?.url("avatars/1.png").await?;
```

For the `public` disk, this is a URL such as `https://example.com/storage/avatars/1.png`. For an S3 disk, it starts with `AWS_URL` when you set one.

<a name="temporary-urls"></a>
### Temporary URLs

For a private file, create a temporary URL that works until a time you choose. Anyone with the URL may download the file until then, so check the user's permission before you hand one out:

```rust
use laravel::prelude::*;
use laravel::storage;

let url = storage::temporary_url("invoices/1.pdf", 5.minutes()).await?;
```

On a local disk, Laravel Rust signs the URL with your application key and serves the file from the disk's mount. On S3, the URL takes the browser straight to your bucket.

You may also let a browser upload a file straight to a disk. `temporary_upload_url` returns the URL, along with the method and headers the browser must send unchanged:

```rust
let upload = storage::temporary_upload_url("incoming/video.mp4", 5.minutes()).await?;

// Send upload.url, upload.method, and upload.headers to the browser...
```

<a name="file-metadata"></a>
### File metadata

`size`, `last_modified`, and `mime_type` return a file's details, and `metadata` returns all three at once:

```rust
use laravel::storage;

let bytes = storage::size("reports/monthly.csv").await?;

let modified = storage::last_modified("reports/monthly.csv").await?;
```

A MIME type comes from the file's name or the storage service, so don't trust it as proof of what the file holds.

<a name="reads-writes-and-metadata"></a>
## Storing files

`put` writes a file, replacing any file already at the path. It takes text or bytes, owned or borrowed. This stores a report, then an avatar downloaded with the [HTTP client](http-client.md):

```rust
use laravel::http::client;
use laravel::storage;

storage::put("reports/monthly.csv", "name,total\nTaylor,42\n").await?;

let avatar = client::get("https://example.com/avatars/taylor.png").ensure_successful().await?;

storage::put("avatars/1.png", avatar.bytes()).await?;
```

A local disk replaces the file only once the write succeeds, so a reader never sees half a file.

<a name="streaming-large-files"></a>
### Streaming large files

`read_stream` and `write_stream` move a file without holding all of it in memory. This copies a large export from one disk to another:

```rust
use laravel::storage;

let file = storage::disk("local")?.read_stream("exports/orders.csv").await?;

storage::disk("s3")?.write_stream("exports/orders.csv", file.stream).await?;
```

<a name="copying-and-moving"></a>
### Copying and moving files

`copy` and `move_to` copy or move a file on one disk. `copy_to_disk` and `move_to_disk` move a file to another disk, and `to` gives it a new path there:

```rust
use laravel::storage;

storage::copy("reports/annual.pdf", "archive/annual.pdf").await?;

let local = storage::disk("local")?;
let s3 = storage::disk("s3")?;

local.copy_to_disk(&s3, "reports/annual.pdf").await?;
local.move_to_disk(&s3, "reports/annual.pdf").to("archive/annual.pdf").await?;
```

Moving to another disk copies the file, then deletes the original. If the copy fails, the original stays where it was.

<a name="uploaded-files"></a>
### File uploads

Most files your users send you, such as avatars and documents, arrive as uploads. `store` saves an upload in a directory under a random name, with an extension that matches its contents. It returns the file's path on the disk, for you to keep in your database:

```rust
use laravel::prelude::*;

pub async fn update(request: Request) -> laravel::Result<Redirect> {
    let avatar = request.file("avatar").or_abort(422)?;

    let path = avatar.store("avatars").disk("public").await?;

    // Save the path on the user...

    Ok(Redirect::back())
}
```

Without `disk`, `store` uses the default disk. To choose the file's name, use `store_as`:

```rust
let path = avatar.store_as("avatars", "1.png").disk("public").await?;
```

Never name a file with the name the user's browser sent. It's the user's choice, and may be anything. [Validate](validation.md) uploads before you store them.

<a name="deleting-files"></a>
## Deleting files

`delete` removes a file. Deleting a file that isn't there succeeds:

```rust
use laravel::storage;

storage::delete("avatars/1.png").await?;
```

<a name="directories"></a>
## Directories

`files` lists the files in a directory, and `all_files` includes the files in its subdirectories too. `directories` and `all_directories` do the same for directories. Each returns a stream of paths. Collect it with `try_collect`:

```rust
use laravel::storage;
use laravel::stream::TryStreamExt;

let reports: Vec<String> = storage::files("reports")?.try_collect().await?;
```

`make_directory` creates a directory, and `delete_directory` removes one with everything in it. On S3, a directory is the shared start of its files' paths.

<a name="read-through-disks"></a>
## Read-through disks

When you move your files from one disk to another, such as from local storage to S3, a read-through disk lets your application use both while the move happens. It reads each file from its primary disk, or from its fallback when the primary doesn't have it. It writes to the primary:

```rust
use laravel::config::filesystems::ReadThroughDisk;

filesystems.add_disk("uploads", ReadThroughDisk::new("s3", "local"));
```

When a read finds a file on the fallback, the disk copies the file to the primary, so the next read finds it there. If that copy fails, the read still returns the file. To fail the read instead, add `throw_on_promotion_failure()`. To leave files on the fallback, add `without_promotion()`.

Deleting a file deletes it from both disks, so an old copy can't come back from the fallback.

<a name="testing"></a>
## Testing

`storage::fake` replaces a disk with a temporary directory for the rest of the test, even when the disk uses S3. Fake the disk before your test sends any requests:

```rust
use laravel::storage;
use laravel::testing::prelude::*;

#[laravel::test]
async fn avatars_can_be_uploaded(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("public")?;

    // Upload an avatar...

    disk.assert_exists("avatars/1.png").await;
    disk.assert_missing("avatars/2.png").await;
    disk.assert_contents("avatars/1.png", b"...").await;

    Ok(())
}
```

Each test's fake belongs to its own application, so tests that run at the same time never share files. [Testing](testing.md) shows how to upload a file in a test request.
