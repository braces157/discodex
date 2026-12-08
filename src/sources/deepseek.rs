use serde_json::Value;

use crate::events::{
    ParsedEvent, ToolActivity, arg_is_true, classify_tool, extract_file_basename,
    extract_reasoning_summary, language_from_file, parse_steps_array, project_name, tool_arguments,
};

// v4 schema: https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/core/session/src/types.ts
pub fn parse_line(line: &str) -> Vec<ParsedEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let data = &value["data"];
    let mut events = Vec::new();

    match value["type"].as_str().unwrap_or("") {
        "session" if value["version"].as_u64() == Some(4) => {
            if let Some(cwd) = value["cwd"].as_str()
                && let Some(project) = project_name(cwd)
            {
                events.push(ParsedEvent::SessionMetadata {
                    project,
                    cwd: cwd.to_string(),
                });
            }
        }
        "working-directory/change" => {
            if let Some(cwd) = data["cwd"].as_str()
                && let Some(project) = project_name(cwd)
            {
                events.push(ParsedEvent::SessionMetadata {
                    project,
                    cwd: cwd.to_string(),
                });
            }
        }
        "turn/start" => {
            if let Some(started_at_ms) = value["time"].as_i64().filter(|time| *time > 0) {
                events.push(ParsedEvent::TaskStarted { started_at_ms });
            }
        }
        "step/start" | "compaction/start" | "llm/retry" | "llm/retry-started" => {
            events.push(ParsedEvent::Thinking { reasoning: None });
        }
        "request/header" => {
            let config = &data["header"]["config"];
            if let Some(agent) = deepseek_model_label(config) {
                events.push(ParsedEvent::AgentDetected { agent });
            }
        }
        "model/selection" => {
            if let Some(agent) = data["model"].as_str().and_then(deepseek_model_id) {
                events.push(ParsedEvent::AgentDetected { agent });
            }
        }
        "subagent/descriptor" => {
            if let Some(agent) = data["agentModel"].as_str().and_then(deepseek_model_id) {
                events.push(ParsedEvent::AgentDetected { agent });
            }
        }
        "subagent/catalog" | "tool-workflow/agent-start" => {
            if let Some(child_id) = data["childId"].as_str().and_then(safe_session_id) {
                events.push(ParsedEvent::SubagentSpawned {
                    conversation_id: child_id,
                    agent: String::new(),
                });
            }
        }
        "assistant/message" => {
            if let Some(reasoning) = extract_assistant_reasoning(data) {
                events.push(ParsedEvent::Thinking {
                    reasoning: Some(reasoning),
                });
            }
        }
        "todo/write" => {
            if let Some(event) = parse_todo_payload(data) {
                events.push(event);
            }
        }
        "approval/asked" => {
            let id = data["id"]
                .as_str()
                .or_else(|| data["callId"].as_str())
                .and_then(safe_session_id);
            match id {
                Some(id) => events.push(ParsedEvent::TrackedToolStarted {
                    call_id: format!("approval:{id}"),
                    activity: ToolActivity {
                        label: "Needs approval".to_string(),
                        file: None,
                        language: None,
                    },
                }),
                None => events.push(ParsedEvent::WaitingForInput {
                    activity: "Needs approval".to_string(),
                }),
            }
        }
        "approval/decided" => {
            if let Some(id) = data["id"]
                .as_str()
                .or_else(|| data["callId"].as_str())
                .and_then(safe_session_id)
            {
                events.push(ParsedEvent::TrackedToolFinished {
                    call_id: format!("approval:{id}"),
                });
            }
        }
        "tool/call" => {
            let name = data["name"].as_str();
            let call_id = data["callId"].as_str();
            if let Some((name, call_id)) = name.zip(call_id) {
                let lower = name.to_ascii_lowercase();
                let arguments = tool_arguments(data);
                if lower == "todo_write" {
                    if let Some(args) = arguments.as_ref()
                        && let Some(event) = parse_todo_payload(args)
                    {
                        events.push(event);
                    }
                    return events;
                }
                let file = arguments.as_ref().and_then(extract_file_basename);
                let language = file
                    .as_deref()
                    .and_then(language_from_file)
                    .map(str::to_string);
                // Only fixed labels and basenames leave the parser. Never use the
                // tool's description, prompt, response, reasoning, or result text.
                events.push(ParsedEvent::TrackedToolStarted {
                    call_id: call_id.to_string(),
                    activity: ToolActivity {
                        label: classify_deepseek_tool(&lower, arguments.as_ref()).to_string(),
                        file,
                        language,
                    },
                });
            }
        }
        "tool/result" => {
            if let Some(call_id) = data["message"]["toolCallId"].as_str() {
                events.push(ParsedEvent::TrackedToolFinished {
                    call_id: call_id.to_string(),
                });
            }
        }
        // A closed turn includes success, cancellation, failure, and blocked input.
        // A restore/fork boundary must not revive inherited work as live activity.
        "turn/end" | "session/end-seed" => {
            events.push(ParsedEvent::Completed);
        }
        _ => {}
    }

    events
}

