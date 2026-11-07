# Encryption

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Rotating your encryption key](#gracefully-rotating-encryption-keys)
- [Using the encrypter](#using-the-encrypter)
    - [Encrypting a value](#encrypting-a-value)
    - [Decrypting a value](#decrypting-a-value)
    - [Encrypting other types](#encrypting-other-types)

<a name="introduction"></a>
## Introduction

Sometimes you need to store a secret that you'll read back later, such as a user's API token for another service. A [hash](hashing.md) won't do, because you can't get the value back from it. The `laravel::crypt` module encrypts values with AES-256 and signs each one with a message authentication code (MAC), so a value that someone has changed fails to decrypt.

Laravel also uses the encrypter for your [cookies](cookies.md), including the session cookie, so your application depends on it even if you never call the module yourself.

<a name="configuration"></a>
## Configuration

The encrypter uses the key in the `APP_KEY` variable of your `.env` file. You set it when you [installed](installation.md) your application, by running the `key:generate` command, which writes a secure random key:

```shell
cargo run -- key:generate
```

Keep the key secret. Anyone who has it can read your encrypted values, forge your cookies, and create [signed URLs](urls.md#signed-urls) that your application trusts.

The default cipher, AES-256-CBC, is fine for most applications. You may choose `AES-128-CBC`, `AES-128-GCM`, or `AES-256-GCM` with `APP_CIPHER`. Set it before you generate your key, because the AES-128 ciphers take a shorter key. Changing the cipher later makes everything you've encrypted unreadable, even with your old keys in `APP_PREVIOUS_KEYS`.

<a name="gracefully-rotating-encryption-keys"></a>
### Rotating your encryption key

If you change your application's key, every encrypted cookie becomes unreadable, including the session cookie, so all your users are logged out. Anything else you encrypted with the old key can't be decrypted either.

To avoid this, list your old keys in `APP_PREVIOUS_KEYS`, separated by commas, exactly as they were set in `APP_KEY`:

```ini
APP_KEY="base64:J63qRTDLub5NuZvP+kb8YIorGS6qFYHKVo6u7179stY="
APP_PREVIOUS_KEYS="base64:2nLsGFGzyoae2ax3EF2Lyq/hH6QghBGLIq5uL+Gp8/w="
```

Laravel always encrypts with the current key. To decrypt, it tries the current key first, then each previous key, so your users stay logged in, and the signed URLs and password reset links you've already sent keep working.

To rotate the key, copy the current `APP_KEY` into `APP_PREVIOUS_KEYS`, then generate a new key. `key:generate` refuses to replace a key that's already set, so pass `--force`:

```shell
cargo run -- key:generate --force
```

Values you stored in your database stay encrypted with the old key until you encrypt them again, so keep a previous key for as long as you have data encrypted with it.

<a name="using-the-encrypter"></a>
## Using the encrypter

<a name="encrypting-a-value"></a>
### Encrypting a value

You may encrypt a string with `encrypt_string`. Say your `users` table has a nullable `github_token` column, and your settings page lets users paste in a GitHub token. This handler encrypts the token before storing it:

```rust
use laravel::auth::Authenticated;
use laravel::crypt;
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::Valid;

#[laravel::form]
#[validate(authenticated)]
pub struct GitHubToken {
    #[validate(required)]
    token: String,
}

pub async fn store(
    Authenticated(mut user): Authenticated<User>,
    Valid(form): Valid<GitHubToken>,
) -> laravel::Result<Redirect> {
    let github_token = crypt::encrypt_string(&form.token)?;

    update!(user { github_token: Some(github_token) }).await?;

    Ok(Redirect::to("/settings"))
}
```

<a name="decrypting-a-value"></a>
### Decrypting a value

You may decrypt a value with `decrypt_string`. It returns an error when the value can't be decrypted, such as when someone changed it, or when it was encrypted with a key you no longer have. This handler decrypts the token that the handler above stored, to sync the user's repositories:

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

When you don't need to handle the failure, return it with `crypt::decrypt_string(encrypted)?`, and the request gets a server error instead.

<a name="encrypting-other-types"></a>
### Encrypting other types

To encrypt a value that isn't a string, such as a struct, use `encrypt`. It encrypts any value that implements `Serialize`, as JSON, and `decrypt` turns it back into your type. This [social login](social-login.md) callback stores both of the tokens GitHub issues, in a nullable `github_tokens` column:

```rust
use laravel::auth::Authenticated;
use laravel::auth::social::{self, Provider};
use laravel::crypt;
use laravel::model::update;
use laravel::prelude::*;

#[derive(Serialize, Deserialize)]
pub struct GitHubTokens {
    pub access: String,
    pub refresh: Option<String>,
}

pub async fn github_callback(Authenticated(mut user): Authenticated<User>) -> laravel::Result<Redirect> {
    let token = social::user(Provider::GitHub).await?.token;

    let github_tokens = crypt::encrypt(GitHubTokens {
        access: token.access,
        refresh: token.refresh,
    })?;

    update!(user { github_tokens: Some(github_tokens) }).await?;

    Ok(Redirect::to("/repositories"))
}
```

When you read the column back, name the type that `decrypt` should return:

```rust
if let Some(encrypted) = &user.github_tokens {
    let tokens: GitHubTokens = crypt::decrypt(encrypted)?;

    // Call GitHub with tokens.access...
}
```
