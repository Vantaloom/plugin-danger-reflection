use serde::Deserialize;

use crate::prompt::{clamp_runes, REASON_RUNES, VERDICT_TOOL_NAME};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Undecided,
    Confirm,
    Cancel,
}

pub const PROBLEM_EMPTY: &str = "回复是空的";
pub const PROBLEM_NO_TAG: &str = "回复里没有 <DangerDecision> 标签";
pub const PROBLEM_CONTRADICTS: &str = "回复里出现了互相矛盾的多个 <DangerDecision> 标签";
pub const PROBLEM_INVALID_TAG: &str = "<DangerDecision> 标签里不是合法的裁决（action 只能是 confirm 或 cancel）";
pub const PROBLEM_CALLED_A_TOOL: &str = "你调用了工具，而这一次调用里工具不会被执行";

#[derive(Deserialize, Default)]
struct Decision {
    #[serde(default)]
    action: String,
    #[serde(default)]
    reflection: String,
    #[serde(default)]
    reason: String,
}

#[derive(Clone, Debug)]
pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

fn parse_decision_json(raw: &str) -> Option<(Verdict, String)> {
    let d: Decision = serde_json::from_str(raw.trim()).ok()?;
    let v = match d.action.trim().to_ascii_lowercase().as_str() {
        "confirm" => Verdict::Confirm,
        "cancel" => Verdict::Cancel,
        _ => return None,
    };
    let mut reason = d.reflection.trim().to_string();
    if v == Verdict::Cancel || reason.is_empty() {
        let alt = d.reason.trim();
        if !alt.is_empty() {
            reason = alt.to_string();
        }
    }
    Some((v, reason))
}

/// Case-insensitive extraction of `<DangerDecision>...</DangerDecision>` tag bodies.
fn find_decision_tags(text: &str) -> Vec<&str> {
    let lower = text.to_ascii_lowercase();
    let open = "<dangerdecision>";
    let close = "</dangerdecision>";
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel_start) = lower[pos..].find(open) {
        let start = pos + rel_start + open.len();
        if let Some(rel_end) = lower[start..].find(close) {
            let end = start + rel_end;
            out.push(text[start..end].trim());
            pos = end + close.len();
        } else {
            break;
        }
    }
    out
}

pub fn parse_decision(text: &str) -> (Verdict, String, &'static str) {
    if text.trim().is_empty() {
        return (Verdict::Undecided, String::new(), PROBLEM_EMPTY);
    }
    let matches = find_decision_tags(text);
    if matches.is_empty() {
        return (Verdict::Undecided, String::new(), PROBLEM_NO_TAG);
    }
    let mut valid = 0usize;
    let mut verdict = Verdict::Undecided;
    let mut reason = String::new();
    for m in matches {
        if let Some((current, r)) = parse_decision_json(m) {
            if valid > 0 && current != verdict {
                return (Verdict::Undecided, String::new(), PROBLEM_CONTRADICTS);
            }
            valid += 1;
            verdict = current;
            reason = r;
        }
    }
    if valid == 0 {
        return (Verdict::Undecided, String::new(), PROBLEM_INVALID_TAG);
    }
    (verdict, clamp_runes(&reason, REASON_RUNES), "")
}

/// Recover a written-out `danger_decision` JSON object from text when a model printed a tool call instead of invoking it.
fn recover_text_verdict_tool(text: &str) -> Option<(Verdict, String)> {
    let idx = text.find(VERDICT_TOOL_NAME)?;
    let tail = &text[idx + VERDICT_TOOL_NAME.len()..];
    let bytes = tail.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'{' {
            let mut depth = 0i32;
            let mut in_str = false;
            let mut esc = false;
            for (j, &c) in bytes[i..].iter().enumerate() {
                if in_str {
                    if esc {
                        esc = false;
                    } else if c == b'\\' {
                        esc = true;
                    } else if c == b'"' {
                        in_str = false;
                    }
                    continue;
                }
                match c {
                    b'"' => in_str = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            let candidate = &tail[i..=i + j];
                            if let Some(parsed) = parse_decision_json(candidate) {
                                return Some(parsed);
                            }
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(candidate) {
                                for key in ["arguments", "input", "parameters", "args"] {
                                    if let Some(sub) = v.get(key) {
                                        let raw = match sub {
                                            serde_json::Value::String(s) => s.clone(),
                                            other => other.to_string(),
                                        };
                                        if let Some(parsed) = parse_decision_json(&raw) {
                                            return Some(parsed);
                                        }
                                    }
                                }
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

pub fn parse_answer(text: &str, calls: &[ToolCall]) -> (Verdict, String, &'static str) {
    let (verdict, reason, problem) = parse_decision(text);
    if problem.is_empty() {
        return (verdict, reason, "");
    }
    for c in calls {
        if c.name == VERDICT_TOOL_NAME {
            if let Some((v, r)) = parse_decision_json(&c.arguments) {
                return (v, clamp_runes(&r, REASON_RUNES), "");
            }
        }
    }
    if problem == PROBLEM_NO_TAG && text.contains(VERDICT_TOOL_NAME) {
        if let Some((v, r)) = recover_text_verdict_tool(text) {
            return (v, clamp_runes(&r, REASON_RUNES), "");
        }
    }
    if !calls.is_empty() {
        return (Verdict::Undecided, String::new(), PROBLEM_CALLED_A_TOOL);
    }
    (Verdict::Undecided, String::new(), problem)
}