fn classify_deepseek_tool(lower_name: &str, arguments: Option<&Value>) -> &'static str {
    match lower_name {
        "job_output" => {
            if arguments.is_some_and(|args| arg_is_true(args, "wait")) {
                "Waiting on background job"
            } else {
                "Checking background job"
            }
        }
        "job_kill" => "Stopping background job",
        "job_list" => "Checking background jobs",
        "workflow" => "Waiting on workflow",
        "subagent" => "Running subagent",
        "list_agents" | "send_message" => "Coordinating agents",
        "present" => "Presenting deliverables",
        "skill" => "Loading skill",
        "working_directory" | "load_workspace_dependencies" => "Inspecting workspace",
        "sidebar_open" => "Opening preview",
        "structured_output" => "Formatting output",
        "create_goal" | "update_goal" | "get_goal" => "Planning changes",
        name if name.starts_with("cua_driver_native__") => {
            if name.contains("browser") || name.contains("page") {
                "Automating browser"
            } else {
                "Controlling desktop"
            }
        }
        _ => {
            let command = arguments
                .and_then(|args| args["command"].as_str())
                .unwrap_or("");
            classify_tool(lower_name, command)
        }
    }
}

fn parse_todo_payload(payload: &Value) -> Option<ParsedEvent> {
    let value = payload.get("todos").or_else(|| payload.get("steps"))?;
    if value.as_array().is_some_and(|arr| arr.is_empty()) {
        return Some(ParsedEvent::StepsUpdated { steps: Vec::new() });
    }
    parse_steps_array(value).map(|steps| ParsedEvent::StepsUpdated { steps })
}

fn extract_assistant_reasoning(data: &Value) -> Option<String> {
    let content = data["message"]["content"].as_array()?;
    for part in content.iter().rev() {
        if part["type"].as_str() == Some("reasoning")
            && let Some(text) = part["text"].as_str()
            && let Some(heading) = extract_reasoning_summary(text)
        {
            return Some(heading);
        }
    }
    None
}

