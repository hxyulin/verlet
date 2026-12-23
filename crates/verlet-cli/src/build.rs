//! A build is an explicit request to run project code on this host.
use super::{Cli, CliError, INTERRUPTED, install_interrupt_handler};
use serde_json::json;
use std::{collections::BTreeMap, io::Write, path::PathBuf};
use verlet_core::{
    build::{
        self, Builder, OutputState, Plan, Polyfw,
        cargo::{self, Binary, Options},
    },
    elf::image_digest,
};

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// Pick a builder when a project supports more than one
    #[arg(long,value_parser=["cargo","polyfw","custom","command"])]
    builder: Option<String>,
    /// PolyFW firmware ID
    #[arg(long)]
    firmware: Option<String>,
    /// Named preset in verlet-build.toml
    #[arg(long)]
    preset: Option<String>,
    /// Override a preset variable (repeatable)
    #[arg(long = "set", value_name = "NAME=VALUE")]
    vars: Vec<String>,
    /// Expected ELF relative to the command's working directory
    #[arg(long, value_name = "ELF")]
    output: Option<PathBuf>,
    /// Run an explicit program and arguments after -- (requires --output)
    #[arg(last = true, value_name = "COMMAND", allow_hyphen_values = true)]
    command: Vec<String>,
    /// Trusted project directory
    #[arg(long, default_value = ".", value_name = "DIR")]
    project: PathBuf,
    /// List detected builders and targets for the selected builder
    #[arg(long, conflicts_with_all=["release","profile","triple","features","no_default_features"])]
    list: bool,
    #[arg(short = 'p', long)]
    package: Option<String>,
    #[arg(long)]
    bin: Option<String>,
    #[arg(long, conflicts_with = "profile")]
    release: bool,
    /// Cargo profile (default dev)
    #[arg(long)]
    profile: Option<String>,
    /// Cargo target triple (default from the project)
    #[arg(long)]
    triple: Option<String>,
    #[arg(long, short = 'F', value_delimiter = ',')]
    features: Vec<String>,
    #[arg(long)]
    no_default_features: bool,
    #[arg(long)]
    locked: bool,
    #[arg(long)]
    json: bool,
}

impl Args {
    fn builder_for(&self, default: Builder) -> Result<Builder, CliError> {
        let cargo_flags = self.package.is_some()
            || self.bin.is_some()
            || self.triple.is_some()
            || !self.features.is_empty()
            || self.no_default_features
            || self.locked;
        let custom = self.preset.is_some() || !self.vars.is_empty();
        let builder = match self.builder.as_deref() {
            Some("cargo") => Builder::Cargo,
            Some("polyfw") => Builder::Polyfw,
            Some("custom") => Builder::Custom,
            Some("command") => Builder::Command,
            _ if !self.command.is_empty() => Builder::Command,
            _ if custom => Builder::Custom,
            _ if self.firmware.is_some() => Builder::Polyfw,
            _ if cargo_flags => Builder::Cargo,
            _ => default,
        };
        if (builder != Builder::Cargo && cargo_flags)
            || (builder != Builder::Polyfw && self.firmware.is_some())
            || (builder != Builder::Custom && custom)
            || (builder != Builder::Command && !self.command.is_empty())
            || (matches!(builder, Builder::Command | Builder::Custom)
                && (self.release || self.profile.is_some()))
            || (self.output.is_some()
                && (self.list || !matches!(builder, Builder::Command | Builder::Custom)))
            || (self.list
                && (!self.command.is_empty()
                    || !self.vars.is_empty()
                    || self.preset.is_some()
                    || self.firmware.is_some()))
        {
            return Err(CliError::Arguments(
                "incompatible build options. Use one builder and its own flags",
            ));
        }
        Ok(builder)
    }

