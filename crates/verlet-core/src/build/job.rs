//! Work that runs the tools of a project. A program without processes of its
//! own, such as a page, sends it to a helper on the machine of the project.
use super::{Builder, OutputState, Recipe};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    Discover {
        dir: PathBuf,
        builder: Option<Builder>,
    },
    Build(Box<Recipe>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Done {
    /// The project, and the reason if part of it cannot be read.
    Project(Box<Recipe>, Option<String>),
    Built(Built),
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Built {
    pub path: PathBuf,
    /// What the build wrote. A helper leaves it out, and its page reads `path`.
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub state: OutputState,
    pub diagnostics: String,
    pub chip: Option<String>,
    /// Why the choices could not be remembered.
    pub forgotten: Option<String>,
}

#[cfg(not(target_family = "wasm"))]
impl Job {
    /// `remembered` holds the last choices for each project.
    pub fn run(
        self,
        remembered: Option<&std::path::Path>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Done {
        let recipe = match self {
            Self::Discover { dir, builder } => {
                let (recipe, problem) = Recipe::discover(dir, builder, remembered, cancel);
                return Done::Project(Box::new(recipe), problem);
            }
            Self::Build(recipe) => recipe,
        };
        let built = recipe.plan().and_then(|plan| {
            let built = plan.build(cancel)?;
            Ok((built, plan.chip))
        });
        match built {
            Ok((built, chip)) => Done::Built(Built {
                path: built.path,
                bytes: built.bytes,
                state: built.state,
                diagnostics: built.diagnostics,
                chip,
                forgotten: remembered
                    .and_then(|file| recipe.remember(file).err())
                    .map(|e| e.to_string()),
            }),
            Err(reason) => Done::Failed(reason),
        }
    }
}
