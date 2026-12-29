//! What the build dialog knows about a project, and the choices made there.
use super::{
    Builder, Plan, Polyfw, Preset,
    cargo::{Binary, Options},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recipe {
    pub dir: PathBuf,
    pub builders: Vec<Builder>,
    pub builder: Option<Builder>,
    pub binaries: Vec<Binary>,
    pub selected: Option<usize>,
    pub options: Options,
    pub polyfw: Option<Polyfw>,
    #[serde(with = "with_environment")]
    pub presets: BTreeMap<String, Preset>,
    pub name: String,
    pub vars: BTreeMap<String, String>,
    pub command: String,
    pub output: String,
}

/// A preset leaves its environment out of reports. A recipe has to run, so it
/// carries the environment beside each preset.
mod with_environment {
    use super::{BTreeMap, Deserialize, Preset, Serialize};

    pub fn serialize<S: serde::Serializer>(
        presets: &BTreeMap<String, Preset>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let pairs = presets.iter().map(|(name, p)| (name, (p, &p.env)));
        pairs.collect::<BTreeMap<_, _>>().serialize(to)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        from: D,
    ) -> Result<BTreeMap<String, Preset>, D::Error> {
        let pairs = BTreeMap::<String, (Preset, BTreeMap<String, String>)>::deserialize(from)?;
        let joined = pairs
            .into_iter()
            .map(|(name, (preset, env))| (name, Preset { env, ..preset }));
        Ok(joined.collect())
    }
}

impl Recipe {
    pub fn binary(&self) -> Option<&Binary> {
        self.selected.and_then(|i| self.binaries.get(i))
    }

    pub fn choose(&mut self, name: String) {
        self.name = name;
        self.output.clear();
        self.vars.clear();
        if let Some(preset) = self.presets.get(&self.name) {
            self.vars = preset
                .vars
                .iter()
                .map(|(k, v)| (k.clone(), v.initial()))
                .collect();
        }
        if let Some(fw) = self
            .polyfw
            .as_ref()
            .and_then(|p| p.firmwares.get(&self.name))
            && !fw.artifacts.contains_key(&self.options.profile)
        {
            self.options.profile = "dev".into();
        }
    }

    pub fn plan(&self) -> Result<Plan, String> {
        let output = (!self.output.is_empty()).then(|| Path::new(&self.output));
        match self.builder {
            Some(Builder::Cargo) => Ok(Plan::cargo(
                &self.dir,
                self.binary().ok_or("Choose a binary")?,
                &self.options,
            )),
            Some(Builder::Polyfw) => self.polyfw.as_ref().ok_or("Refresh the project")?.plan(
                &self.dir,
                &self.name,
                &self.options.profile,
            ),
            Some(Builder::Custom) => self
                .presets
                .get(&self.name)
                .ok_or("Choose a preset")?
                .plan(&self.dir, &self.vars, output),
            Some(Builder::Command) => Plan::command(
                &self.dir,
                shlex::split(&self.command).ok_or("Check command quotes and escapes")?,
                output.ok_or("Enter an output ELF path")?,
            ),
            None => Err("Choose a project".into()),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
mod project {
    use super::super::{cargo, presets};
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Projects to remember.
    const REMEMBERED: usize = 8;

    /// The last choices for one project. It holds target identities, never
    /// executable commands, free-form variables or environment values.
    #[derive(Serialize, Deserialize)]
    struct Selection {
        dir: PathBuf,
        builder: Builder,
        name: String,
        binary: Option<(String, String)>,
        options: Options,
        #[serde(default)]
        choices: BTreeMap<String, String>,
    }

    fn history(file: &Path) -> Vec<Selection> {
        std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn only<T>(map: &BTreeMap<String, T>) -> Option<String> {
        map.keys().next().filter(|_| map.len() == 1).cloned()
    }

    impl Recipe {
        /// Where every Verlet program of this user remembers the last choices.
        pub fn history_file() -> Option<PathBuf> {
            #[cfg(windows)]
            let base = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Verlet"));
            #[cfg(not(windows))]
            let base = std::env::home_dir().map(|p| p.join(".local/state/verlet"));
            base.map(|p| p.join("builds.json"))
        }

        /// The folder of the last remembered build.
        pub fn last_folder(file: &Path) -> Option<PathBuf> {
            history(file).into_iter().next().map(|s| s.dir)
        }

        /// Read a trusted project. Cargo and PolyFW projects run their tool.
        /// Without a builder, the remembered or the first one applies. If the
        /// project cannot be read, the recipe still names its builders.
        pub fn discover(
            dir: PathBuf,
            builder: Option<Builder>,
            remembered: Option<&Path>,
            cancel: &AtomicBool,
        ) -> (Self, Option<String>) {
            let builders = Builder::available(&dir);
            let mut saved = remembered.map(history).unwrap_or_default().into_iter();
            let saved = saved.find(|s| s.dir == dir);
            let builder = builder
                .or_else(|| saved.as_ref().map(|s| s.builder))
                .filter(|b| builders.contains(b))
                .unwrap_or(builders[0]);
            let mut recipe = Self {
                dir,
                builders,
                builder: Some(builder),
                ..Default::default()
            };
            let saved = saved.filter(|s| s.builder == builder);
            let problem = recipe.load(builder, saved, cancel).err();
            (recipe, problem)
        }

        fn load(
            &mut self,
            builder: Builder,
            saved: Option<Selection>,
            cancel: &AtomicBool,
        ) -> Result<(), String> {
            match builder {
                Builder::Cargo => {
                    self.binaries = cargo::discover(&self.dir, false, cancel)?;
                    if let Some(s) = saved
                        && let Some((pkg, bin)) = &s.binary
                    {
                        self.selected = self
                            .binaries
                            .iter()
                            .position(|b| &b.package == pkg && &b.bin == bin);
                        if self.selected.is_some() {
                            self.options = s.options;
                        }
                    } else if self.binaries.len() == 1 {
                        self.selected = Some(0);
                    }
                }
                Builder::Polyfw => {
                    let project = Polyfw::discover(&self.dir, cancel)?;
                    let last = project.saved_selection.as_ref();
                    let name = saved
                        .as_ref()
                        .map(|s| s.name.clone())
                        .or_else(|| last.map(|s| s.firmware.clone()))
                        .filter(|n| project.firmwares.contains_key(n))
                        .or_else(|| only(&project.firmwares))
                        .unwrap_or_default();
                    self.options.profile = saved
                        .map(|s| s.options.profile)
                        .or_else(|| last.filter(|s| s.firmware == name)?.profile.clone())
                        .unwrap_or_else(|| "dev".into());
                    self.polyfw = Some(project);
                    self.choose(name);
                }
                Builder::Custom => {
                    self.presets = presets(&self.dir)?;
                    let name = saved
                        .as_ref()
                        .map(|s| s.name.clone())
                        .filter(|n| self.presets.contains_key(n))
                        .or_else(|| only(&self.presets))
                        .unwrap_or_default();
                    self.choose(name);
                    if let Some(saved) = saved
                        && saved.name == self.name
                        && let Some(p) = self.presets.get(&self.name)
                    {
                        for (k, v) in saved.choices {
                            if p.vars.get(&k).is_some_and(|var| var.choices().contains(&v)) {
                                self.vars.insert(k, v);
                            }
                        }
                    }
                }
                Builder::Command => {}
            }
            Ok(())
        }

        /// Keep these choices for the next build of the project.
        pub fn remember(&self, file: &Path) -> std::io::Result<()> {
            let Some(builder) = self.builder.filter(|b| *b != Builder::Command) else {
                return Ok(());
            };
            let Some(parent) = file.parent() else {
                return Ok(());
            };
            std::fs::create_dir_all(parent)?;
            let mut saved = history(file);
            saved.retain(|s| s.dir != self.dir);
            let choices = self
                .presets
                .get(&self.name)
                .map(|p| {
                    self.vars
                        .iter()
                        .filter(|(k, _)| p.vars.get(*k).is_some_and(|v| !v.choices().is_empty()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            saved.insert(
                0,
                Selection {
                    choices,
                    dir: self.dir.clone(),
                    builder,
                    name: self.name.clone(),
                    binary: self.binary().map(|b| (b.package.clone(), b.bin.clone())),
                    options: self.options.clone(),
                },
            );
            saved.truncate(REMEMBERED);
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(&mut tmp, &saved)?;
            tmp.persist(file)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_recipe_survives_its_trip_to_another_process_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let presets = r#"
[presets.bench]
command = ["make", "MODE={mode}"]
elf = "out/app.elf"
vars.mode = { default = "debug", choices = ["debug", "release"] }
vars.note = { default = "none" }
env.TOKEN = "for {mode}"
"#;
        std::fs::write(dir.path().join("verlet-build.toml"), presets).unwrap();
        let file = dir.path().join("state/builds.json");
        let cancel = AtomicBool::new(false);
        let discover = || {
            let (recipe, problem) = Recipe::discover(dir.path().into(), None, Some(&file), &cancel);
            assert_eq!(problem, None);
            recipe
        };

        let mut recipe = discover();
        assert_eq!(recipe.builder, Some(Builder::Custom));
        recipe.vars.insert("mode".into(), "release".into());
        recipe.vars.insert("note".into(), "hush-hush".into());
        let sent = serde_json::to_string(&recipe).unwrap();
        let back: Recipe = serde_json::from_str(&sent).unwrap();
        let (plan, same) = (recipe.plan().unwrap(), back.plan().unwrap());
        assert_eq!(same.argv, ["make", "MODE=release"]);
        assert_eq!(same.environment["TOKEN"], "for release");
        assert_eq!(same.output(), plan.output());

        back.remember(&file).unwrap();
        assert_eq!(Recipe::last_folder(&file).as_deref(), Some(dir.path()));
        // Free text may be private. Only choices come back.
        let next = discover();
        assert_eq!(next.vars["mode"], "release");
        assert_eq!(next.vars["note"], "none");
        let kept = std::fs::read_to_string(&file).unwrap();
        assert!(!kept.contains("hush-hush") && !kept.contains("TOKEN"));

        std::fs::write(dir.path().join("verlet-build.toml"), "presets = 1").unwrap();
        let (recipe, problem) = Recipe::discover(dir.path().into(), None, None, &cancel);
        assert!(problem.unwrap().contains("verlet-build.toml"));
        assert_eq!(recipe.builders, [Builder::Custom, Builder::Command]);
    }
}
