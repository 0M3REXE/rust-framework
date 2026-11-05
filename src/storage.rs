//! Named local and S3 storage, streaming transfers, and read-through disks.
//!
//! ```no_run
//! # async fn example() -> laravel::Result<()> {
//! use laravel::storage;
//!
//! let invoices = storage::disk("local")?;
//! invoices.put("invoices/paid.txt", "Paid").await?;
//! assert_eq!(invoices.get("invoices/paid.txt").await?, "Paid");
//! # Ok(()) }
//! ```
//!
//! Paths are relative to a disk's root. Absolute paths, `..` segments, and backslashes fail with
//! [`InvalidPath`], and local operations can't follow symbolic links outside the root. The
//! `.laravel-storage-` file name prefix is reserved for the temporary files that writes use.
//!
//! A local write replaces its file only after every byte is written. On Unix, it creates files
//! with mode `0644` on public disks and `0600` on others. Once a local operation starts,
//! cancelling its caller doesn't stop it, so a directory deletion can finish after the caller
//! stops waiting. S3 writes upload large files in 8 MiB parts, at most 10,000 of them, which
//! limits a streamed upload to about 78 GiB. A failed upload is aborted, but a crashed process can
//! leave an unfinished upload in the bucket, which a bucket lifecycle rule can remove.
//!
//! Moving a file within a local disk renames it and keeps its metadata. Other transfers copy the
//! bytes and may not keep all of it. A disk from [`build`] isn't mounted, so it can't generate
//! file URLs, but a handler can return its [download responses](Disk::download).
//!
//! # Read-through disks
//!
//! A [read-through disk](crate::config::filesystems::ReadThroughDisk) reads from its primary disk,
//! then from its fallback when the primary has no file. If the primary has the file but can't
//! read it, the read fails rather than trying the fallback. Other operations go here:
//!
//! | Operation | Disk |
//! | --- | --- |
//! | Write | Primary |
//! | List or create a directory | Primary only |
//! | Existence or metadata | Primary, then fallback, without copying |
//! | Public or temporary download URL | Primary if the file exists there, otherwise fallback, without copying |
//! | Temporary upload URL | Primary |
//! | Delete a file or directory | Fallback first, then primary |
//!
//! If an operation fails after changing one disk, the change stays. `copy` writes to the primary
//! without promoting the original path. `move_to` moves the primary's file if it has one,
//! otherwise copies the fallback's file to the new path on the primary and deletes the original
//! from the fallback. Transfers to another disk read through the source, promotion included. A
//! range request reads and discards the bytes before the range, and with promotion, copies the
//! whole file to the primary.
//!
//! # URLs and responses
//!
//! A temporary download URL can't upload a file, and an upload URL can't download one. Local
//! uploads through a temporary URL stream to disk under the global
//! [`LimitUploads`](crate::http::middleware::LimitUploads) limit, whatever their content type,
//! and replace the destination only after the write succeeds. An S3 temporary URL sends the
//! browser to the S3 endpoint, which the browser must be able to reach. Changing its hostname,
//! such as to a CDN's, breaks its signature.
//!
//! [`download`](Disk::download) and [`response`](Disk::response) support `HEAD` requests and a
//! single byte range. On S3, a request whose object changes between the size check and the read
//! fails rather than sending bytes with wrong range headers.
//!
//! A [fake] disk without a mount, such as a faked S3 disk, still generates URLs: `url`
//! returns an application URL under the disk's name, such as `https://example.com/s3/avatar.png`,
//! and temporary URLs add `expires` and `operation` parameters without a signature. The
//! application doesn't serve them.

mod disk;
mod error;
mod local;
#[cfg(feature = "s3")]
mod s3;
mod testing;
pub(crate) mod web;

