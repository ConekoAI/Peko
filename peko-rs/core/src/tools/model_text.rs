//! The text a model reads for results that are mostly text.
//!
//! `Read`, `Grep` and `Bash` return JSON for the ledger, workflows and
//! background tasks. Serialized for the model it would escape every
//! newline, quote and backslash of a file or a command's output, so the
//! model gets the text itself, with a line of facts where they matter.

use serde_json::Value;

/// `result` of the built-in `tool` as the model reads it, or `None` when it
/// is not that tool's plain text: a background receipt, media, base64, or
/// another tool's result stays JSON.
pub(crate) fn model_text(tool: &str, result: &Value) -> Option<String> {
    if result.get("task_id").is_some() || result.get("_async_status").is_some() {
        return None;
    }
    match tool {
        "Read" => read(result),
        "Grep" => grep(result),
        "Bash" => bash(result),
        _ => None,
    }
}

fn read(result: &Value) -> Option<String> {
    if result.get("media").is_some() || result["encoding"] == "base64" {
        return None;
    }
    let content = result["content"].as_str()?;
    let total = result["total_lines"].as_u64()?;
    let (start, end) = (result["start_line"].as_u64()?, result["end_line"].as_u64()?);
    let mut facts = Vec::new();
    if let Some(next) = result["next_offset"].as_u64() {
        facts.push(format!(
            "lines {start}-{end} of {total}; next_offset: {next}"
        ));
    }
    if let Some(note) = result["note"].as_str() {
        facts.push(note.to_string());
    }
    if facts.is_empty() {
        return Some(content.to_string());
    }
    Some(with_line(content, &format!("[{}]", facts.join("; "))))
}

fn grep(result: &Value) -> Option<String> {
    let output = result["output"].as_str()?;
    let searched = result["files_searched"].as_u64()?;
    let matched = result["files_with_matches"].as_u64()?;
    let note = if let Some(note) = result["note"].as_str() {
        format!("[truncated: {searched} files searched so far, {matched} with matches; {note}]")
    } else if output.is_empty() {
        format!("[no matches; {searched} files searched]")
    } else {
        return Some(output.to_string());
    };
    Some(with_line(output, &note))
}

/// A failing exit code comes first, ahead of anything the command prints.
fn bash(result: &Value) -> Option<String> {
    let (stdout, stderr) = (result["stdout"].as_str()?, result["stderr"].as_str()?);
    let code = result["exit_code"].as_i64()?;
    let mut text = String::new();
    if code != 0 {
        text = format!("exit code {code}\n");
    }
    text.push_str(stdout);
    if !stderr.is_empty() {
        text = with_line(&text, "[stderr]\n") + stderr;
    }
    if stdout.is_empty() && stderr.is_empty() {
        text.push_str("[no output]");
    }
    Some(text)
}

/// `text` with `line` on a line of its own after it.
fn with_line(text: &str, line: &str) -> String {
    let gap = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{text}{gap}{line}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_read_is_the_numbered_lines_and_says_when_more_remain() {
        let page = |content: &str, facts: Value| {
            let mut result = json!({"content": content, "encoding": "utf8", "start_line": 1,
                                    "end_line": 2, "total_lines": 2, "truncated": false});
            for (name, value) in facts.as_object().unwrap() {
                result[name] = value.clone();
            }
            model_text("Read", &result).unwrap()
        };
        assert_eq!(page("1\ta \"b\"\n2\tc", json!({})), "1\ta \"b\"\n2\tc");
        assert_eq!(
            page("1\ta\n2\tc", json!({"total_lines": 9, "next_offset": 3})),
            "1\ta\n2\tc\n[lines 1-2 of 9; next_offset: 3]"
        );
        assert_eq!(
            page("", json!({"note": "the file is empty"})),
            "[the file is empty]"
        );
        assert_eq!(
            page(
                "1\ta",
                json!({"end_line": 1, "next_offset": 2, "note": "odd bytes"})
            ),
            "1\ta\n[lines 1-1 of 2; next_offset: 2; odd bytes]"
        );
    }

    #[test]
    fn a_grep_is_its_lines_and_says_when_it_stopped_or_found_nothing() {
        let found = |output: &str, truncated: bool| {
            let mut result = json!({"output": output, "files_searched": 7,
                                    "files_with_matches": u64::from(!output.is_empty()),
                                    "truncated": truncated});
            if truncated {
                result["note"] = "narrow the search".into();
            }
            model_text("Grep", &result).unwrap()
        };
        assert_eq!(found("a.md:1:x\n", false), "a.md:1:x\n");
        assert_eq!(found("", false), "[no matches; 7 files searched]");
        assert_eq!(
            found("a.md:1:x\n", true),
            "a.md:1:x\n[truncated: 7 files searched so far, 1 with matches; narrow the search]"
        );
    }

    #[test]
    fn a_command_is_its_streams_after_a_failing_exit_code() {
        let ran = |code: i64, stdout: &str, stderr: &str| {
            model_text(
                "Bash",
                &json!({"exit_code": code, "stdout": stdout, "stderr": stderr}),
            )
            .unwrap()
        };
        assert_eq!(ran(0, "{\"a\":1}\n", ""), "{\"a\":1}\n");
        assert_eq!(ran(0, "", ""), "[no output]");
        assert_eq!(ran(3, "", ""), "exit code 3\n[no output]");
        assert_eq!(ran(2, "out", "bad\n"), "exit code 2\nout\n[stderr]\nbad\n");
    }

    #[test]
    fn receipts_media_and_base64_stay_json() {
        for (tool, result) in [
            ("Bash", json!({"task_id": "t", "status": "running"})),
            (
                "Read",
                json!({"_async_status": "queued", "task_id": "t", "content": "x"}),
            ),
            (
                "Read",
                json!({"content": "image file", "media": {"kind": "image"}}),
            ),
            ("Read", json!({"content": "AAEC", "encoding": "base64"})),
            ("Glob", json!({"output": "x"})),
        ] {
            assert_eq!(model_text(tool, &result), None, "{result}");
        }
    }
}
