# Encryption

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Gracefully Rotating Encryption Keys](#gracefully-rotating-encryption-keys)
- [Using the Encrypter](#using-the-encrypter)
    - [Encrypting a Value](#encrypting-a-value)
    - [Decrypting a Value](#decrypting-a-value)
    - [Encrypting Other Types](#encrypting-other-types)
    - [An Encrypter of Your Own](#an-encrypter-of-your-own)
- [Compatibility With PHP Laravel](#compatibility-with-laravel)

<a name="introduction"></a>
## Introduction

Laravel Omega's encryption services provide a simple, convenient interface for encrypting and decrypting text using AES-256 and AES-128 encryption. All of Laravel Omega's encrypted values are signed using a message authentication code (MAC), or encrypted with an authenticated mode, so that their underlying value can not be modified or tampered with once encrypted.

Laravel Omega uses the same encryption for your [cookies](cookies.md) and, when you turn it on, your [sessions](session.md).

<a name="configuration"></a>
## Configuration

Before using Laravel Omega's encrypter, you must set the `APP_KEY` variable in your `.env` file. Generate one with the `key:generate` command, which writes a cryptographically secure key for you:

```shell
cargo run -- key:generate
```

The cipher is chosen with `APP_CIPHER`. The default, `AES-256-CBC`, is a fine choice; `AES-128-CBC`, `AES-128-GCM` and `AES-256-GCM` are available too.

An application without a key still starts, so you can run commands like `key:generate`, but anything that needs encryption fails with instructions to generate one. A key that's set but invalid, such as one of the wrong length for the cipher, stops the application at startup.

<a name="gracefully-rotating-encryption-keys"></a>
### Gracefully Rotating Encryption Keys

If you change your application's encryption key, all authenticated user sessions will be logged out of your application. This is because every cookie, including session cookies, is encrypted by Laravel Omega. In addition, it will no longer be possible to decrypt any data that was encrypted with your previous encryption key.

To mitigate this issue, list your previous keys in the `APP_PREVIOUS_KEYS` variable, separated by commas:

```ini
APP_KEY="base64:J63qRTDLub5NuZvP+kb8YIorGS6qFYHKVo6u7179stY="
APP_PREVIOUS_KEYS="base64:2nLsGFGzyoae2ax3EF2Lyq/hH6QghBGLIq5uL+Gp8/w="
```

Laravel Omega always encrypts with the current key. When decrypting, it tries the current key first, then the previous keys, so your users can keep using your application while their data moves to the new key.

<a name="using-the-encrypter"></a>
## Using the Encrypter

<a name="encrypting-a-value"></a>
### Encrypting a Value

You may encrypt a value using `encrypt_string`. Every encrypted value is signed or authenticated, so it can't be tampered with:

```rust
let payload = laravel::crypt::encrypt_string("my secret")?;
```

<a name="decrypting-a-value"></a>
### Decrypting a Value

You may decrypt values using `decrypt_string`. If the value can not be properly decrypted, such as when the MAC is invalid, an error is returned:

```rust
match laravel::crypt::decrypt_string(&payload) {
    Ok(secret) => { /* ... */ }
    Err(error) => { /* The payload was tampered with, or encrypted with another key... */ }
}
```

These helpers use your application's key, through the [context](context.md), so they work anywhere your application is running.

<a name="encrypting-other-types"></a>
### Encrypting Other Types

`encrypt` and `decrypt` handle any serializable type, as JSON:

```rust
let payload = laravel::crypt::encrypt(&settings)?;
let settings: Settings = laravel::crypt::decrypt(&payload)?;
```

<a name="an-encrypter-of-your-own"></a>
### An Encrypter of Your Own

To encrypt with a key other than your application's, create an `Encrypter`:

```rust
use laravel::crypt::{Cipher, Encrypter};

let encrypter = Encrypter::new(&key, Cipher::Aes256Gcm)?;
let payload = encrypter.encrypt_string("my secret")?;
```

`Encrypter::generate_key(cipher)` generates a new random key, written the way `APP_KEY` expects it.

<a name="compatibility-with-laravel"></a>
## Compatibility With PHP Laravel

Laravel Omega produces exactly the same encrypted payloads as PHP Laravel's `Crypt`, and this is tested against payloads from PHP Laravel's own encrypter. A string encrypted by Laravel Omega decrypts in PHP Laravel, and vice versa, as long as both use the same key.

PHP Laravel serializes values other than strings with PHP's `serialize`, while Laravel Omega uses JSON, so only strings are interchangeable between the two.
