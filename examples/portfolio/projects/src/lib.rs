//! Project catalog and rules for editing it.

use std::sync::Mutex;

/// Snapshot of a project at read or write time.
#[derive(Clone, Debug)]
pub struct Project {
    /// Stable project identifier.
    pub id: &'static str,
    /// Current project title.
    pub title: String,
    /// Staff identifier of the project lead.
    pub lead_id: &'static str,
}

/// Reasons a project cannot be renamed.
#[derive(Debug, PartialEq, Eq)]
pub enum RenameError {
    /// No project has this ID.
    Missing,
    /// Only the project lead can edit it.
    Forbidden,
    /// The proposed title contains no visible text.
    EmptyTitle,
}

/// An in-memory catalog shared across requests.
pub struct Catalog(Mutex<Vec<Project>>);

impl Catalog {
    /// Sample projects, including two with the same lead.
    #[must_use]
    pub fn demo() -> Self {
        Self(Mutex::new(vec![
            Project {
                id: "compiler",
                title: "Compiler".into(),
                lead_id: "ada",
            },
            Project {
                id: "runtime",
                title: "Runtime".into(),
                lead_id: "grace",
            },
            Project {
                id: "editor",
                title: "Editor".into(),
                lead_id: "ada",
            },
        ]))
    }

    /// Read all projects in catalog order.
    #[must_use]
    pub fn list(&self) -> Vec<Project> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Rename a project and return its updated snapshot.
    ///
    /// # Errors
    /// Returns a [`RenameError`] for unknown projects, unauthorized edits or blank titles.
    pub fn rename(&self, viewer: &str, id: &str, title: &str) -> Result<Project, RenameError> {
        let mut projects = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(RenameError::Missing)?;
        if viewer != project.lead_id {
            return Err(RenameError::Forbidden);
        }
        let title = title.trim();
        if title.is_empty() {
            return Err(RenameError::EmptyTitle);
        }
        title.clone_into(&mut project.title);
        Ok(project.clone())
    }
}
