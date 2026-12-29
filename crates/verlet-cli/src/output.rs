//! Text and JSON forms of targets, capabilities and values.

use std::io::{self, Write};

use serde_json::{Value as Json, json};
use verlet_core::tree::{PathGroup, Tree};
use verlet_core::{
    Acquisition, Availability, Binding, Capability, ClockSource, Descriptor, Length, Limits,
    Observed, Reading, Receive, Schema, Selector, SessionAction, Signature, Target, TargetId, Type,
    Value, WatchEvent,
};

use crate::{CliError, terminal::OUT};

/// A watch in this process or in the daemon. Both print the same records.
pub(crate) trait Stream {
    fn capability(&self) -> &Capability;
    fn binding(&self) -> &Binding;
    fn descriptor(&self) -> &Descriptor;
    fn selection(&self) -> &[Selector];
    fn rate_hz(&self) -> u32;
    fn acquisition(&self) -> Acquisition;
    fn clock_source(&self) -> ClockSource;
    fn next(&mut self, timeout: std::time::Duration) -> Result<Receive, CliError>;
}

macro_rules! stream {
    ($watch:ty) => {
        impl Stream for $watch {
            fn capability(&self) -> &Capability {
                self.capability()
            }
            fn binding(&self) -> &Binding {
                self.binding()
            }
            fn descriptor(&self) -> &Descriptor {
                self.descriptor()
            }
            fn selection(&self) -> &[Selector] {
                self.selection()
            }
            fn rate_hz(&self) -> u32 {
                self.rate_hz()
            }
            fn acquisition(&self) -> Acquisition {
                self.acquisition()
            }
            fn clock_source(&self) -> ClockSource {
                self.clock_source()
            }
            fn next(&mut self, timeout: std::time::Duration) -> Result<Receive, CliError> {
                Ok(self.recv_timeout(timeout)?)
            }
        }
    };
}
stream!(verlet_core::Watch);
stream!(verlet_daemon::Watch);
use verlet_recording::{Change, ChangeKind, Outcome};

/// Each capture describes one schema and stream.
const SCHEMA_ID: u32 = 1;
const STREAM_ID: u32 = 1;

pub(crate) fn targets_json<'a>(targets: impl Iterator<Item = &'a Target>) -> Json {
    targets
        .map(|target| {
            json!({
                "id": target.id.as_str(),
                "device": target.connection.device.to_string(),
                "interface": target.connection.interface.to_string(),
                "transport": target.connection.transport.to_string(),
            })
        })
        .collect()
}

pub(crate) fn write_targets(out: &mut impl Write, targets: &[&Target]) -> io::Result<()> {
    let width = targets
        .iter()
        .map(|target| target.id.as_str().chars().count())
        .max()
        .unwrap_or_default();
    for target in targets {
        let connection = &target.connection;
        writeln!(
            out,
            "{:<width$}  {} · {} · {}",
            target.id.as_str(),
            connection.device,
            connection.interface,
            connection.transport
        )?;
    }
    Ok(())
}

type Entry<'a> = (&'a Capability, &'a [Binding]);

fn value_ref(schema: &Schema<'_>, descriptor: &Descriptor) -> Json {
    let index = schema
        .id(&descriptor.ty)
        .expect("descriptor was included in this schema");
    let mut result = json!({"type": index.index()});
    add_constraints(&mut result, descriptor);
    result
}

fn add_constraints(result: &mut Json, descriptor: &Descriptor) {
    if let Some(table) = &descriptor.variants {
        result["variants"] = json!({"policy": table.policy().as_str(), "tags": table.tags()});
    }
    if let Some(unit) = &descriptor.unit {
        result["unit"] = json!(unit.to_string());
    }
    if let Some(bounds) = descriptor.limits {
        let (min, max) = match bounds {
            Limits::F32Either(a, b) => {
                result["choices"] = json!([a, b]);
                return;
            }
            Limits::F32(a, b) => (json!(a), json!(b)),
            Limits::U64(a, b) => (json!(a.to_string()), json!(b.to_string())),
        };
        result["min"] = min;
        result["max"] = max;
    }
}

fn types_json(schema: &Schema<'_>) -> Json {
    schema
        .types()
        .iter()
        .map(|ty| match ty {
            Type::Scalar(scalar) => json!(scalar.to_string()),
            Type::InvocationId => json!("invocation_id"),
            Type::Record { name, fields } => json!({
                "record": name,
                "fields": fields.iter().map(|field| {
                    let mut info = value_ref(schema, &field.value);
                    info["name"] = json!(field.name);
                    info
                }).collect::<Vec<_>>(),
            }),
            Type::Array { element, length } => {
                let index = schema
                    .id(&element.ty)
                    .expect("schema includes the array element type");
                let mut array = json!({"array":index.index()});
                if element.unit.is_some() || element.limits.is_some() || element.variants.is_some()
                {
                    let mut metadata = json!({});
                    add_constraints(&mut metadata, element);
                    array["element"] = metadata;
                }
                match length {
                    Length::Fixed(n) => array["count"] = json!(n),
                    Length::AtMost(n) => array["max_count"] = json!(n),
                }
                array
            }
        })
        .collect()
}

pub(crate) fn selection_json(path: &[Selector]) -> Json {
    path.iter()
        .map(|step| match step {
            Selector::Field(name) => json!({"field":name}),
            Selector::Index(index) => json!({"index":index}),
        })
        .collect()
}

fn primary(cap: &Capability) -> &Descriptor {
    cap.operations
        .iter()
        .find_map(Signature::output)
        .or_else(|| cap.operations.iter().find_map(Signature::input))
        .expect("validated capability has at least one operation")
}

