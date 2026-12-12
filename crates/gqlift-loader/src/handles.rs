//! Shared ownership of loaded rows and their projections.

use std::{ops::Deref, sync::Arc};

/// Shared ownership of a row in a source's immutable batch column.
/// Use `Loaded::from(value)` to construct a standalone row for a resolver test.
/// Debug output includes only the selected row.
/// Use [`Loaded::project`] or [`Loaded::project_opt`] to create an owning handle
/// to part of the row.
pub struct Loaded<V> {
    pub(crate) batch: Arc<[V]>,
    pub(crate) row: usize,
}

impl<V> From<V> for Loaded<V> {
    /// Move a value into a single-row batch without running or populating a loader.
    ///
    /// ```
    /// use gqlift_loader::Loaded;
    ///
    /// struct Person { name: String }
    /// let parent = Loaded::from(Person { name: "Ada".into() });
    /// assert_eq!(parent.name, "Ada");
    /// ```
    fn from(value: V) -> Self {
        Self {
            batch: Arc::from([value]),
            row: 0,
        }
    }
}

impl<V> Loaded<V> {
    /// Create an owning handle to part of this row without cloning its value.
    ///
    /// Takes a function pointer or noncapturing closure. See [`Projected`] for
    /// ownership rules and projection limitations.
    ///
    /// ```
    /// # use gqlift_loader::{Loaded, Projected};
    /// struct Person {
    ///     address: Address,
    /// }
    /// struct Address {
    ///     city: String,
    /// }
    ///
    /// fn address(person: &Loaded<Person>) -> Projected<Person, Address> {
    ///     person.project(|person| &person.address)
    /// }
    /// ```
    #[must_use]
    pub fn project<T: ?Sized>(&self, project: fn(&V) -> &T) -> Projected<V, T> {
        Projected {
            loaded: self.clone(),
            project: Projection::Required(project),
        }
    }

    /// Create an owning handle to an optional part of this row.
    ///
    /// Returns `None` without retaining a handle when the selector returns `None`.
    /// Otherwise, the handle shares this row's batch without cloning any values
    /// or allocating. The target may be unsized, such as `str` or a slice.
    ///
    /// Takes a function pointer or noncapturing closure. The selector runs once
    /// to check presence and again on each dereference. It must keep returning
    /// `Some` while the handle is alive; dereferencing the handle panics if the
    /// selector later returns `None`. See [`Projected`] for ownership rules and
    /// other projection limitations.
    ///
    /// ```
    /// # use gqlift_loader::{Loaded, Projected};
    /// struct Person {
    ///     address: Option<Address>,
    /// }
    /// struct Address {
    ///     city: String,
    /// }
    ///
    /// fn address(person: &Loaded<Person>) -> Option<Projected<Person, Address>> {
    ///     person.project_opt(|person| person.address.as_ref())
    /// }
    /// ```
    pub fn project_opt<T: ?Sized>(&self, project: fn(&V) -> Option<&T>) -> Option<Projected<V, T>> {
        project(self)?;
        Some(Projected {
            loaded: self.clone(),
            project: Projection::Optional(project),
        })
    }
}

impl<V: std::fmt::Debug> std::fmt::Debug for Loaded<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Loaded").field(&**self).finish()
    }
}

impl<V> Clone for Loaded<V> {
    fn clone(&self) -> Self {
        Self {
            batch: Arc::clone(&self.batch),
            row: self.row,
        }
    }
}

impl<V> Deref for Loaded<V> {
    type Target = V;
    fn deref(&self) -> &V {
        &self.batch[self.row]
    }
}

/// An owning handle to part of a loaded row.
///
/// Construct with [`Loaded::project`] or [`Loaded::project_opt`]. Cloning a
/// projection shares the original batch without cloning any values or allocating.
/// The handle remains valid after the original handle or loader is dropped,
/// invalidated, or reset, but retains the entire batch. Data borrowed by the
/// source row must still outlive the handle.
/// Neither `V` nor `T` needs to implement [`Clone`]. The target may be unsized,
/// such as `str` or a slice.
///
/// The projection is a function pointer, so closures must not capture local state.
/// Chained projections are not supported: select the full path from the original
/// row using [`Loaded::project`], or use [`Projected::parent`] to access that row
/// from an existing projection. Each dereference evaluates the projection again;
/// keep it cheap and free of side effects. Debug output includes only the
/// projected value.
///
/// For a handle created with [`Loaded::project_opt`], the selector must continue
/// returning `Some` while the handle is alive. Dereferencing the handle panics if
/// the selector returns `None`.
///
/// Unlike [`Loaded<V>`], `Projected<V, T>` is invariant in `V`: lifetimes inside
/// `V` cannot be shortened by coercion, even when `T` does not borrow from them.
pub struct Projected<V, T: ?Sized> {
    loaded: Loaded<V>,
    project: Projection<V, T>,
}

enum Projection<V, T: ?Sized> {
    Required(fn(&V) -> &T),
    Optional(fn(&V) -> Option<&T>),
}

impl<V, T: ?Sized> Copy for Projection<V, T> {}

impl<V, T: ?Sized> Clone for Projection<V, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V, T: ?Sized> Projected<V, T> {
    /// Borrow the retained source-row handle, for example to read a parent ID or
    /// create another projection from the original row.
    #[must_use]
    pub fn parent(&self) -> &Loaded<V> {
        &self.loaded
    }
}

impl<V, T: ?Sized> Clone for Projected<V, T> {
    fn clone(&self) -> Self {
        Self {
            loaded: self.loaded.clone(),
            project: self.project,
        }
    }
}

impl<V, T: ?Sized> Deref for Projected<V, T> {
    type Target = T;

    fn deref(&self) -> &T {
        match self.project {
            Projection::Required(project) => project(&self.loaded),
            Projection::Optional(project) => {
                project(&self.loaded).expect("optional projection became absent")
            }
        }
    }
}

impl<V, T: std::fmt::Debug + ?Sized> std::fmt::Debug for Projected<V, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Projected").field(&&**self).finish()
    }
}
