//! Read-only staff directory shared by the people and team adapters.

/// A directory entry.
#[derive(Clone, Copy)]
pub struct Person {
    /// Staff identifier.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Team membership.
    pub team_id: &'static str,
}

/// A team in the directory.
#[derive(Clone, Copy)]
pub struct Team {
    /// Team identifier.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
}

/// An in-memory directory with bulk reads.
pub struct Directory {
    people: Vec<Person>,
    teams: Vec<Team>,
}

impl Directory {
    /// Sample staff and their teams.
    #[must_use]
    pub fn demo() -> Self {
        Self {
            people: vec![
                Person {
                    id: "ada",
                    name: "Ada",
                    team_id: "research",
                },
                Person {
                    id: "grace",
                    name: "Grace",
                    team_id: "systems",
                },
                Person {
                    id: "lin",
                    name: "Lin",
                    team_id: "research",
                },
            ],
            teams: vec![
                Team {
                    id: "research",
                    name: "Research",
                },
                Team {
                    id: "systems",
                    name: "Systems",
                },
            ],
        }
    }

    /// Return matching people in directory order, omitting unknown IDs.
    pub fn people(&self, ids: &[String]) -> impl Iterator<Item = Person> {
        self.people
            .iter()
            .copied()
            .filter(move |person| ids.iter().any(|id| id == person.id))
    }

    /// Return matching teams in directory order, omitting unknown IDs.
    pub fn teams(&self, ids: &[String]) -> impl Iterator<Item = Team> {
        self.teams
            .iter()
            .copied()
            .filter(move |team| ids.iter().any(|id| id == team.id))
    }
}