pub(crate) fn capabilities_json(entries: &[Entry<'_>]) -> Json {
    entries.iter().map(|&(cap, bindings)| {
        let mut schema = Schema::default();
        let signatures: Vec<_> = cap.operations.iter().map(|sig| {
            let mut entry = json!({"operation":sig.operation().to_string()});
            for (key, descriptor) in [("input",sig.input()),("output",sig.output())] {
                if let Some(d) = descriptor {
                    schema.include(&d.ty);
                    entry[key] = value_ref(&schema, d);
                }
            }
            entry
        }).collect();
        json!({
            "id":cap.id.as_str(), "path":cap.path,
            "roles":cap.roles.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "operations":signatures, "types":types_json(&schema),
            "bindings":bindings.iter().map(|binding| {
                let mut entry = json!({"id": binding.id.as_str(), "source":binding.source.to_string(),
                    "operation":binding.operation.to_string(), "status":binding.status.to_string()});
                if let Some(spec) = binding.subscription {
                    entry["acquisition"] = json!(spec.acquisition.to_string());
                    entry["clock"] = json!(spec.clock.to_string());
                    entry["max_rate_hz"] = json!(spec.max_rate_hz);
                }
                if let Some(reason) = binding.status.reason() { entry["reason"] = json!(reason); }
                entry
            }).collect::<Vec<_>>(),
        })
    }).collect()
}

/// One session action with its readiness. The reason is a stable code.
pub(crate) fn action_json(action: &SessionAction) -> Json {
    let effects: Vec<_> = action.effects().iter().map(ToString::to_string).collect();
    let mut row = json!({
        "action": action.name(),
        "status": action.availability().to_string(),
        "effects": effects,
    });
    if let Some(reason) = action.reason() {
        row["reason"] = json!(reason.to_string());
    }
    if let Some(sharing) = action.sharing() {
        row["sharing"] = json!(sharing.to_string());
    }
    if let SessionAction::ReadHistory { kind, sources, .. } = action {
        row["kind"] = json!(kind.to_string());
        row["sources"] = json!(sources);
    }
    if let SessionAction::ReadSerial { baud, .. } = action {
        row["baud"] = json!(baud);
        row["history_bytes"] = json!(verlet_core::CONSOLE_HISTORY_BYTES);
        row["max_read_bytes"] = json!(verlet_core::SERIAL_CHUNK_BYTES);
    }
    if let SessionAction::ReadRttUp(rtt) = action {
        row["channel_limit"] = json!(verlet_core::RTT_CHANNEL_LIMIT);
        row["history_bytes"] = json!(verlet_core::RTT_HISTORY_BYTES);
        row["max_drain_bytes"] = json!(verlet_core::RTT_MAX_DRAIN_BYTES);
        if let Some(count) = rtt.up_count() {
            row["up_count"] = json!(count);
        }
        let channels: Vec<_> = rtt
            .channels()
            .map(|index| {
                let status = rtt.channel_availability(index).to_string();
                let mut channel = json!({"index": index, "status": status});
                if let Some(reason) = rtt.channel_reason(index) {
                    channel["reason"] = json!(reason.to_string());
                }
                channel
            })
            .collect();
        if !channels.is_empty() {
            row["channels"] = json!(channels);
        }
    }
    row
}

/// The catalog and actions of one open session, as `capabilities --map`.
pub(crate) fn map_json(
    session: &str,
    target: &Target,
    entries: &[Entry<'_>],
    actions: &[SessionAction],
) -> Json {
    json!({
        "session": session,
        "target": targets_json(std::iter::once(target))[0],
        "capabilities": capabilities_json(entries),
        "actions": actions.iter().map(action_json).collect::<Vec<_>>(),
    })
}

/// The capability tree under its route, then one row per action. A
/// blocked or unchecked action shows why.
pub(crate) fn write_map(
    out: &mut impl Write,
    target: &Target,
    entries: &[Entry<'_>],
    full: bool,
    actions: &[SessionAction],
) -> io::Result<()> {
    write_targets(out, &[target])?;
    write_tree(out, entries, full)?;
    writeln!(out, "Actions")?;
    let width = actions
        .iter()
        .map(|action| action.name().len())
        .max()
        .unwrap_or_default();
    for action in actions {
        let status = action.availability().to_string();
        write!(out, "  {:<width$}  {status}", action.name())?;
        if let Some(reason) = action.reason() {
            write!(out, "  {}", reason.explanation())?;
        }
        writeln!(out)?;
        if let SessionAction::ReadHistory { kind, sources, .. } = action {
            writeln!(out, "    {kind}  ·  {sources} sources")?;
        }
        if let SessionAction::ReadSerial { baud, .. } = action {
            writeln!(out, "    {baud} baud  ·  8N1  ·  receive only")?;
        }
        let SessionAction::ReadRttUp(rtt) = action else {
            continue;
        };
        if let Some(count) = rtt.up_count() {
            writeln!(out, "    up channels  {count}")?;
        }
        for index in rtt.channels() {
            let status = rtt.channel_availability(index);
            write!(out, "    channel {index}  {status}")?;
            if let Some(reason) = status.reason() {
                write!(out, "  {reason}")?;
            }
            writeln!(out)?;
        }
    }
    Ok(())
}

pub(crate) fn write_capabilities(
    out: &mut impl Write,
    target: &TargetId,
    entries: &[Entry<'_>],
    full: bool,
) -> io::Result<()> {
    let title = OUT.title;
    writeln!(out, "{title}{target}{title:#}")?;
    write_tree(out, entries, full)
}

/// Longer listings show an overview unless the caller asks for everything.
const FULL_ENTRIES: usize = 40;
const OVERVIEW_ROWS: usize = 20;

fn write_tree(out: &mut impl Write, entries: &[Entry<'_>], full: bool) -> io::Result<()> {
    let tree = Tree::new(entries.iter().copied());
    if full || entries.len() <= FULL_ENTRIES {
        return write_children(out, tree.root(), "");
    }
    write_overview(out, tree.root())?;
    let blocked = entries
        .iter()
        .filter(|(_, bindings)| bindings.iter().any(|b| b.status != Availability::Available))
        .count();
    write!(out, "{} capabilities", entries.len())?;
    if blocked > 0 {
        write!(out, ", {blocked} with an unavailable binding")?;
    }
    writeln!(out, ". Use --search TEXT, or --all to list them.")
}

/// Counts per path. Each path also works as search text.
fn write_overview(out: &mut impl Write, root: PathGroup<'_>) -> io::Result<()> {
    fn count(group: PathGroup<'_>) -> usize {
        group.declarations().count() + group.children().map(count).sum::<usize>()
    }
    let mut rows: Vec<_> = root.children().map(|g| (g, count(g))).collect();
    // Split the largest group that still fits. Keep a group whose children are
    // all single entries, since a split would only list them.
    while let Some(index) = (0..rows.len())
        .filter(|&i| {
            let (group, entries) = rows[i];
            let children = group.children().count();
            group.declarations().next().is_none()
                && children < entries
                && rows.len() - 1 + children <= OVERVIEW_ROWS
        })
        .max_by_key(|&i| rows[i].1)
    {
        let (group, _) = rows.swap_remove(index);
        rows.extend(group.children().map(|g| (g, count(g))));
    }
    // Only a root with many children can still exceed the limit.
    rows.sort_by_key(|&(_, entries)| std::cmp::Reverse(entries));
    let hidden = rows.split_off(rows.len().min(OVERVIEW_ROWS));
    rows.sort_unstable_by_key(|(group, _)| group.path());
    let width = rows
        .iter()
        .map(|(group, _)| group.path().chars().count())
        .max()
        .unwrap_or_default();
    for (group, entries) in &rows {
        writeln!(out, "  {:<width$}  {entries}", group.path())?;
    }
    if !hidden.is_empty() {
        let entries: usize = hidden.iter().map(|(_, n)| n).sum();
        writeln!(out, "  {} more groups  {entries}", hidden.len())?;
    }
    Ok(())
}

/// Paths group entries for display. Only the capability ID identifies an entry.
/// The shared index keeps declaration order. Text output sorts sibling names.
fn write_children(out: &mut impl Write, group: PathGroup<'_>, prefix: &str) -> io::Result<()> {
    let mut children: Vec<_> = group.children().collect();
    children.sort_unstable_by_key(PathGroup::name);
    let width = children
        .iter()
        .map(|child| child.name().chars().count())
        .max()
        .unwrap_or_default();
    for (index, node) in children.iter().enumerate() {
        let name = node.name();
        let (branch, indent) = if index + 1 == children.len() {
            ("└── ", "    ")
        } else {
            ("├── ", "│   ")
        };
        if node.declarations().next().is_none() {
            writeln!(out, "{prefix}{branch}{name}")?;
        }
        for (i, (capability, bindings)) in node.declarations().enumerate() {
            if i == 0 {
                write!(out, "{prefix}{branch}{name:<width$}")?;
            } else {
                write!(out, "{prefix}{indent}{:width$}", "")?;
            }
            let accent = OUT.accent;
            write!(out, "  {accent}{}{accent:#}", capability.id)?;
            if let [Signature::Invoke { input, output }] = capability.operations.as_slice() {
                write!(out, " · {} → {}", input.ty, output.ty)?;
            } else {
                let value = primary(capability);
                write!(out, " · {}", describe(value))?;
                if let Some(Signature::Write(input)) =
                    capability.signature(verlet_core::Operation::Write)
                    && input.limits.is_some()
                    && input != value
                {
                    write!(out, " · write {}", describe(input))?;
                }
            }
            for role in &capability.roles {
                write!(out, " · {role}")?;
            }
            for signature in &capability.operations {
                let op = signature.operation();
                if !bindings.iter().any(|b| b.operation == op) {
                    write!(out, " · {op}")?;
                    if !bindings.is_empty() {
                        write!(out, " (unbound)")?;
                    }
                }
            }
            for binding in bindings {
                if let Some(spec) = binding.subscription {
                    write!(
                        out,
                        "\n{prefix}{indent}    subscribe via {} · {} · {} clock · up to {} Hz",
                        binding.id, spec.acquisition, spec.clock, spec.max_rate_hz
                    )?;
                } else {
                    write!(out, " · {} via {}", binding.operation, binding.id)?;
                }
                if binding.status != Availability::Available {
                    let warning = OUT.warning;
                    write!(out, " {warning}({}){warning:#}", binding.status)?;
                    if let Some(reason) = binding.status.reason() {
                        write!(out, " {reason}")?;
                    }
                }
            }
            writeln!(out)?;
            let value = match capability.operations.as_slice() {
                [Signature::Invoke { input, .. }] => input,
                _ => primary(capability),
            };
            write_fields(out, value, &format!("{prefix}{indent}"))?;
        }
        write_children(out, *node, &format!("{prefix}{indent}"))?;
    }
    Ok(())
}

fn describe(descriptor: &Descriptor) -> String {
    let mut label = descriptor.ty.to_string();
    if let Some(table) = &descriptor.variants {
        let tags = table
            .tags()
            .iter()
            .map(|(tag, name)| format!("{name}={tag}"))
            .collect::<Vec<_>>();
        label.push_str(&format!(
            " · {} {{{}}}",
            table.policy().as_str(),
            tags.join(", ")
        ));
    }
    if let Some(unit) = &descriptor.unit {
        label.push_str(&format!(" · {unit}"));
    }
    match descriptor.limits {
        Some(Limits::F32Either(a, b)) => label.push_str(&format!(" · {a} or {b}")),
        Some(Limits::F32(a, b)) => label.push_str(&format!(" · {a}..={b}")),
        Some(Limits::U64(a, b)) => label.push_str(&format!(" · {a}..={b}")),
        None => {}
    }
    label
}

fn write_fields(out: &mut impl Write, descriptor: &Descriptor, prefix: &str) -> io::Result<()> {
    if let Type::Record { fields, .. } = &descriptor.ty {
        for (i, field) in fields.iter().enumerate() {
            let (branch, indent) = if i + 1 == fields.len() {
                ("└── ", "    ")
            } else {
                ("├── ", "│   ")
            };
            writeln!(
                out,
                "{prefix}{branch}{}  {}",
                field.name,
                describe(&field.value)
            )?;
            write_fields(out, &field.value, &format!("{prefix}{indent}"))?;
        }
    }
    Ok(())
}

fn selected_label(cap: &Capability, path: &[Selector]) -> String {
    if path.is_empty() {
        return cap.id.to_string();
    }
    let separator = if matches!(path[0], Selector::Index(_)) {
        ""
    } else {
        "."
    };
    format!("{}{separator}{}", cap.id, path_text(path))
}

/// Selectors as `--select` parses them.
pub fn path_text(path: &[Selector]) -> String {
    let mut text = String::new();
    for (i, step) in path.iter().enumerate() {
        if i > 0 && matches!(step, Selector::Field(_)) {
            text.push('.');
        }
        text.push_str(&step.to_string());
    }
    text
}

/// Reads embed the type table. Watches send it once in a separate schema record.
fn observation_metadata(
    target: &TargetId,
    capability: &Capability,
    binding: &Binding,
    descriptor: &Descriptor,
    selection: &[Selector],
) -> (Json, Json) {
    let mut schema = Schema::default();
    schema.include(&descriptor.ty);
    let mut metadata = value_ref(&schema, descriptor);
    metadata["target"] = json!(target.as_str());
    metadata["capability"] = json!(capability.id.as_str());
    metadata["binding"] = json!(binding.id.as_str());
    if !selection.is_empty() {
        metadata["select"] = selection_json(selection);
    }
    (metadata, types_json(&schema))
}

pub(crate) fn reading_json(target: &TargetId, reading: &Reading<'_>) -> Json {
    let (mut result, types) = observation_metadata(
        target,
        reading.capability,
        reading.binding,
        reading.descriptor,
        &reading.selection,
    );
    result["types"] = types;
    result["time_us"] = json!(reading.time_us.to_string());
    result["value"] = value_json(&reading.value);
    result
}

fn show_value(value: &Value, d: &Descriptor) -> String {
    d.display_value(value)
}

// Rust's shortest round-tripping float representation keeps the decimal
// point on whole floats. Never route integer values through a float.
fn cell(value: &Value, d: &Descriptor) -> String {
    if let Value::F32(number) = value {
        return match &d.unit {
            Some(unit) => format!("{number:?} {unit}"),
            None => format!("{number:?}"),
        };
    }
    show_value(value, d)
}

pub(crate) fn write_reading(out: &mut impl Write, reading: &Reading<'_>) -> io::Result<()> {
    let (title, accent, muted) = (OUT.title, OUT.accent, OUT.muted);
    let name = selected_label(reading.capability, &reading.selection);
    let d = reading.descriptor;
    if let (Type::Record { fields, .. }, Value::Record(record)) = (&d.ty, &reading.value) {
        writeln!(out, "{title}{name}{title:#}  {muted}{}{muted:#}", d.ty)?;
        let width = fields
            .iter()
            .map(|f| f.name.chars().count())
            .max()
            .unwrap_or(0);
        let values: Vec<_> = fields
            .iter()
            .map(|field| cell(&record[&field.name], &field.value))
            .collect();
        let size = values
            .iter()
            .map(|value| value.chars().count())
            .max()
            .unwrap_or(0)
            .min(24);
        for (field, value) in fields.iter().zip(values) {
            writeln!(
                out,
                "  {:width$}  {accent}{value:>size$}{accent:#}  {muted}{}{muted:#}",
                field.name, field.value.ty
            )?;
        }
        Ok(())
    } else {
        writeln!(
            out,
            "{title}{name}{title:#}  {accent}{}{accent:#}  {muted}{}{muted:#}",
            cell(&reading.value, d),
            d.ty
        )
    }
}

/// The schema, stream and clock records that precede the samples.
pub(crate) fn stream_header(target: &TargetId, watch: &impl Stream) -> [Json; 3] {
    let (mut stream, types) = observation_metadata(
        target,
        watch.capability(),
        watch.binding(),
        watch.descriptor(),
        watch.selection(),
    );
    stream["kind"] = json!("stream");
    stream["id"] = json!(STREAM_ID);
    stream["schema"] = json!(SCHEMA_ID);
    stream["rate_hz"] = json!(watch.rate_hz());
    stream["acquisition"] = json!(watch.acquisition().to_string());
    [
        json!({"kind":"schema","id":SCHEMA_ID,"types":types}),
        stream,
        json!({ "kind": "clock", "stream": STREAM_ID, "source": watch.clock_source().to_string(), "unit": "us" }),
    ]
}

pub(crate) fn replay_header(index: usize, s: &verlet_recording::Stream) -> [Json; 3] {
    let mut schema = Schema::default();
    schema.include(&s.descriptor.ty);
    let mut stream = value_ref(&schema, &s.descriptor);
    let id = index + 1;
    stream["kind"] = json!("stream");
    stream["id"] = json!(id);
    stream["schema"] = json!(id);
    stream["target"] = json!(s.target.as_str());
    stream["capability"] = json!(s.id.as_str());
    stream["binding"] = json!(s.binding.as_str());
    stream["rate_hz"] = json!(s.rate_hz);
    stream["acquisition"] = json!(s.acquisition.to_string());
    if !s.selection.is_empty() {
        stream["select"] = selection_json(&s.selection);
    }
    if let Some(origin) = s.origin_json.as_deref() {
        stream["origin"] = serde_json::from_str(origin).unwrap_or_else(|_| json!(origin));
    }
    [
        json!({"kind":"schema","id":id,"types":types_json(&schema)}),
        stream,
        json!({"kind":"clock","stream":id,"source":s.clock.to_string(),"unit":"us"}),
    ]
}

/// The printed table only needs headings for small, flat records. A large
/// or nested record keeps its field names beside each value.
pub(crate) struct WatchTable {
    widths: Vec<usize>,
}

impl WatchTable {
    pub(crate) fn start(out: &mut impl Write, watch: &impl Stream) -> io::Result<Self> {
        let (title, muted) = (OUT.title, OUT.muted);
        let name = selected_label(watch.capability(), watch.selection());
        let d = watch.descriptor();
        writeln!(
            out,
            "{title}{name}{title:#}  {muted}{}   {} Hz   {} · {} · {} clock{muted:#}\n",
            describe(d),
            watch.rate_hz(),
            watch.binding().id,
            watch.acquisition(),
            watch.clock_source()
        )?;
        let fields = match &d.ty {
            Type::Record { fields, .. }
                if fields.len() <= 4
                    && fields.iter().all(|f| matches!(f.value.ty, Type::Scalar(_))) =>
            {
                fields.as_slice()
            }
            _ => &[],
        };
        write!(out, "{muted}{:>13}", "Time")?;
        let mut widths = Vec::with_capacity(fields.len());
        for field in fields {
            let width = field.name.chars().count().max(14);
            write!(out, "  {:>width$}", field.name)?;
            widths.push(width);
        }
        if fields.is_empty() {
            let label = if matches!(d.ty, Type::Scalar(_)) {
                name.rsplit('.').next().unwrap_or("Value")
            } else {
                "Value"
            };
            write!(out, "  {label:>14}")?;
        }
        writeln!(out, "{muted:#}")?;
        Ok(Self { widths })
    }
}

pub(crate) fn write_trace_record(
    out: &mut impl Write,
    record: &verlet_recording::TraceRecord,
    elapsed: u64,
    jsonl: bool,
) -> io::Result<()> {
    use verlet_recording::{TraceRecord, verlet_trace::Kind};
    match record {
        TraceRecord::Task(task) => {
            if jsonl {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "kind":"task", "elapsed_us":elapsed.to_string(),
                        "task":task.task, "name":task.name,
                        "period_us":task.period_us, "deadline_us":task.deadline_us,
                    })
                )?;
            } else {
                write!(out, "  0x{:08x} · {}", task.task, task.name)?;
                if let Some(us) = task.period_us {
                    write!(out, " · period {us} µs")?;
                }
                if let Some(us) = task.deadline_us {
                    write!(out, " · deadline {us} µs")?;
                }
                writeln!(out)?;
            }
        }
        TraceRecord::Event(event) => {
            let (kind, task) = match event.kind {
                Kind::PollStart => ("poll_start", None),
                Kind::ExecutorIdle => ("executor_idle", None),
                Kind::Spawn(id) => ("spawn", Some(id)),
                Kind::Ready(id) => ("ready", Some(id)),
                Kind::PollBegin(id) => ("poll_begin", Some(id)),
                Kind::PollEnd(id) => ("poll_end", Some(id)),
                Kind::End(id) => ("end", Some(id)),
                Kind::Lost(_) => ("lost", None),
            };
            if jsonl {
                let mut row = json!({"kind":kind, "time_us":event.time_us.to_string(),
                    "elapsed_us":elapsed.to_string()});
                if let Kind::Lost(n) = event.kind {
                    row["count"] = json!(n);
                } else {
                    row["executor"] = json!(event.executor);
                }
                if let Some(task) = task {
                    row["task"] = json!(task);
                }
                writeln!(out, "{row}")?;
            } else if let Kind::Lost(n) = event.kind {
                writeln!(out, "{} µs · lost {n} events", event.time_us)?;
            } else {
                write!(
                    out,
                    "{} µs · executor {} · {kind}",
                    event.time_us, event.executor
                )?;
                if let Some(task) = task {
                    write!(out, " 0x{task:08x}")?;
                }
                writeln!(out)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn event_json(event: &WatchEvent) -> Json {
    match event {
        WatchEvent::Sample(sample) => json!({
            "kind": "sample",
            "stream": STREAM_ID,
            "sequence": sample.sequence.to_string(),
            "time_us": sample.time_us.to_string(),
            "value": value_json(&sample.value),
        }),
        WatchEvent::Gap {
            sequence,
            time_us,
            count,
            reason,
        } => json!({
            "kind": "gap",
            "stream": STREAM_ID,
            "sequence": sequence.to_string(),
            "time_us": time_us.to_string(),
            "count": count.to_string(),
            "code": reason.code(),
            "reason": reason.to_string(),
        }),
    }
}

/// The end of a capture whose watch failed. How much is missing after
/// `sequence`, and since when, is unknown.
pub(crate) fn interrupted_json(sequence: u64, code: &str, reason: &str) -> Json {
    json!({
        "kind": "gap",
        "stream": STREAM_ID,
        "sequence": sequence.to_string(),
        "time_us": null,
        "count": null,
        "code": code,
        "reason": reason,
    })
}

fn seconds(us: u64) -> String {
    let whole = us / 1_000_000;
    let fraction = us % 1_000_000;
    if fraction.is_multiple_of(1_000) {
        format!("{whole}.{:03} s", fraction / 1_000)
    } else {
        format!("{whole}.{fraction:06} s")
    }
}

pub(crate) fn write_event(
    out: &mut impl Write,
    event: &WatchEvent,
    descriptor: &Descriptor,
    table: Option<&WatchTable>,
) -> io::Result<()> {
    let (muted, accent, warning) = (OUT.muted, OUT.accent, OUT.warning);
    match event {
        WatchEvent::Sample(sample) => {
            write!(out, "{muted}{:>13}{muted:#}", seconds(sample.time_us))?;
            if let (Some(table), Value::Record(record), Type::Record { fields, .. }) =
                (table, &sample.value, &descriptor.ty)
                && !table.widths.is_empty()
            {
                for (width, field) in table.widths.iter().zip(fields) {
                    let value = cell(&record[&field.name], &field.value);
                    write!(out, "  {accent}{value:>width$}{accent:#}")?;
                }
                writeln!(out)
            } else {
                let value = cell(&sample.value, descriptor);
                writeln!(out, "  {accent}{value:>14}{accent:#}")
            }
        }
        WatchEvent::Gap {
            time_us,
            count,
            reason,
            ..
        } => writeln!(
            out,
            "{muted}{:>13}{muted:#}  {warning}gap · {count} missing{warning:#}  {reason}",
            seconds(*time_us)
        ),
    }
}

fn observed_json(read: &Observed) -> Json {
    json!({
        "clock": read.clock.to_string(),
        "time_us": read.time_us.to_string(),
        "value": value_json(&read.value),
    })
}

/// A recorded write or loss report. The record is data and names no way to send it.
pub(crate) fn change_json(change: &Change) -> Json {
    let mut row = journal_json(change.sequence, &change.kind);
    row["elapsed_us"] = json!(change.elapsed_us.to_string());
    row
}

pub(crate) fn journal_json(sequence: u64, kind: &ChangeKind) -> Json {
    let mut row = match kind {
        ChangeKind::Missed { count } => json!({
            "kind": "missed_writes",
            "count": count.to_string(),
        }),
        ChangeKind::Write(w) => {
            let (outcome, reason) = match &w.outcome {
                Outcome::Acknowledged => ("acknowledged", None),
                Outcome::Rejected(reason) => ("rejected", Some(reason)),
                Outcome::Unknown(reason) => ("unknown", Some(reason)),
            };
            // Each record carries its own type table. A write has no stream header.
            let mut schema = Schema::default();
            schema.include(&w.descriptor.ty);
            let mut row = value_ref(&schema, &w.descriptor);
            row["kind"] = json!("write");
            row["types"] = types_json(&schema);
            row["capability"] = json!(w.id.as_str());
            row["binding"] = json!(w.binding.as_str());
            row["value"] = value_json(&w.value);
            row["dispatched_us"] = json!(w.dispatched_us.to_string());
            row["received_us"] = json!(w.received_us.map(|t| t.to_string()));
            row["outcome"] = json!(outcome);
            if let Some(reason) = reason {
                row["reason"] = json!(reason);
            }
            if let Some(checked) = &w.checked {
                let mut reads = json!({ "before": observed_json(&checked.before) });
                match &checked.readback {
                    Some(Ok(read)) => reads["readback"] = observed_json(read),
                    Some(Err((code, message))) => {
                        reads["readback_failure"] = json!({"code": code, "message": message});
                    }
                    None => {}
                }
                row["checked"] = reads;
            }
            row
        }
    };
    row["sequence"] = json!(sequence.to_string());
    row
}

pub(crate) fn write_change(out: &mut impl Write, change: &Change) -> io::Result<()> {
    write_journal(out, &change.kind)
}

pub(crate) fn write_journal(out: &mut impl Write, kind: &ChangeKind) -> io::Result<()> {
    let w = match kind {
        ChangeKind::Missed { count } => return writeln!(out, "{count} writes missed"),
        ChangeKind::Write(w) => w,
    };
    write!(
        out,
        "write {} = {} · sent {} us",
        w.id,
        show_value(&w.value, &w.descriptor),
        w.dispatched_us
    )?;
    if let Some(received) = w.received_us {
        write!(out, " · reply {received} us")?;
    }
    match &w.outcome {
        Outcome::Acknowledged => write!(out, " · acknowledged")?,
        Outcome::Rejected(reason) => write!(out, " · rejected: {reason}")?,
        Outcome::Unknown(reason) => write!(out, " · outcome unknown: {reason}")?,
    }
    if let Some(checked) = &w.checked {
        let show = |read: &Observed| show_value(&read.value, &checked.descriptor);
        write!(out, " · was {}", show(&checked.before))?;
        match &checked.readback {
            Some(Ok(read)) => write!(out, " · read back {}", show(read))?,
            Some(Err((_, message))) => write!(out, " · readback failed: {message}")?,
            None => {}
        }
    }
    writeln!(out)
}

/// Encodes a value without losing bits or producing invalid JSON numbers.
pub(crate) fn value_json(value: &Value) -> Json {
    match value {
        Value::U8(v) => json!(v),
        Value::U16(v) => json!(v),
        Value::U32(v) => json!(v),
        Value::I8(v) => json!(v),
        Value::I16(v) => json!(v),
        Value::I32(v) => json!(v),
        Value::Bool(v) => json!(v),
        Value::F32(v) if v.is_finite() => json!(v),
        Value::F32(v) if v.is_nan() => json!("NaN"),
        Value::F32(v) if *v > 0.0 => json!("Infinity"),
        Value::F32(_) => json!("-Infinity"),
        Value::U64(v) | Value::InvocationId(v) => json!(v.to_string()),
        Value::Record(fields) => fields
            .iter()
            .map(|(key, v)| (key.clone(), value_json(v)))
            .collect(),
        Value::Array(values) => values.iter().map(value_json).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, MockSignal, MockTarget, Operation, Role, Sample, Unit};

    #[test]
    fn elapsed_time_keeps_every_microsecond() {
        assert_eq!(seconds(100_000), "0.100 s");
        assert_eq!(seconds(1_000_001), "1.000001 s");
        assert_eq!(seconds(u64::MAX), "18446744073709.551615 s");
    }

    #[test]
    fn capability_metadata_is_rendered_without_sampling() {
        let mut target = MockTarget::new("bench".parse().unwrap());
        let signal = MockSignal::f32("adc.0".parse().unwrap(), "mV".parse().unwrap(), |_| {
            panic!("listing capabilities must not sample a source")
        })
        .with_roles([Role::Signal, "lab.voltage".parse().unwrap()])
        .with_status(
            Operation::Subscribe,
            Availability::Blocked("clock_missing".into()),
        );
        target.add_signal(signal).unwrap();
        let session = target.open().unwrap();
        let live: Vec<_> = session.discovery().collect();
        let entries = capabilities_json(&live);
        assert_eq!(entries[0]["roles"], json!(["signal", "lab.voltage"]));
        assert_eq!(entries[0]["types"], json!(["f32"]));
        assert_eq!(
            entries[0]["operations"][0]["output"],
            json!({"type":0,"unit":"mV"})
        );
        assert_eq!(
            entries[0]["bindings"],
            json!([
                {"id":"mock", "source":"mock", "operation":"read", "status":"available"},
                {"id":"mock", "source":"mock", "operation":"subscribe", "acquisition":"poll", "clock":"target", "max_rate_hz":1000, "status":"blocked", "reason":"clock_missing"}
            ])
        );

        let mut text = Vec::new();
        let visible: Vec<_> = session.discovery().collect();
        write_capabilities(&mut text, &session.target().id, &visible, true).unwrap();
        let tree = String::from_utf8(text).unwrap();
        for label in ["lab.voltage", "mV", "blocked", "clock_missing"] {
            assert!(tree.contains(label), "missing {label} in {tree}");
        }
    }

    #[test]
    fn action_rows_carry_stable_codes_and_only_observed_channels() {
        use verlet_core::{RttAccess, SessionFacts, TraceAccess};

        let mut facts = SessionFacts {
            can_sources: 0,
            rtt: RttAccess::observed(Some(3), [0], [2]),
            trace: Some(TraceAccess::new(Some(false), true)),
            probe: true,
            link: true,
            firmware: Some(true),
            serial_baud: None,
            closed: false,
        };
        let rows =
            |facts: &SessionFacts| -> Vec<_> { facts.actions().iter().map(action_json).collect() };
        let seen = rows(&facts);
        assert_eq!(
            (&seen[0]["status"], &seen[0]["reason"], &seen[0]["up_count"]),
            (&json!("unknown"), &json!("channel_unchecked"), &json!(3))
        );
        // Channel 1 exists and has no observation, so it has no row.
        assert_eq!(
            seen[0]["channels"],
            json!([
                {"index": 0, "status": "available"},
                {"index": 2, "status": "blocked", "reason": "cursor_uncertain"}
            ])
        );
        // A held slot hides the refusal until its release.
        assert_eq!(
            seen[1],
            json!({
                "action": "start_task_trace", "status": "blocked", "reason": "trace_busy",
                "sharing": "exclusive", "effects": ["consume_trace_records"]
            })
        );
        for (row, name) in
            seen[2..]
                .iter()
                .zip(["inspect_probe", "inspect_link", "inspect_firmware"])
        {
            assert_eq!(
                row,
                &json!({"action": name, "status": "available", "effects": []})
            );
        }

        let target = MockTarget::new("bench".parse().unwrap());
        let mut text = Vec::new();
        write_map(&mut text, target.descriptor(), &[], true, &facts.actions()).unwrap();
        let text = String::from_utf8(text).unwrap();
        for row in [
            "bench  mock · virtual · in-process\nActions\n",
            "  start_task_trace  blocked  Another reader holds the task trace of this session\n",
            "    channel 0  available\n",
            "    channel 2  blocked  A read offset store may not have reached the target.",
            "  inspect_firmware  available\n",
        ] {
            assert!(text.contains(row), "missing {row:?} in {text}");
        }

        // A block on the route applies to every observed channel.
        facts.firmware = Some(false);
        let waiting = &rows(&facts)[0];
        assert_eq!(
            (&waiting["status"], &waiting["reason"]),
            (&json!("blocked"), &json!("identity_unavailable"))
        );
        for channel in waiting["channels"].as_array().unwrap() {
            assert_eq!(channel["reason"], "identity_unavailable");
        }
        // A closed attachment keeps the limits and drops the observations.
        facts.closed = true;
        let closed = &rows(&facts)[0];
        assert_eq!(closed["reason"], "session_closed");
        assert_eq!(closed["channel_limit"], 32);
        assert!(closed.get("channels").is_none() && closed.get("up_count").is_none());
    }

    #[test]
    fn a_shared_path_keeps_both_capability_ids_visible() {
        let ids = ["left.speed", "right.speed"];
        let mut target = MockTarget::new("bench".parse().unwrap());
        for id in ids {
            let signal = MockSignal::u64(id.parse().unwrap(), Unit::Count, |time| time);
            target.add_signal(signal.with_path("motors.speed")).unwrap();
        }
        let session = target.open().unwrap();
        let mut text = Vec::new();
        let visible: Vec<_> = session.discovery().collect();
        write_capabilities(&mut text, &session.target().id, &visible, true).unwrap();
        let tree = String::from_utf8(text).unwrap();
        for id in ids {
            assert!(tree.contains(id), "missing {id} in {tree}");
        }
    }

    #[test]
    fn the_shared_path_index_keeps_the_sorted_text_tree() {
        use verlet_core::{Field, ScalarType};

        let float = || Descriptor::scalar(ScalarType::F32);
        let state = Descriptor::record(
            "MotorState",
            vec![Field::new("speed", float()), Field::new("current", float())],
        );
        let record = |id: &str, path: &str| {
            MockSignal::structured(id.parse().unwrap(), state.clone(), |_| unreachable!())
                .with_path(path)
        };
        let scalar = |id: &str, path: &str| {
            MockSignal::u64(id.parse().unwrap(), Unit::Count, |time| time).with_path(path)
        };
        // Declared out of name order, with a shared path, a field and a
        // declaration at one path, and a scalar above other declarations.
        let mut target = MockTarget::new("bench".parse().unwrap());
        for signal in [
            scalar("zeta", "zeta"),
            scalar("right.speed", "motors.speed"),
            scalar("raw.speed", "motor.state.speed"),
            record("motor.state", "motor.state"),
            scalar("left.speed", "motors.speed"),
            scalar("motor", "motor"),
            scalar("alpha", "motor.alpha"),
        ] {
            target.add_signal(signal).unwrap();
        }
        let session = target.open().unwrap();
        let visible: Vec<_> = session.discovery().collect();
        let mut text = Vec::new();
        write_capabilities(&mut text, &session.target().id, &visible, true).unwrap();
        // The text that the path-sorted tree printed before the shared index.
        let expected = "\
bench
├── motor   motor · u64 · count · signal · read via mock
│       {route}
│   ├── alpha  alpha · u64 · count · signal · read via mock
│   │       {route}
│   └── state  motor.state · MotorState · signal · read via mock
│           {route}
│       ├── speed  f32
│       └── current  f32
│       └── speed  raw.speed · u64 · count · signal · read via mock
│               {route}
├── motors
│   └── speed  right.speed · u64 · count · signal · read via mock
│           {route}
│              left.speed · u64 · count · signal · read via mock
│           {route}
└── zeta    zeta · u64 · count · signal · read via mock
        {route}
";
        let route = "subscribe via mock · poll · target clock · up to 1000 Hz";
        assert_eq!(
            String::from_utf8(text).unwrap(),
            expected.replace("{route}", route)
        );
    }

    #[test]
    fn enum_names_belong_to_the_descriptor_and_human_output_only() {
        use verlet_core::{ScalarType, VariantPolicy, VariantTable};
        let table = VariantTable::new(
            ScalarType::I8,
            VariantPolicy::Closed,
            vec![(-1, "Fault".into())],
        )
        .unwrap();
        let d = Descriptor::scalar(ScalarType::I8)
            .with_variants(table)
            .unwrap();
        let mut schema = Schema::default();
        let array = Descriptor::array(d.clone(), Length::Fixed(2));
        schema.include(&array.ty);
        let metadata = types_json(&schema);
        let array = &metadata[schema.id(&array.ty).unwrap().index()];
        assert_eq!(array["element"]["variants"]["tags"], json!([[-1, "Fault"]]));
        for (tag, label) in [(-1, "Fault (-1)"), (7, "Invalid (7)")] {
            let event = WatchEvent::Sample(Sample {
                sequence: 0,
                time_us: 0,
                value: Value::I8(tag),
            });
            let mut out = Vec::new();
            write_event(&mut out, &event, &d, None).unwrap();
            assert!(String::from_utf8(out).unwrap().contains(label));
            let row = event_json(&event);
            assert_eq!(row["value"], tag);
            assert!(row.get("variants").is_none());
        }
    }

    #[test]
    fn scalar_samples_preserve_small_integer_extremes_and_boolean_values() {
        for (value, expected) in [
            (Value::U8(u8::MAX), json!(255)),
            (Value::U16(u16::MAX), json!(65535)),
            (Value::U32(u32::MAX), json!(4294967295u32)),
            (Value::I8(i8::MIN), json!(-128)),
            (Value::I16(i16::MIN), json!(-32768)),
            (Value::I32(i32::MIN), json!(-2147483648i32)),
            (Value::Bool(false), json!(false)),
        ] {
            assert_eq!(value.to_string(), expected.to_string());
            let event = WatchEvent::Sample(Sample {
                sequence: 0,
                time_us: 0,
                value,
            });
            assert_eq!(event_json(&event)["value"], expected);
        }
    }

    #[test]
    fn watch_integers_round_trip_beyond_f64_precision() {
        let n = 9_007_199_254_740_993;
        let sample = WatchEvent::Sample(Sample {
            sequence: n,
            time_us: n,
            value: Value::U64(u64::MAX),
        });
        let gap = WatchEvent::Gap {
            sequence: n,
            time_us: n,
            count: n,
            reason: GapReason::BufferOverrun,
        };
        for (event, key, expected) in [(sample, "value", u64::MAX), (gap, "count", n)] {
            let line = event_json(&event).to_string();
            let record: Json = serde_json::from_str(&line).unwrap();
            for (field, value) in [("sequence", n), ("time_us", n), (key, expected)] {
                assert_eq!(
                    record[field].as_str().unwrap().parse::<u64>().unwrap(),
                    value
                );
            }
        }
    }

    #[test]
    fn values_json_cannot_represent_become_strings() {
        assert_eq!(
            value_json(&Value::InvocationId(u64::MAX)),
            json!(u64::MAX.to_string())
        );
        assert_eq!(value_json(&Value::F32(0.5)), json!(0.5));
        assert_eq!(value_json(&Value::F32(f32::NAN)), json!("NaN"));
        assert_eq!(value_json(&Value::F32(f32::INFINITY)), json!("Infinity"));
        assert_eq!(
            value_json(&Value::F32(f32::NEG_INFINITY)),
            json!("-Infinity")
        );
        assert_eq!(
            value_json(&Value::U64(u64::MAX)),
            json!(u64::MAX.to_string())
        );
    }

    #[test]
    fn a_long_listing_counts_paths_that_search_can_find() {
        use verlet_core::ScalarType;

        let make = |ids: Vec<String>| -> Vec<Capability> {
            ids.iter()
                .map(|id| {
                    let value = Descriptor::scalar(ScalarType::F32);
                    let read = vec![Signature::Read(value)];
                    Capability::new(id.parse().unwrap(), vec![], read)
                })
                .collect()
        };
        let show = |caps: &[Capability], full: bool| {
            let entries: Vec<Entry<'_>> = caps.iter().map(|c| (c, &[][..])).collect();
            let mut text = Vec::new();
            write_tree(&mut text, &entries, full).unwrap();
            String::from_utf8(text).unwrap()
        };
        let mut ids: Vec<_> = (0..200).map(|n| format!("app.flat.v{n}")).collect();
        for wheel in ["left", "right"] {
            ids.extend((0..30).map(|n| format!("app.wheel.{wheel}.v{n}")));
        }
        let caps = make(ids);
        let text = show(&caps, false);
        let rows: Vec<Vec<_>> = text
            .lines()
            .map(|l| l.split_whitespace().collect())
            .collect();
        assert_eq!(rows.len(), 4, "{text}");
        for (row, n) in rows.iter().zip([200, 30, 30]) {
            assert_eq!(row[1], n.to_string());
            assert_eq!(caps.iter().filter(|c| c.path.contains(row[0])).count(), n);
        }
        assert!(text.contains("260 capabilities. Use --search"));
        assert_eq!(show(&caps, true).matches(" · f32").count(), 260);
        assert_eq!(show(&caps[..40], false).matches(" · f32").count(), 40);

        // Many unrelated roots still give a short answer that adds up.
        let text = show(&make((0..90).map(|n| format!("v{n}")).collect()), false);
        assert!(text.lines().count() <= OVERVIEW_ROWS + 2, "{text}");
    }
}