fn safe_session_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
    {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn deepseek_model_id(model: &str) -> Option<String> {
    // Model IDs are metadata; reject prose and control characters from malformed logs.
    if model.is_empty()
        || model.len() > 128
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@".contains(&b))
    {
        return None;
    }
    Some(model.to_string())
}

pub(crate) fn deepseek_model_label(config: &Value) -> Option<String> {
    let model = deepseek_model_id(config["model"].as_str()?)?;
    let effort = config["reasoningEffort"].as_str().filter(|effort| {
        !effort.is_empty()
            && effort.len() <= 24
            && effort
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    });
    Some(match effort {
        Some(effort) => format!("{model} ({effort})"),
        None => model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{StepItem, StepStatus};
    use serde_json::json;

    #[test]
    fn parses_todos_from_tool_call_and_todo_write_event() {
        let tool_call = json!({
            "type": "tool/call",
            "data": {
                "callId": "todo-1",
                "name": "todo_write",
                "arguments": json!({
                    "todos": [
                        {"content": "Inspect live logs", "status": "completed"},
                        {"content": "Wire DeepSeek steps", "status": "in_progress"},
                        {"content": "Run cargo test", "status": "pending"}
                    ]
                }).to_string()
            }
        })
        .to_string();
        assert_eq!(
            parse_line(&tool_call),
            vec![ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "Inspect live logs".to_string(),
                        status: StepStatus::Done,
                    },
                    StepItem {
                        title: "Wire DeepSeek steps".to_string(),
                        status: StepStatus::InProgress,
                    },
                    StepItem {
                        title: "Run cargo test".to_string(),
                        status: StepStatus::Pending,
                    },
                ],
            }]
        );

        let todo_event = json!({
            "type": "todo/write",
            "data": {"todos": []}
        })
        .to_string();
        assert_eq!(
            parse_line(&todo_event),
            vec![ParsedEvent::StepsUpdated { steps: Vec::new() }]
        );
    }

    #[test]
    fn parses_approvals_and_ask_user_question() {
        let asked = json!({
            "type": "approval/asked",
            "data": {"id": "apr-1", "toolName": "pwsh", "callId": "c1", "reason": "PRIVATE_REASON"}
        })
        .to_string();
        assert_eq!(
            parse_line(&asked),
            vec![ParsedEvent::TrackedToolStarted {
                call_id: "approval:apr-1".to_string(),
                activity: ToolActivity {
                    label: "Needs approval".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );

        let decided = json!({
            "type": "approval/decided",
            "data": {"id": "apr-1", "outcome": "allowed-once"}
        })
        .to_string();
        assert_eq!(
            parse_line(&decided),
            vec![ParsedEvent::TrackedToolFinished {
                call_id: "approval:apr-1".to_string(),
            }]
        );

        let question = json!({
            "type": "tool/call",
            "data": {"callId": "q1", "name": "ask_user_question", "arguments": "{\"questions\":[]}"}
        })
        .to_string();
        assert_eq!(
            parse_line(&question),
            vec![ParsedEvent::TrackedToolStarted {
                call_id: "q1".to_string(),
                activity: ToolActivity {
                    label: "Waiting for input".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );
    }

    #[test]
    fn classifies_job_waits_workflows_and_native_tools() {
        let wait_job = json!({
            "type": "tool/call",
            "data": {"callId": "j1", "name": "job_output", "arguments": "{\"job_id\":\"1\",\"wait\":true}"}
        })
        .to_string();
        assert_eq!(
            parse_line(&wait_job),
            vec![ParsedEvent::TrackedToolStarted {
                call_id: "j1".to_string(),
                activity: ToolActivity {
                    label: "Waiting on background job".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );

        let poll_job = json!({
            "type": "tool/call",
            "data": {"callId": "j2", "name": "job_output", "arguments": "{\"job_id\":\"1\",\"wait\":false}"}
        })
        .to_string();
        assert_eq!(
            parse_line(&poll_job),
            vec![ParsedEvent::TrackedToolStarted {
                call_id: "j2".to_string(),
                activity: ToolActivity {
                    label: "Checking background job".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );

        for (tool, expected) in [
            ("workflow", "Waiting on workflow"),
            ("job_kill", "Stopping background job"),
            ("job_list", "Checking background jobs"),
            ("subagent", "Running subagent"),
            ("list_agents", "Coordinating agents"),
            ("send_message", "Coordinating agents"),
            ("present", "Presenting deliverables"),
            ("skill", "Loading skill"),
            ("working_directory", "Inspecting workspace"),
            ("load_workspace_dependencies", "Inspecting workspace"),
            ("sidebar_open", "Opening preview"),
            ("structured_output", "Formatting output"),
            ("create_goal", "Planning changes"),
            ("rg", "Searching project"),
            ("cua_driver_native__browser_navigate", "Automating browser"),
            ("cua_driver_native__get_window_state", "Controlling desktop"),
        ] {
            let line = json!({
                "type": "tool/call",
                "data": {"callId": "c", "name": tool, "arguments": "{}"}
            })
            .to_string();
            assert_eq!(
                parse_line(&line),
                vec![ParsedEvent::TrackedToolStarted {
                    call_id: "c".to_string(),
                    activity: ToolActivity {
                        label: expected.to_string(),
                        file: None,
                        language: None,
                    },
                }],
                "tool {tool} should classify as {expected}"
            );
        }
    }

    #[test]
    fn parses_model_selection_subagents_cwd_change_and_opt_in_reasoning_headings() {
        let sel = json!({
            "type": "model/selection",
            "data": {"provider": "magpie", "model": "workbuddy-ai/deepseek-v4.1-flash-sg"}
        })
        .to_string();
        assert_eq!(
            parse_line(&sel),
            vec![ParsedEvent::AgentDetected {
                agent: "workbuddy-ai/deepseek-v4.1-flash-sg".to_string(),
            }]
        );

        let desc = json!({
            "type": "subagent/descriptor",
            "data": {"agentModel": "deepseek-v4-pro", "label": "PRIVATE_SUBAGENT_LABEL"}
        })
        .to_string();
        assert_eq!(
            parse_line(&desc),
            vec![ParsedEvent::AgentDetected {
                agent: "deepseek-v4-pro".to_string(),
            }]
        );

        let cat = json!({
            "type": "subagent/catalog",
            "data": {"childId": "01b77326-0c11-464e-852a-d3125168702e", "label": "PRIVATE_LABEL"}
        })
        .to_string();
        assert_eq!(
            parse_line(&cat),
            vec![ParsedEvent::SubagentSpawned {
                conversation_id: "01b77326-0c11-464e-852a-d3125168702e".to_string(),
                agent: String::new(),
            }]
        );

        let cwd_change = json!({
            "type": "working-directory/change",
            "data": {"cwd": r"C:\Users\me\Documents\PBAVN"}
        })
        .to_string();
        assert_eq!(
            parse_line(&cwd_change),
            vec![ParsedEvent::SessionMetadata {
                project: "PBAVN".to_string(),
                cwd: r"C:\Users\me\Documents\PBAVN".to_string(),
            }]
        );

        let reasoning_heading = json!({
            "type": "assistant/message",
            "data": {
                "message": {
                    "content": [
                        {"type": "reasoning", "text": "**Auditing live session**\nPrivate chain of thought prose."},
                        {"type": "text", "text": "**Ignored assistant heading**"}
                    ]
                }
            }
        })
        .to_string();
        assert_eq!(
            parse_line(&reasoning_heading),
            vec![ParsedEvent::Thinking {
                reasoning: Some("Auditing live session".to_string()),
            }]
        );

        let prose_only = json!({
            "type": "assistant/message",
            "data": {
                "message": {
                    "content": [
                        {"type": "reasoning", "text": "Plain reasoning prose without any heading."}
                    ]
                }
            }
        })
        .to_string();
        assert!(parse_line(&prose_only).is_empty());
    }
}
