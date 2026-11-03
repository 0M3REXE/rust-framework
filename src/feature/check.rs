//! The one read path and the one write path that every feature function uses.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value as Json;

use super::sealed::Sealed;
use super::store::Store;
use super::{Feature, HasFeatures, ScopeKey};
use crate::context::Context;
use crate::error::Result;

/// The values one context read or resolved, by feature and scope, so a request sees one value
/// per feature and scope, and checks it once. Holds stored values only, because fakes and `before`
/// hooks apply on every check.
#[derive(Debug, Default)]
pub(crate) struct Memos(Mutex<HashMap<(&'static str, ScopeKey), Json>>);

impl Memos {
    fn values(&self) -> MutexGuard<'_, HashMap<(&'static str, ScopeKey), Json>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, feature: &'static str, scope: &ScopeKey) -> Option<Json> {
        self.values().get(&(feature, scope.clone())).cloned()
    }

    fn has(&self, feature: &'static str, scope: &ScopeKey) -> bool {
        self.values().contains_key(&(feature, scope.clone()))
    }

    /// Keep the value unless the context already has one, and return the one it had.
    fn remember(&self, feature: &'static str, scope: ScopeKey, value: Json) -> Option<Json> {
        match self.values().entry((feature, scope)) {
            Entry::Occupied(earlier) => Some(earlier.get().clone()),
            Entry::Vacant(entry) => {
                entry.insert(value);
                None
            }
        }
    }

    fn put(&self, feature: &'static str, scope: ScopeKey, value: Json) {
        self.values().insert((feature, scope), value);
    }

    fn forget(&self, feature: &'static str, scope: &ScopeKey) {
        self.values().remove(&(feature, scope.clone()));
    }

    fn forget_feature(&self, feature: &'static str) {
        self.values().retain(|(name, _), _| *name != feature);
    }
}

/// `feature::fake` values, by feature, for every context of one application.
#[derive(Debug, Default)]
pub(crate) struct Fakes(Mutex<HashMap<&'static str, Json>>);

impl Fakes {
    pub(super) fn insert(&self, feature: &'static str, value: Json) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(feature, value);
    }

    fn get(&self, feature: &'static str) -> Option<Json> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(feature)
            .cloned()
    }
}

/// The feature's value for a scope, or for a guest when `scope` is `None`. In order: a fake, the
/// `before` hook, the guest rule, this context's memo, the store, and finally the feature's
/// function, whose value is stored.
pub(super) async fn value<F: Feature>(scope: Option<&F::Scope>) -> Result<F::Value> {
    let context = Context::expect("laravel::feature");
    if let Some(value) = context
        .feature_fakes()
        .get(F::NAME)
        .as_ref()
        .and_then(F::Value::from_json)
    {
        return Ok(value);
    }
    if let Some(value) = F::__before(scope) {
        return Ok(value);
    }
    let Some(resolver) = F::__resolve(scope) else {
        return Ok(F::Value::inactive());
    };

    let key = key_of(scope);
    if let Some(value) = context
        .feature_memos()
        .get(F::NAME, &key)
        .as_ref()
        .and_then(F::Value::from_json)
    {
        return Ok(value);
    }

    let store = crate::resolve::<Store>().await?;
    let stored = store.get_many(F::NAME, std::slice::from_ref(&key)).await?.remove(&key);

    settle::<F>(&context, &store, key, stored, resolver).await
}

/// Store and resolve the feature's values for every scope this context hasn't checked yet.
pub(super) async fn load<'s, F: Feature>(scopes: impl IntoIterator<Item = &'s F::Scope>) -> Result<()> {
    let context = Context::expect("laravel::feature::load()");
    let missing: Vec<(&F::Scope, ScopeKey)> = scopes
        .into_iter()
        .map(|scope| (scope, scope.feature_key()))
        .filter(|(_, key)| !context.feature_memos().has(F::NAME, key))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }

    let store = crate::resolve::<Store>().await?;
    let keys: Vec<ScopeKey> = missing.iter().map(|(_, key)| key.clone()).collect();
    let mut stored = store.get_many(F::NAME, &keys).await?;
    for (scope, key) in missing {
        let Some(resolver) = F::__resolve(Some(scope)) else {
            continue;
        };
        let stored = stored.remove(&key);
        settle::<F>(&context, &store, key, stored, resolver).await?;
    }

    Ok(())
}

/// Use the stored value when it decodes, or resolve and store a new one. When another
/// check stores its value first, that value wins.
async fn settle<F: Feature>(
    context: &Context,
    store: &Store,
    key: ScopeKey,
    stored: Option<String>,
    resolver: impl Future<Output = Result<F::Value>>,
) -> Result<F::Value> {
    if let Some((value, json)) = stored.as_deref().and_then(decode::<F::Value>) {
        return Ok(publish(context, F::NAME, key, value, json));
    }

    let value = resolver.await?;
    let json = value.to_json()?;
    let text = json.to_string();
    let replace = match stored {
        Some(_) => true,
        None => match store.add(F::NAME, &key, &text).await? {
            None => false,
            Some(earlier) => match decode::<F::Value>(&earlier) {
                Some((value, json)) => return Ok(publish(context, F::NAME, key, value, json)),
                None => true,
            },
        },
    };
    if replace {
        tracing::warn!(feature = F::NAME, scope = %key, "A stored feature value no longer decodes, so it was resolved again");
        store.set(F::NAME, &key, &text).await?;
    }

    Ok(publish(context, F::NAME, key, value, json))
}

/// Memoize the value, unless a concurrent check in this context got there first.
fn publish<V: Sealed>(context: &Context, feature: &'static str, key: ScopeKey, value: V, json: Json) -> V {
    context
        .feature_memos()
        .remember(feature, key, json)
        .and_then(|earlier| V::from_json(&earlier))
        .unwrap_or(value)
}

/// Store `Some(value)`, or delete the stored value, for a scope.
pub(super) async fn write<F: Feature>(scope: Option<&F::Scope>, value: Option<F::Value>) -> Result<()> {
    let context = Context::expect("laravel::feature");
    if scope.is_none() && F::__resolve(None).is_none() {
        return Err(crate::abort_with(
            500,
            format!(
                "can't change the `{}` feature for a guest, since it doesn't run for guests",
                F::NAME
            ),
        ));
    }

    let key = key_of(scope);
    let store = crate::resolve::<Store>().await?;
    match value {
        Some(value) => {
            let json = value.to_json()?;
            store.set(F::NAME, &key, &json.to_string()).await?;
            context.feature_memos().put(F::NAME, key, json);
        }
        None => {
            store.forget(F::NAME, &key).await?;
            context.feature_memos().forget(F::NAME, &key);
        }
    }

    Ok(())
}

/// Store `Some(value)` over every stored value of the feature, or delete them all.
pub(super) async fn write_everyone<F: Feature>(value: Option<F::Value>) -> Result<()> {
    let context = Context::expect("laravel::feature::everyone()");
    let store = crate::resolve::<Store>().await?;
    match value {
        Some(value) => store.update_all(F::NAME, &value.to_json()?.to_string()).await?,
        None => store.purge(&[F::NAME.to_owned()]).await?,
    }
    context.feature_memos().forget_feature(F::NAME);

    Ok(())
}

fn key_of<S: HasFeatures>(scope: Option<&S>) -> ScopeKey {
    scope.map_or_else(ScopeKey::guest, HasFeatures::feature_key)
}

fn decode<V: Sealed>(stored: &str) -> Option<(V, Json)> {
    let json: Json = serde_json::from_str(stored).ok()?;

    Some((V::from_json(&json)?, json))
}