    pub fn run(&self, cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
        #[cfg(any(feature = "mock", test))]
        if cli.mocked() {
            return Err(CliError::Arguments("build takes no mock options"));
        }
        if !cli.hardware.is_empty()
            || cli.target.is_some()
            || cli.serial.is_some()
            || cli.baud.is_some()
        {
            return Err(CliError::Arguments(
                "build takes no device or ELF options. Use --triple for the Cargo target",
            ));
        }
        install_interrupt_handler()?;
        let project = self
            .project
            .canonicalize()
            .map_err(|e| CliError::Build(format!("{}: {e}", self.project.display())))?;
        if !project.is_dir() {
            return Err(CliError::Arguments("--project expects a directory"));
        }
        let builders = Builder::available(&project);
        let builder = self.builder_for(builders[0])?;
        let mut result = json!({"project":project,"builder":builder,"builders":builders});
        if self.list && !self.json {
            writeln!(
                out,
                "Builders: {}",
                builders
                    .iter()
                    .map(|b| b.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
        let profile = if self.release {
            "release"
        } else {
            self.profile.as_deref().unwrap_or("dev")
        };
        let (plan, label) = match builder {
            Builder::Command => {
                if self.list {
                    if self.json {
                        writeln!(out, "{result}")?;
                    }
                    return Ok(());
                }
                let output = self.output.as_deref().ok_or(CliError::Arguments(
                    "use --output FILE -- PROGRAM ARGS or select a project with --project",
                ))?;
                (
                    Plan::command(&project, self.command.clone(), output)
                        .map_err(CliError::Build)?,
                    "Command".into(),
                )
            }
            Builder::Custom => {
                let presets = build::presets(&project).map_err(CliError::Build)?;
                if self.list {
                    if self.json {
                        result["presets"] = json!(presets);
                        writeln!(out, "{result}")?;
                    } else {
                        for (name, p) in presets {
                            writeln!(out, "{name}  {}", p.elf)?;
                            for (key, v) in p.vars {
                                writeln!(
                                    out,
                                    "  {key}={}  {}",
                                    v.initial(),
                                    v.choices().join(" / ")
                                )?;
                            }
                        }
                    }
                    return Ok(());
                }
                let name = self.preset.as_ref().ok_or(CliError::Arguments(
                    "choose --preset NAME from --builder custom --list",
                ))?;
                let preset = presets.get(name).ok_or_else(|| {
                    CliError::Build(format!("Unknown preset {name} in verlet-build.toml"))
                })?;
                let mut vars = BTreeMap::new();
                for entry in &self.vars {
                    let (key, value) = entry
                        .split_once('=')
                        .ok_or(CliError::Arguments("expected --set NAME=VALUE"))?;
                    if vars.insert(key.into(), value.into()).is_some() {
                        return Err(CliError::Arguments("duplicate --set variable"));
                    }
                }
                result["preset"] = json!(name);
                (
                    preset
                        .plan(&project, &vars, self.output.as_deref())
                        .map_err(CliError::Build)?,
                    name.clone(),
                )
            }
            Builder::Polyfw => {
                let fw = Polyfw::discover(&project, &INTERRUPTED).map_err(CliError::Build)?;
                if self.list {
                    if self.json {
                        result["firmwares"] = json!(fw.firmwares);
                        result["saved_selection"] = json!(fw.saved_selection);
                        writeln!(out, "{result}")?;
                    } else {
                        for (name, f) in fw.firmwares {
                            writeln!(
                                out,
                                "{name}  {}  {}",
                                f.chip,
                                f.artifacts.keys().cloned().collect::<Vec<_>>().join(", ")
                            )?;
                        }
                    }
                    return Ok(());
                }
                let name = self.firmware.as_ref().ok_or(CliError::Arguments(
                    "choose --firmware ID from --builder polyfw --list",
                ))?;
                result["firmware"] = json!(name);
                result["profile"] = json!(profile);
                (
                    fw.plan(&project, name, profile).map_err(CliError::Build)?,
                    format!("{name} ({profile})"),
                )
            }
            Builder::Cargo => {
                let bins: Vec<_> = cargo::discover(&project, self.locked, &INTERRUPTED)
                    .map_err(CliError::Build)?
                    .into_iter()
                    .filter(|b| {
                        self.package.as_ref().is_none_or(|p| p == &b.package)
                            && self.bin.as_ref().is_none_or(|name| name == &b.bin)
                    })
                    .collect();
                if self.list {
                    if self.json {
                        result["binaries"] = json!(bins);
                        writeln!(out, "{result}")?;
                    } else {
                        for b in bins {
                            write!(out, "{} / {}", b.package, b.bin)?;
                            if !b.required_features.is_empty() {
                                write!(out, "  requires {}", b.required_features.join(","))?;
                            }
                            if !b.features.is_empty() {
                                write!(out, "  features {}", b.features.join(","))?;
                            }
                            writeln!(out)?;
                        }
                    }
                    return Ok(());
                }
                let bin = select(&bins, self.package.is_none() && self.bin.is_none())?;
                let opts = Options {
                    profile: profile.into(),
                    triple: self.triple.clone().unwrap_or_default(),
                    features: self.features.join(","),
                    no_default_features: self.no_default_features,
                    locked: self.locked,
                };
                result["package"] = json!(bin.package);
                result["package_id"] = json!(bin.package_id);
                result["bin"] = json!(bin.bin);
                result["options"] = json!(opts);
                (
                    Plan::cargo(&project, bin, &opts),
                    format!("{} / {} ({profile})", bin.package, bin.bin),
                )
            }
        };
        let built = plan.build(&INTERRUPTED).map_err(CliError::Build)?;
        let digest = image_digest(&built.bytes);
        if self.json {
            result["argv"] = json!(plan.argv);
            result["cwd"] = json!(plan.directory);
            result["chip"] = json!(plan.chip);
            result["speed_khz"] = json!(plan.speed_khz);
            result["elf"] = json!(built.path);
            result["sha256"] = json!(digest);
            result["output_state"] = json!(built.state);
            result["diagnostics"] = json!(built.diagnostics);
            writeln!(out, "{result}")?;
        } else {
            if !built.diagnostics.is_empty() {
                eprintln!("{}", built.diagnostics);
            }
            if built.state == OutputState::Unchanged {
                eprintln!("Build succeeded. The output ELF did not change.");
            }
            writeln!(out, "{label}\n{}\nSHA-256  {digest}", built.path.display())?;
        }
        Ok(())
    }
}

fn select(bins: &[Binary], defaults: bool) -> Result<&Binary, CliError> {
    let mut choices = bins.iter().filter(|b| !defaults || b.default_member);
    match (choices.next(), choices.next()) {
        (Some(bin), None) => Ok(bin),
        (None, _) => Err(CliError::Arguments(
            "no matching binary. Run build --list and choose -p and --bin",
        )),
        _ => Err(CliError::Arguments(
            "several matching binaries. Run build --list and choose -p and --bin",
        )),
    }
}
