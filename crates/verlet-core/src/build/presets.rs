use super::Plan;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub command: Vec<String>,
    #[serde(default)]
    pub cwd: String,
    pub elf: String,
    #[serde(default)]
    pub vars: BTreeMap<String, Variable>,
    #[serde(default, skip_serializing)]
    pub env: BTreeMap<String, String>,
    pub chip: Option<String>,
    pub speed_khz: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub default: DefaultValue,
    #[serde(default)]
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum DefaultValue {
    Text(String),
    Flag(bool),
}

impl Variable {
    pub fn initial(&self) -> String {
        match &self.default {
            DefaultValue::Text(s) => s.clone(),
            DefaultValue::Flag(b) => b.to_string(),
        }
    }

    pub fn choices(&self) -> Vec<String> {
        match self.default {
            DefaultValue::Flag(_) => vec!["true".into(), "false".into()],
            DefaultValue::Text(_) => self.choices.clone(),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub fn presets(dir: &Path) -> Result<BTreeMap<String, Preset>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        presets: BTreeMap<String, Preset>,
    }
    use std::io::Read;
    let path = dir.join("verlet-build.toml");
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(1024 * 1024 + 1).read_to_string(&mut text))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() > 1024 * 1024 {
        return Err("verlet-build.toml exceeds 1 MiB".into());
    }
    let file: File = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if file.presets.is_empty() {
        return Err("No presets in verlet-build.toml".into());
    }
    for (name, preset) in &file.presets {
        preset
            .plan(dir, &BTreeMap::new(), None)
            .map_err(|e| format!("Preset {name}: {e}"))?;
    }
    Ok(file.presets)
}

impl Preset {
    pub fn plan(
        &self,
        dir: &Path,
        overrides: &BTreeMap<String, String>,
        output: Option<&Path>,
    ) -> Result<Plan, String> {
        let mut values = BTreeMap::new();
        for (name, var) in &self.vars {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(format!("Invalid variable name {name:?}"));
            }
            if matches!(var.default, DefaultValue::Flag(_)) && !var.choices.is_empty() {
                return Err(format!("Boolean variable {name} cannot have choices"));
            }
            let value = overrides
                .get(name)
                .cloned()
                .unwrap_or_else(|| var.initial());
            let choices = var.choices();
            if !choices.is_empty() && !choices.contains(&value) {
                return Err(format!(
                    "Expected {name} to be one of {}",
                    choices.join(", ")
                ));
            }
            values.insert(name.as_str(), value);
        }
        if let Some(key) = overrides.keys().find(|key| !self.vars.contains_key(*key)) {
            return Err(format!("Unknown variable {key}"));
        }
        let expand = |s: &String| expand(s, &values);
        let argv = self.command.iter().map(expand).collect::<Result<_, _>>()?;
        let cwd = dir.join(expand(&self.cwd)?);
        let path = expand(&self.elf)?;
        let mut plan = Plan::command(&cwd, argv, output.unwrap_or(Path::new(&path)))?;
        for (name, value) in &self.env {
            if name.is_empty() || name.contains(['=', '\0']) {
                return Err(format!("Invalid environment variable {name:?}"));
            }
            plan.environment.insert(name.clone(), expand(value)?);
        }
        plan.chip = self.chip.as_ref().map(expand).transpose()?;
        plan.speed_khz = self.speed_khz;
        Ok(plan)
    }
}

// Single pass, so a value containing spaces, braces or shell syntax stays literal.
fn expand(mut s: &str, values: &BTreeMap<&str, String>) -> Result<String, String> {
    let mut out = String::new();
    while let Some((prefix, rest)) = s.split_once('{') {
        out.push_str(prefix);
        if let Some(tail) = rest.strip_prefix('{') {
            out.push('{');
            s = tail;
            continue;
        }
        let (key, tail) = rest
            .split_once('}')
            .ok_or("Unclosed variable in build preset")?;
        out.push_str(
            values
                .get(key)
                .ok_or_else(|| format!("Unknown variable {{{key}}}"))?,
        );
        s = tail;
    }
    out.push_str(s);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn substitutions_are_literal_and_have_one_base_directory() {
        let p: Preset = toml::from_str(
            r#"
command=["make","BOARD={board}", "TRACE={trace}", "{{literal}"]
cwd="firmware"
elf="out/{board}.elf"
vars.board={default="a"}
vars.trace={default=true}
vars.mode={default="debug",choices=["debug","release"]}
env.MODE="{mode}"
"#,
        )
        .unwrap();
        let vars = BTreeMap::from([
            ("board".into(), "a {trace}; $x".into()),
            ("trace".into(), "false".into()),
        ]);
        let plan = p.plan(Path::new("project"), &vars, None).unwrap();
        assert_eq!(
            plan.argv,
            ["make", "BOARD=a {trace}; $x", "TRACE=false", "{literal}"]
        );
        assert_eq!(
            plan.output(),
            Some(Path::new("project/firmware/out/a {trace}; $x.elf"))
        );
        assert_eq!(plan.environment["MODE"], "debug");
        for key in ["trace", "mode", "unknown"] {
            assert!(
                p.plan(
                    Path::new("."),
                    &BTreeMap::from([(key.into(), "invalid".into())]),
                    None
                )
                .is_err()
            );
        }
    }
}
