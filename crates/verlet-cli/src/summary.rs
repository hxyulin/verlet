use super::{CliError, output};
use serde_json::json;
use std::io::{Read, Seek, Write};

fn number(n: Option<impl ToString>) -> String {
    n.map_or_else(|| "—".into(), |n| n.to_string())
}

pub(super) fn print(
    file: impl Read + Seek,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let mut rows = Vec::new();
    for (index, (stream, stats)) in verlet_recording::summary::from_reader(file)?
        .into_iter()
        .enumerate()
    {
        let id = index + 1;
        let selection = output::path_text(&stream.selection);
        if json {
            let mut fields = json!({});
            for (path, f) in &stats.fields {
                fields[path] = json!({
                    "unit": f.unit, "finite": f.finite, "non_finite": f.non_finite,
                    "min": f.min.as_ref().map(output::value_json),
                    "max": f.max.as_ref().map(output::value_json),
                    "mean": f.mean(), "stddev": f.stddev(),
                });
            }
            let mut gaps = json!({});
            for (&code, g) in &stats.gaps {
                gaps[code] = json!({"events":g.events,"missing":g.missing.to_string()});
            }
            rows.push(json!({
                "stream": id, "capability": stream.id.as_str(), "selection": selection,
                "clock": stream.clock.to_string(),
                "first_us": stats.first_us.map(|v| v.to_string()),
                "last_us": stats.last_us.map(|v| v.to_string()),
                "samples": stats.samples, "rate_hz": stats.rate_hz(),
                "missing": stats.missing.to_string(), "gaps": gaps, "fields": fields,
                "failure": stream.failure.map(|(code,message)| json!({"code":code,"message":message})),
            }));
        } else {
            write!(out, "#{id} {}", stream.id)?;
            if !selection.is_empty() {
                write!(out, " --select {selection}")?;
            }
            writeln!(
                out,
                " · {} {}…{} us · {} samples · {} Hz · {} missing",
                stream.clock,
                number(stats.first_us),
                number(stats.last_us),
                stats.samples,
                number(stats.rate_hz()),
                stats.missing
            )?;
            for (code, g) in &stats.gaps {
                writeln!(out, "  {code} · {} gaps · {} missing", g.events, g.missing)?;
            }
            for (path, f) in &stats.fields {
                writeln!(
                    out,
                    "  {path} [{}] min {} max {} mean {} stddev {} · {} non-finite",
                    f.unit.as_deref().unwrap_or("—"),
                    number(f.min.as_ref()),
                    number(f.max.as_ref()),
                    number(f.mean()),
                    number(f.stddev()),
                    f.non_finite
                )?;
            }
            if let Some((code, message)) = stream.failure {
                writeln!(out, "  {code} · {message}")?;
            }
        }
    }
    if json {
        writeln!(out, "{}", json!({"streams":rows}))?;
    }
    Ok(out.flush()?)
}
