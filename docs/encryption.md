# Encryption

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Gracefully rotating encryption keys](#gracefully-rotating-encryption-keys)
- [Using the encrypter](#using-the-encrypter)
    - [Encrypting a value](#encrypting-a-value)
    - [Decrypting a value](#decrypting-a-value)
    - [Encrypting other types](#encrypting-other-types)
    - [An encrypter of your own](#an-encrypter-of-your-own)

<a name="introduction"></a>
## Introduction

Laravel Omega gives you authenticated encryption out of the box, so you can hand a secret to a browser or a database and trust that it comes back unread and unchanged. The encrypter uses AES-256 or AES-128, and every value carries a message authentication code (MAC) or uses GCM. A payload that someone has tampered with fails to decrypt.

The same encrypter protects your [cookies](cookies.md), including cookie sessions, and your other [session](session.md) drivers when `SESSION_ENCRYPT=true`.

<a name="configuration"></a>
## Configuration

Set the `APP_KEY` variable in your `.env` file before you use the encrypter. The `key:generate` command writes a secure key for you:

```shell
cargo run -- key:generate
```

Choose the cipher with `APP_CIPHER`. The default is `AES-256-CBC`. `AES-128-CBC`, `AES-128-GCM`, and `AES-256-GCM` are also available.

Your application starts even with a missing or invalid key, so you can always run `key:generate`. Anything that needs encryption fails until the key is valid. To replace a key that's already set, even an invalid one, pass `--force`:

```shell
cargo run -- key:generate --force
```

> [!WARNING]
> Data encrypted with the old key becomes unreadable unless you keep that key as a [previous key](#gracefully-rotating-encryption-keys).

<a name="gracefully-rotating-encryption-keys"></a>
### Gracefully rotating encryption keys

Changing your application's key makes every encrypted cookie unreadable, including the session cookie, which logs your users out. To avoid that, list your old keys in `APP_PREVIOUS_KEYS`, separated by commas:

```ini
APP_KEY="base64:J63qRTDLub5NuZvP+kb8YIorGS6qFYHKVo6u7179stY="
APP_PREVIOUS_KEYS="base64:2nLsGFGzyoae2ax3EF2Lyq/hH6QghBGLIq5uL+Gp8/w="
```

Laravel Omega always encrypts with the current key. To decrypt, it tries the current key first and then each previous key. Keep a previous key for as long as you need to read data encrypted with it.

List each previous key exactly as it was set in `APP_KEY`, including its `base64:` prefix. A previous key that isn't valid for the cipher makes encryption fail, with an error naming its position in the list.

<a name="using-the-encrypter"></a>
## Using the encrypter

<a name="encrypting-a-value"></a>
### Encrypting a value

To encrypt a value, use the `encrypt_string` function:

```rust
let payload = laravel::crypt::encrypt_string("my secret")?;
```

<a name="decrypting-a-value"></a>
### Decrypting a value

To decrypt a value, use `decrypt_string`. If the value can't be decrypted, for example because its MAC is invalid, it returns an error:

```rust
match laravel::crypt::decrypt_string(&payload) {
    Ok(secret) => { /* ... */ }
    Err(error) => { /* The payload was tampered with, or encrypted with another key... */ }
}
```

These functions read your application's key from the [context](context.md), so they work anywhere your application is running.

<a name="encrypting-other-types"></a>
### Encrypting other types

To encrypt any serializable type, use `encrypt` and `decrypt`. They store the value as JSON:

```rust
let payload = laravel::crypt::encrypt(&settings)?;
let settings: Settings = laravel::crypt::decrypt(&payload)?;
```

<a name="an-encrypter-of-your-own"></a>
### An encrypter of your own

To encrypt with a key other than your application's, create an `Encrypter` from the raw key bytes. AES-128 needs a 16-byte key, and AES-256 a 32-byte key:

```rust
use laravel::crypt::{Cipher, Encrypter};

let encrypter = Encrypter::new(&key, Cipher::Aes256Gcm)?;
let payload = encrypter.encrypt_string("my secret")?;
```

`Encrypter::generate_key(cipher)` generates a random key in the `base64:...` format `APP_KEY` uses. That string isn't raw bytes, so don't pass it to `new`. To build an encrypter from an encoded key and its cipher, use `Encrypter::from_config(&app_config)` with an `App` configuration section.
