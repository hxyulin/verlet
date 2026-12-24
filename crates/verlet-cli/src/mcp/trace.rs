//! Optional stderr transcript. Keep one completed call together even when
//! the client runs several tools concurrently. Never mirror the RPC payload.
use std::fmt::Write as _;
use std::io::{self, Write as _};

use rmcp::{
    ErrorData,
    model::{CallToolRequestParams, CallToolResponse},
};
use serde_json::Value;

use crate::terminal::ERR;

const LIMIT: usize = 4;

fn short(text: &str) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut s: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        s.push('…');
    }
    s
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(short(s)),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}

fn argument(log: &mut String, key: &str, value: &Value) {
    if let Some(text) = scalar(value) {
        let muted = ERR.muted;
        let text = if value.is_string() {
            format!("{text:?}")
        } else {
            text
        };
        writeln!(log, "    {muted}{}{muted:#}  {text}", short(key)).unwrap();
    }
}

pub(super) fn start(request: &CallToolRequestParams) -> String {
    let (arrow, title) = (ERR.accent, ERR.title);
    let mut log = format!(
        "{arrow}→{arrow:#} {title}{}{title:#}\n",
        short(&request.name)
    );
    if let Some(args) = &request.arguments {
        if let Some(caps) = args.get("capabilities").and_then(Value::as_array) {
            for cap in caps.iter().take(LIMIT) {
                argument(&mut log, "capability", cap);
            }
            omitted(&mut log, caps.len());
        }
        for key in [
            "id",
            "key",
            "expression",
            "capability",
            "select",
            "count",
            "rate_hz",
            "chart_id",
            "search",
        ] {
            if let Some(v) = args.get(key) {
                argument(&mut log, key, v);
            }
        }
        if let Some(changes) = args.get("changes").and_then(Value::as_array) {
            for change in changes.iter().take(LIMIT) {
                argument(
                    &mut log,
                    change["field"].as_str().unwrap_or("value"),
                    &change["value"],
                );
            }
            omitted(&mut log, changes.len());
        }
    }
    log
}

fn omitted(log: &mut String, count: usize) {
    if count > LIMIT {
        let muted = ERR.muted;
        writeln!(log, "    {muted}… {} more{muted:#}", count - LIMIT).unwrap();
    }
}

fn reply(log: &mut String, key: &str, text: &str) {
    let (arrow, muted) = (ERR.result, ERR.muted);
    writeln!(
        log,
        "  {arrow}←{arrow:#} {muted}{}{muted:#}  {}",
        short(key),
        short(text)
    )
    .unwrap();
}

fn fields(log: &mut String, value: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(text) = scalar(&value[*key]) {
            reply(log, key, &text);
        }
    }
}

fn summary(log: &mut String, data: &Value) {
    if data["awaiting_confirmation"] == true {
        reply(log, "status", "awaiting confirmation");
        return;
    }
    if let Some(views) = data["views"].as_array() {
        for view in views.iter().take(2) {
            fields(log, view, &["target", "source"]);
        }
        if views.len() != 1 {
            reply(log, "views", &views.len().to_string());
        }
    } else if let Some(param) = data.get("parameter") {
        let value = param.get("observed").unwrap_or(&param["active"]);
        if let Some(record) = value["record"].as_object() {
            for (name, field) in record.iter().take(LIMIT) {
                if let Some(text) = scalar(&field["value"]) {
                    reply(log, name, &text);
                }
            }
            omitted(log, record.len());
        } else {
            fields(log, &value["scalar"], &["value"]);
        }
        if let Some(list) = param["parameters"].as_array() {
            reply(log, "parameters", &list.len().to_string());
        }
        fields(log, param, &["outcome", "message"]);
    } else if let Some(readings) = data["readings"].as_array() {
        for read in readings.iter().take(LIMIT) {
            if let Some(mut text) = scalar(&read["value"]) {
                if let Some(unit) = read["unit"].as_str() {
                    text.push(' ');
                    text.push_str(&short(unit));
                }
                reply(log, read["capability"].as_str().unwrap_or("value"), &text);
            } else if let Some(record) = read["value"].as_object() {
                reply(
                    log,
                    read["capability"].as_str().unwrap_or("record"),
                    &format!("{} fields", record.len()),
                );
            }
        }
        omitted(log, readings.len());
    } else {
        fields(
            log,
            data,
            &["target", "device", "chart_id", "total", "outcome", "ended"],
        );
        for key in ["sessions", "events", "signals", "parameters"] {
            if let Some(items) = data[key].as_array() {
                reply(log, key, &items.len().to_string());
            }
        }
    }
}

fn complete(log: &mut String, result: &Result<CallToolResponse, ErrorData>) {
    let before = log.len();
    let message = match result {
        Err(error) => Some(error.message.as_ref()),
        Ok(CallToolResponse::Complete(call)) => {
            let data = call.structured_content.as_ref().unwrap_or(&Value::Null);
            if call.is_error == Some(true) {
                Some(
                    [
                        &data["message"],
                        &data["parameter"]["message"],
                        &data["parameter"]["stopped"],
                        &data["parameter"]["outcome"],
                        &data["code"],
                    ]
                    .into_iter()
                    .find_map(Value::as_str)
                    .unwrap_or("tool failed"),
                )
            } else {
                summary(log, data);
                None
            }
        }
        _ => None,
    };
    if let Some(message) = message {
        let error = ERR.error;
        writeln!(log, "  {error}← error{error:#}  {}", short(message)).unwrap();
    } else if log.len() == before {
        let arrow = ERR.result;
        writeln!(log, "  {arrow}←{arrow:#} ok").unwrap();
    }
    log.push('\n');
}

pub(super) fn finish(mut log: String, result: &Result<CallToolResponse, ErrorData>) {
    complete(&mut log, result);
    let _ = io::stderr().lock().write_all(log.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::CallToolResult;
    use serde_json::json;

    #[test]
    fn a_transcript_is_bounded_and_distinguishes_pending_from_applied() {
        let request = serde_json::from_value(json!({
            "name": "desktop_formula",
            "arguments": {"share_id":"hidden", "key":"x\n\u{001b}[31m", "expression":"x".repeat(500)}
        })).unwrap();
        let mut log = start(&request);
        let result =
            CallToolResult::structured(json!({"awaiting_confirmation":true, "chart_id":4}));
        complete(&mut log, &Ok(result.into()));
        assert!(log.contains("← status  awaiting confirmation"));
        assert!(!log.contains("hidden") && !log.contains("chart_id"));
        assert!(!log.contains('\x1b'));
        assert_eq!(log.lines().count(), 5);
        assert!(log.len() < 220);
    }

    #[test]
    fn tuning_reports_the_readback_and_never_the_proposal_as_a_result() {
        let mut log = String::new();
        let result = CallToolResult::structured(json!({"parameter":{
            "observed":{"record":{"kp":{"value":"1.8"}}},
            "proposed":{"record":{"kp":{"value":"2.0"}}},
            "outcome":"verified"
        }}));
        complete(&mut log, &Ok(result.into()));
        assert_eq!(log, "  ← kp  1.8\n  ← outcome  verified\n\n");
    }
}
