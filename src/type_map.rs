//! Values keyed by their type: config sections and services.

use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

/// A value of any type, owned while it's still being changed.
pub(crate) type Owned = Box<dyn Any + Send + Sync>;

/// A value of any type, shared once it's done changing.
pub(crate) type Shared = Arc<dyn Any + Send + Sync>;

/// Values keyed by their type, at most one per type, with the type's name
/// for messages. `P` is how values are held: [`Owned`] or [`Shared`].
pub(crate) struct TypeMap<P>(HashMap<TypeId, (&'static str, P)>);

impl<P: Deref<Target = dyn Any + Send + Sync>> TypeMap<P> {
    /// The value of type `T`.
    pub(crate) fn get<T: 'static>(&self) -> Option<&T> {
        self.0.get(&TypeId::of::<T>())?.1.downcast_ref()
    }

    /// The type names, sorted, for `Debug` output.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.0.values().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names
    }
}

impl TypeMap<Owned> {
    /// The value of type `T`, to change.
    pub(crate) fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.0.get_mut(&TypeId::of::<T>())?.1.downcast_mut()
    }

    /// Share the values, read-only.
    pub(crate) fn into_shared(self) -> TypeMap<Shared> {
        TypeMap(
            self.0
                .into_iter()
                .map(|(type_id, (name, value))| (type_id, (name, Arc::from(value))))
                .collect(),
        )
    }
}

impl TypeMap<Shared> {
    /// Set the value of type `T`, replacing any other.
    pub(crate) fn insert<T: Send + Sync + 'static>(&mut self, value: T) {
        self.0.insert(TypeId::of::<T>(), (type_name::<T>(), Arc::new(value)));
    }

    /// The value of type `T`, to keep.
    pub(crate) fn shared<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        Arc::clone(&self.0.get(&TypeId::of::<T>())?.1).downcast().ok()
    }

    /// The value of type `T`, to change, as `Arc::make_mut` gives it: in
    /// place when nothing else shares it, or else a copy, so what shares it
    /// doesn't see it change.
    pub(crate) fn make_mut<T: Clone + Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        let (_, value) = self.0.get_mut(&TypeId::of::<T>())?;
        if Arc::get_mut(value).is_none() {
            let copy = value.downcast_ref::<T>()?.clone();
            *value = Arc::new(copy);
        }
        Arc::get_mut(value)?.downcast_mut()
    }
}

/// Values that are already erased, with their type's ID and name.
impl<P> FromIterator<(TypeId, &'static str, P)> for TypeMap<P> {
    fn from_iter<I: IntoIterator<Item = (TypeId, &'static str, P)>>(values: I) -> Self {
        Self(
            values
                .into_iter()
                .map(|(type_id, name, value)| (type_id, (name, value)))
                .collect(),
        )
    }
}

impl<P> Default for TypeMap<P> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl Clone for TypeMap<Shared> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P: Deref<Target = dyn Any + Send + Sync>> fmt::Debug for TypeMap<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_found_by_type() {
        let mut map = TypeMap::<Shared>::default();
        map.insert(1_u8);
        map.insert("one");

        assert_eq!(map.get::<u8>(), Some(&1));
        assert_eq!(map.get::<&str>(), Some(&"one"));
        assert_eq!(map.get::<u16>(), None);
    }

    #[test]
    fn owned_values_change_then_share() {
        let mut map: TypeMap<Owned> = [(TypeId::of::<u8>(), "u8", Box::new(1_u8) as Owned)]
            .into_iter()
            .collect();
        *map.get_mut::<u8>().unwrap() += 1;

        assert_eq!(map.into_shared().shared::<u8>().as_deref(), Some(&2));
    }
}