use self::disk::{Backend, Store};
pub use self::disk::{ByteStream, Contents, Disk, EntryStream, Metadata, ReadFile, Transfer};
pub use self::error::{InvalidPath, NotFound, TooLarge};
use self::local::{Fake, Local};
pub use self::testing::{FakeDisk, fake};
pub use self::web::{FileResponse, SignedRequest};
use crate::{
    Result,
    config::filesystems::{DiskConfig, Filesystems},
    container::Inject,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// Application-scoped disk registry. Lookup validates configuration but opens no connections.
#[derive(Debug)]
pub struct StorageManager {
    config: Filesystems,
    base_path: PathBuf,
    registry: Mutex<Registry>,
}

#[derive(Debug, Default)]
struct Registry {
    disks: BTreeMap<String, Disk>,
    resolved: bool,
}

impl StorageManager {
    /// Create a registry. Relative local roots resolve against `base_path`.
    pub fn new(config: &Filesystems, base_path: &Path) -> Self {
        Self {
            config: config.clone(),
            base_path: base_path.into(),
            registry: Mutex::new(Registry::default()),
        }
    }

    /// Resolve a named disk, without connecting or touching its root directory.
    ///
    /// # Errors
    /// Returns unknown names, invalid configuration, or cyclic read-through definitions.
    pub fn disk(&self, name: &str) -> Result<Disk> {
        let mut registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
        registry.resolved = true;
        self.resolve(name, &mut registry.disks, &mut Vec::new())
    }

    fn resolve(&self, name: &str, disks: &mut BTreeMap<String, Disk>, visiting: &mut Vec<String>) -> Result<Disk> {
        if let Some(disk) = disks.get(name) {
            return Ok(disk.clone());
        }
        if visiting.iter().any(|n| n == name) {
            return Err(error::config(format!(
                "read-through disk `{name}` reads through itself"
            )));
        }
        let config = self.config.disks.get(name).ok_or_else(|| error::unknown_disk(name))?;

        visiting.push(name.into());
        let disk = self.open(config, |name| self.resolve(name, disks, visiting))?;
        visiting.pop();

        disks.insert(name.into(), disk.clone());
        Ok(disk)
    }

    /// Resolve the configured default disk.
    ///
    /// # Errors
    /// Returns the same configuration errors as `disk`.
    pub fn default_disk(&self) -> Result<Disk> {
        self.disk(&self.config.default)
    }

    pub(crate) fn owns_mount(&self, store: &Store, path: &str) -> bool {
        let Some((name, _)) = web::mounted_disk(&self.config, path) else {
            return false;
        };
        let registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
        registry
            .disks
            .get(name)
            .is_some_and(|registered| {
                matches!((&*registered.0, store), (Backend::Store(Store::Local(a)), Store::Local(b)) if Arc::ptr_eq(a, b))
            })
    }

    /// Build an on-demand disk without registering a name.
    ///
    /// # Errors
    /// Returns invalid configuration or missing referenced disks.
    pub fn build(&self, config: impl Into<DiskConfig>) -> Result<Disk> {
        self.open(&config.into(), |name| self.disk(name))
    }

    fn open(&self, config: &DiskConfig, mut named: impl FnMut(&str) -> Result<Disk>) -> Result<Disk> {
        let backend = match config {
            DiskConfig::Local(config) => {
                if config.root.as_os_str().is_empty() {
                    return Err(error::config("the local disk's root is empty"));
                }
                Backend::Store(Store::Local(Arc::new(Local::new(
                    self.base_path.join(&config.root),
                    config,
                ))))
            }
            DiskConfig::S3(config) => {
                if config.bucket.is_empty() || config.region.is_empty() {
                    return Err(error::config("S3 disks need a bucket and a region"));
                }
                for url in [&config.endpoint, &config.public_url].into_iter().flatten() {
                    let parsed = url::Url::parse(url)
                        .map_err(|parse| error::config(format!("the S3 URL `{url}` isn't valid: {parse}")))?;
                    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                        return Err(error::config(format!("the S3 URL `{url}` isn't an HTTP or HTTPS URL")));
                    }
                }
                #[cfg(feature = "s3")]
                {
                    Backend::Store(Store::S3(s3::S3::new(config.clone())))
                }
                #[cfg(not(feature = "s3"))]
                {
                    return Err(error::unsupported("enable the `s3` feature to use S3 disks"));
                }
            }
            DiskConfig::ReadThrough(config) => Backend::ReadThrough {
                primary: named(&config.primary)?,
                fallback: named(&config.fallback)?,
                promotion: config.promotion,
            },
        };
        Ok(Disk(Arc::new(backend)))
    }

    /// Replace an unresolved disk with an isolated temporary local disk.
    ///
    /// Install fakes before resolving any disks; existing disk handles are never silently replaced.
    /// A fake of a disk without a mount generates unsigned application URLs under the disk's name.
    /// # Errors
    /// Returns an error after resolution has started, for unknown names, or if a temp directory cannot be made.
    pub fn fake(&self, name: &str) -> Result<FakeDisk> {
        let mut registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
        if registry.resolved {
            return Err(error::unsupported("install storage fakes before resolving disks"));
        }
        if !self.config.disks.contains_key(name) {
            return Err(error::unknown_disk(name));
        }
        let config = match self.config.disks.get(name) {
            Some(DiskConfig::Local(config)) => Some(config),
            _ => None,
        };
        let local = Local::fake(Fake::new(name)?, config);
        let disk = Disk(Arc::new(Backend::Store(Store::Local(Arc::new(local)))));
        registry.disks.insert(name.into(), disk.clone());
        Ok(FakeDisk(disk))
    }
}

/// Resolve the application's storage manager.
///
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn manager() -> Inject<StorageManager> {
    crate::container::built("laravel::storage::manager()")
}

/// Resolve a named disk.
///
/// # Errors
/// Returns invalid disk configuration.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn disk(name: &str) -> Result<Disk> {
    manager().disk(name)
}

