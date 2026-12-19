//! Launch-time tool surface. A profile is the only way to choose what is exposed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Profile {
    /// Nine task tools: exec, run, read, edit, find, term, brief, transfer, tunnel.
    #[default]
    Core,
    /// Only the local discovery and maintenance tool.
    Admin,
    /// The nine core tools plus admin.
    Full,
}

impl Profile {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "core" => Ok(Self::Core),
            "admin" => Ok(Self::Admin),
            "full" => Ok(Self::Full),
            _ => Err("--profile must be core, admin, or full".into()),
        }
    }

    pub(super) fn core(self) -> bool {
        matches!(self, Self::Core | Self::Full)
    }

    pub(super) fn admin(self) -> bool {
        matches!(self, Self::Admin | Self::Full)
    }
}
