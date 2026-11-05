# Encryption

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Gracefully rotating encryption keys](#gracefully-rotating-encryption-keys)
- [Using the encrypter](#using-the-encrypter)
    - [Encrypting a value](#encrypting-a-value)
    - [Decrypting a value](#decrypting-a-value)
    - [Encrypting other types](#encrypting-other-types)

<a name="introduction"></a>
## Introduction

Sometimes you need to store a secret you'll read back later, such as a user's API token for another service. Hashing won't do, because you can't get the value back from a hash. The `laravel::crypt` module encrypts values with AES-256, and signs each one with a message authentication code (MAC), so a value that someone has changed fails to decrypt.

Laravel Rust uses the same encrypter for your [cookies](cookies.md), including the session cookie, so you're already using it.

<a name="configuration"></a>
## Configuration

The encrypter uses the key in the `APP_KEY` variable of your `.env` file. The `key:generate` command writes a secure random key there. You ran it when you [installed](installation.md) your application:

```shell
cargo run -- key:generate
```

Keep the key secret. Anyone with it can read your encrypted values and forge your cookies.

The default cipher, AES-256-CBC, is fine for most applications. You may choose `AES-128-CBC`, `AES-128-GCM`, or `AES-256-GCM` with `APP_CIPHER`.

<a name="gracefully-rotating-encryption-keys"></a>
### Gracefully rotating encryption keys

If you change your application's key, every encrypted cookie becomes unreadable, including the session cookie, so all your users are logged out. Anything else you encrypted with the old key can't be decrypted either.

To avoid this, list your old keys in `APP_PREVIOUS_KEYS`, separated by commas, exactly as they were set in `APP_KEY`:

```ini
APP_KEY="base64:J63qRTDLub5NuZvP+kb8YIorGS6qFYHKVo6u7179stY="
APP_PREVIOUS_KEYS="base64:2nLsGFGzyoae2ax3EF2Lyq/hH6QghBGLIq5uL+Gp8/w="
```

Laravel Rust always encrypts with the current key. To decrypt, it tries the current key first, then each previous key, so your users stay logged in. Keep a previous key for as long as you have data encrypted with it.

To replace a key that's already set, pass `--force` to `key:generate`, then move the old key into `APP_PREVIOUS_KEYS`:

```shell
cargo run -- key:generate --force
```

<a name="using-the-encrypter"></a>
## Using the encrypter

<a name="encrypting-a-value"></a>
### Encrypting a value

You may encrypt a string with `encrypt_string`. Say your `users` table has a nullable `github_token` column. This handler encrypts the token from a form before storing it:

```rust
use laravel::auth::Authenticated;
use laravel::crypt;
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct GitHubToken {
    #[validate(required)]
    token: String,
}

pub async fn store(Authenticated(mut user): Authenticated<User>, Valid(form): Valid<GitHubToken>) -> laravel::Result<Redirect> {
    let github_token = crypt::encrypt_string(&form.token)?;

    update!(user { github_token: Some(github_token) }).await?;

    Ok(Redirect::to("/settings"))
}
```

<a name="decrypting-a-value"></a>
### Decrypting a value

You may decrypt a value with `decrypt_string`. It returns an error when the value can't be decrypted, such as when someone changed it, or it was encrypted with a key you no longer have. This handler decrypts the token that the handler above stored, to sync the user's repositories:

```rust
use laravel::auth::Authenticated;
use laravel::crypt;
use laravel::prelude::*;

pub async fn sync(user: Authenticated<User>) -> laravel::Result<Redirect> {
    let Some(encrypted) = &user.github_token else {
        return Ok(Redirect::to("/settings"));
    };

    let Ok(token) = crypt::decrypt_string(encrypted) else {
        return Ok(Redirect::to("/settings").with("status", "Please connect your GitHub account again."));
    };

    // Call GitHub with the token...

    Ok(Redirect::to("/repositories"))
}
```

When you don't need to handle the failure, `crypt::decrypt_string(encrypted)?` responds with a server error instead.

<a name="encrypting-other-types"></a>
### Encrypting other types

To encrypt any value that implements `Serialize`, use `encrypt`. It encrypts the value as JSON, and `decrypt` turns it back into your type:

```rust
use laravel::crypt;

#[derive(Serialize, Deserialize)]
pub struct MailCredentials {
    pub username: String,
    pub password: String,
}

let credentials = MailCredentials { username: "taylor".into(), password: "secret".into() };
let payload = crypt::encrypt(&credentials)?;

let credentials: MailCredentials = crypt::decrypt(&payload)?;
```