/// Resolve the default disk.
///
/// # Errors
/// Returns invalid disk configuration.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn default_disk() -> Result<Disk> {
    manager().default_disk()
}

/// Build an unregistered disk using the application's base path and registry.
///
/// # Errors
/// Returns invalid disk configuration.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn build(config: impl Into<DiskConfig>) -> Result<Disk> {
    manager().build(config)
}

macro_rules! default_disk_operation {
    ($( $(#[$meta:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $output:ty; )*) => { $(
        $(#[$meta])*
        ///
        /// # Errors
        /// Returns disk configuration or operation errors.
        /// # Panics
        /// Panics outside an application context.
        pub async fn $name($($arg: $ty),*) -> $output {
            default_disk()?.$name($($arg),*).await
        }
    )* };
}

default_disk_operation! {
    /// Write bytes on the default disk.
    fn put(path: &str, contents: impl Contents) -> Result<()>;
    /// Read bytes from the default disk with the default buffered-read limit.
    fn get(path: &str) -> Result<bytes::Bytes>;
    /// Read bytes from the default disk with an explicit limit.
    fn get_with_limit(path: &str, limit: u64) -> Result<bytes::Bytes>;
    /// Open a stream on the default disk.
    fn read_stream(path: &str) -> Result<ReadFile>;
    /// Write a stream on the default disk.
    fn write_stream(path: &str, stream: ByteStream) -> Result<()>;
    /// Check whether a file exists on the default disk.
    fn exists(path: &str) -> Result<bool>;
    /// Check whether a file is missing on the default disk.
    fn missing(path: &str) -> Result<bool>;
    /// Delete a file from the default disk.
    fn delete(path: &str) -> Result<()>;
    /// Read metadata on the default disk.
    fn metadata(path: &str) -> Result<Metadata>;
    /// Read a file's size on the default disk.
    fn size(path: &str) -> Result<u64>;
    /// Read a file's modification time on the default disk.
    fn last_modified(path: &str) -> Result<Option<std::time::SystemTime>>;
    /// Read a file's MIME type on the default disk.
    fn mime_type(path: &str) -> Result<Option<String>>;
    /// Copy a file on the default disk.
    fn copy(path: &str, destination: &str) -> Result<()>;
    /// Move a file on the default disk.
    fn move_to(path: &str, destination: &str) -> Result<()>;
    /// Create a directory on the default disk.
    fn make_directory(path: &str) -> Result<()>;
    /// Check whether a directory exists on the default disk.
    fn directory_exists(path: &str) -> Result<bool>;
    /// Delete a directory on the default disk.
    fn delete_directory(path: &str) -> Result<()>;
    /// Persist an upload on the default disk.
    fn put_file(directory: &str, file: &crate::http::UploadedFile) -> Result<String>;
    /// Persist an upload with an explicit filename on the default disk.
    fn put_file_as(directory: &str, file: &crate::http::UploadedFile, name: &str) -> Result<String>;
    /// Generate a public URL on the default disk. The disk must support public URLs.
    fn url(path: &str) -> Result<String>;
    /// Generate a temporary download URL on the default disk.
    fn temporary_url(path: &str, expiration: impl Into<crate::time::Moment>) -> Result<String>;
    /// Generate a temporary upload URL with its required method and headers on the default disk.
    fn temporary_upload_url(path: &str, expiration: impl Into<crate::time::Moment>) -> Result<SignedRequest>;
}

macro_rules! default_disk_listing {
    ($( $(#[$meta:meta])* fn $name:ident; )*) => { $(
        $(#[$meta])*
        ///
        /// # Errors
        /// Returns disk configuration errors. The returned stream reports path and listing errors.
        /// # Panics
        /// Panics outside an application context.
        pub fn $name(path: &str) -> Result<EntryStream> {
            Ok(default_disk()?.$name(path))
        }
    )* };
}

default_disk_listing! {
    /// List immediate files on the default disk.
    fn files;
    /// List files recursively on the default disk.
    fn all_files;
    /// List immediate directories on the default disk.
    fn directories;
    /// List directories recursively on the default disk.
    fn all_directories;
}

/// Send a default-disk file as a download. Read errors are handled by the HTTP response boundary.
///
/// # Errors
/// Returns disk configuration errors or an invalid path.
/// # Panics
/// Panics outside an application context.
pub fn download(path: &str) -> Result<FileResponse> {
    default_disk()?.download(path)
}

/// Send a default-disk file inline. Read errors are handled by the HTTP response boundary.
///
/// # Errors
/// Returns disk configuration errors or an invalid path.
/// # Panics
/// Panics outside an application context.
pub fn response(path: &str) -> Result<FileResponse> {
    default_disk()?.response(path)
}

/// Decode a JSON file on the default disk.
///
/// # Errors
/// Returns disk configuration, read, or JSON errors.
/// # Panics
/// Panics outside an application context.
pub async fn json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    default_disk()?.json(path).await
}
