use std::path::Path;

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::Provider;

pub const MAX_CAPTURED_STEPS: usize = 20;
const MAX_STEP_TITLE_BYTES: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Done,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepItem {
    pub title: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSummary {
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

impl StepSummary {
    pub fn from_steps(steps: &[StepItem]) -> Option<Self> {
        if steps.is_empty() {
            return None;
        }
        let done = steps
            .iter()
            .filter(|step| step.status == StepStatus::Done)
            .count();
        let current = steps
            .iter()
            .find(|step| step.status == StepStatus::InProgress)
            .map(|step| step.title.clone());
        Some(Self {
            done,
            total: steps.len(),
            current,
        })
    }

    pub fn count_label(&self) -> String {
        if self.total == 1 {
            format!("{}/1 step", self.done)
        } else {
            format!("{}/{} steps", self.done, self.total)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    pub label: String,
    pub file: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedEvent {
    SessionMetadata {
        project: String,
        cwd: String,
    },
    TaskStarted {
        started_at_ms: i64,
    },
    Thinking {
        reasoning: Option<String>,
    },
    WaitingForInput {
        activity: String,
    },
    Waiting {
        activity: String,
        started_at_ms: Option<i64>,
    },
    WaitEnded,
    DaemonToolStarted,
    BackgroundTaskStarted {
        task_id: String,
        activity: String,
    },
    BackgroundTaskFinished {
        task_id: String,
    },
    BackgroundTasksCleared,
    ToolStarted {
        activity: ToolActivity,
    },
    ToolFinished,
    TrackedToolStarted {
        call_id: String,
        activity: ToolActivity,
    },
    TrackedToolFinished {
        call_id: String,
    },
    StepsUpdated {
        steps: Vec<StepItem>,
    },
    StepCreated {
        title: String,
    },
    StepStatusChanged {
        task_id: String,
        title: Option<String>,
        status: Option<StepStatus>,
        deleted: bool,
    },
    StepAdvance,
    TerminalCandidate,
    Completed,
    AgentDetected {
        agent: String,
    },
    SubagentSpawned {
        conversation_id: String,
        agent: String,
    },
}

pub fn parse_line_for(provider: Provider, line: &str) -> Vec<ParsedEvent> {
    match provider {
        Provider::Codex => parse_line(line).into_iter().collect(),
        Provider::ClaudeCode => parse_claude_line(line),
        Provider::DeepSeekHarness => crate::sources::deepseek::parse_line(line),
        Provider::Antigravity => parse_antigravity_line(line),
        _ => Vec::new(),
    }
}

pub fn parse_line(line: &str) -> Option<ParsedEvent> {
    let value: Value = serde_json::from_str(line).ok()?;
    let top_type = value.get("type")?.as_str()?;
    let payload = value.get("payload").unwrap_or(&Value::Null);
    let payload_type = payload.get("type").and_then(Value::as_str).unwrap_or("");

    match (top_type, payload_type) {
        ("session_meta", _) => {
            let cwd = payload.get("cwd")?.as_str()?;
            let project = project_name(cwd)?;
            Some(ParsedEvent::SessionMetadata {
                project,
                cwd: cwd.to_string(),
            })
        }
        ("turn_context", _) => {
            let model = payload.get("model").and_then(Value::as_str);
            let mode = payload
                .get("collaboration_mode")
                .and_then(|cm| cm.get("mode"))
                .and_then(Value::as_str);
            let agent = match (model, mode) {
                (Some(m), Some("plan")) => Some(format!("Planner ({m})")),
                (Some(m), _) => Some(m.to_string()),
                (None, Some("plan")) => Some("Planner".to_string()),
                _ => None,
            };
            agent.map(|agent| ParsedEvent::AgentDetected { agent })
        }
        ("event_msg", "task_started") => {
            let started_at_ms = payload
                .get("started_at")
                .and_then(timestamp_ms)
                .or_else(|| value.get("timestamp").and_then(timestamp_ms))
                .unwrap_or_else(current_time_ms);
            Some(ParsedEvent::TaskStarted { started_at_ms })
        }
        ("event_msg", "task_complete" | "task_completed" | "task_cancelled" | "task_failed") => {
            Some(ParsedEvent::Completed)
        }
        ("event_msg", "plan_update") => payload
            .get("plan")
            .or_else(|| payload.get("steps"))
            .and_then(parse_steps_array)
            .map(|steps| ParsedEvent::StepsUpdated { steps }),
        ("response_item", "reasoning") => {
            let reasoning = payload
                .get("summary")
                .and_then(extract_reasoning_from_summary_value)
                .or_else(|| {
                    payload
                        .get("content")
                        .and_then(extract_reasoning_from_value)
                });
            Some(ParsedEvent::Thinking { reasoning })
        }
        ("response_item", "function_call" | "custom_tool_call") => {
            let name = payload.get("name").and_then(Value::as_str).unwrap_or("");
            if name.eq_ignore_ascii_case("update_plan")
                && let Some(args) = tool_arguments(payload)
                && let Some(steps) = args
                    .get("plan")
                    .or_else(|| args.get("steps"))
                    .and_then(parse_steps_array)
            {
                return Some(ParsedEvent::StepsUpdated { steps });
            }
            Some(ParsedEvent::ToolStarted {
                activity: tool_activity(payload),
            })
        }
        ("response_item", "function_call_output" | "custom_tool_call_output") => {
            Some(ParsedEvent::ToolFinished)
        }
        ("response_item", "message") => {
            if payload.get("role").and_then(Value::as_str) == Some("assistant") {
                match payload.get("phase").and_then(Value::as_str) {
                    Some("final_answer" | "final") => Some(ParsedEvent::TerminalCandidate),
                    _ => Some(ParsedEvent::Thinking { reasoning: None }),
                }
            } else {
                Some(ParsedEvent::Thinking { reasoning: None })
            }
        }
        _ => None,
    }
}

fn parse_claude_line(line: &str) -> Vec<ParsedEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    if value
        .get("isSidechain")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Vec::new();
    }
    let Some(top_type) = value.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    let mut events = Vec::new();
    if let Some(cwd) = value.get("cwd").and_then(Value::as_str)
        && let Some(project) = project_name(cwd)
    {
        events.push(ParsedEvent::SessionMetadata {
            project,
            cwd: cwd.to_string(),
        });
    }

    let message = value.get("message").unwrap_or(&Value::Null);
    let content = message.get("content").and_then(Value::as_array);
    match top_type {
        "user" => {
            if content.is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.get("type").and_then(Value::as_str) == Some("tool_result"))
            }) {
                events.push(ParsedEvent::ToolFinished);
            } else {
                let started_at_ms = value
                    .get("timestamp")
                    .and_then(timestamp_ms)
                    .unwrap_or_else(current_time_ms);
                events.push(ParsedEvent::TaskStarted { started_at_ms });
            }
        }
        "assistant" => {
            if let Some(model) = message.get("model").and_then(Value::as_str)
                && let Some(agent) = clean_claude_model(model)
            {
                events.push(ParsedEvent::AgentDetected { agent });
            }

            let tool_uses: Vec<&Value> = content
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item.get("type").and_then(Value::as_str) == Some("tool_use"))
                        .collect()
                })
                .unwrap_or_default();
            let thinking = content.and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("type").and_then(Value::as_str) == Some("thinking"))
                    .and_then(|item| item.get("thinking").and_then(Value::as_str))
            });
            let reasoning = thinking.and_then(extract_reasoning_summary);

            let mut step_events = Vec::new();
            let mut wrap_up_event: Option<ParsedEvent> = None;
            let mut primary_tool: Option<&Value> = None;
            for item in &tool_uses {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                let input = item.get("input");
                let parsed_steps = parse_claude_step_tool(name, input);
                if !parsed_steps.is_empty() {
                    step_events.extend(parsed_steps);
                } else if let Some(wrap_up) = parse_claude_wrap_up_tool(name, input) {
                    wrap_up_event = Some(wrap_up);
                } else if primary_tool.is_none() {
                    primary_tool = Some(*item);
                }
            }
            events.extend(step_events);

            if let Some(tool) = primary_tool {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = tool.get("input").cloned();
                if let Some(agent) = extract_claude_subagent(name, arguments.as_ref()) {
                    events.push(ParsedEvent::AgentDetected { agent });
                }
                events.push(ParsedEvent::ToolStarted {
                    activity: tool_activity_from_parts(name, arguments),
                });
            } else if let Some(wrap_up) = wrap_up_event {
                events.push(wrap_up);
            } else if !tool_uses.is_empty() {
                // Step-only turn already emitted step events above.
            } else if content.is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.get("type").and_then(Value::as_str) == Some("text"))
            }) {
                events.push(ParsedEvent::TerminalCandidate);
            } else {
                events.push(ParsedEvent::Thinking { reasoning });
            }
        }
        "system" | "progress" => events.push(ParsedEvent::Thinking { reasoning: None }),
        "result" => events.push(ParsedEvent::Completed),
        _ => {}
    }

    events
}

/// Extracts the workspace/project root path from an Antigravity transcript JSON line,
/// reusing the same metadata rules as live presence detection.
pub(crate) fn extract_antigravity_cwd_from_value(value: &Value) -> Option<String> {
    match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "PLANNER_RESPONSE" => {
            let tool_calls = value.get("tool_calls").and_then(Value::as_array)?;
            // Prefer explicit `Cwd`/`cwd` across all tool calls before falling back to
            // inferring a project root from file arguments (e.g. a scratch file read).
            for tool in tool_calls {
                let arguments = tool_arguments(tool);
                if let Some(obj) = arguments.as_ref() {
                    for key in ["Cwd", "cwd"] {
                        if let Some(cwd_str) = obj.get(key).and_then(clean_arg_str)
                            && is_absolute_like(&cwd_str)
                            && !is_internal_path(&cwd_str)
                            && project_name(&cwd_str).is_some()
                        {
                            return Some(cwd_str);
                        }
                    }
                }
            }
            for tool in tool_calls {
                let arguments = tool_arguments(tool);
                if let Some(ParsedEvent::SessionMetadata { cwd, .. }) =
                    extract_antigravity_metadata(arguments.as_ref())
                {
                    return Some(cwd);
                }
            }
            None
        }
        "GENERIC" => {
            let content = value.get("content").and_then(Value::as_str)?;
            if let Some(ParsedEvent::SessionMetadata { cwd, .. }) =
                extract_metadata_from_workspace_uris(content)
            {
                return Some(cwd);
            }
            None
        }
        _ => None,
    }
}

fn parse_antigravity_line(line: &str) -> Vec<ParsedEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let Some(top_type) = value.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    let mut events = Vec::new();

    match top_type {
        "USER_INPUT" => {
            let started_at_ms = value
                .get("created_at")
                .and_then(timestamp_ms)
                .unwrap_or_else(current_time_ms);
            events.push(ParsedEvent::TaskStarted { started_at_ms });

            let content = value.get("content").and_then(Value::as_str).unwrap_or("");
            if let Some(agent) = extract_antigravity_agent_from_content(content) {
                events.push(ParsedEvent::AgentDetected { agent });
            }
        }
        "PLANNER_RESPONSE" => {
            if value.get("status").and_then(Value::as_str) == Some("CANCELED") {
                events.push(ParsedEvent::Completed);
                return events;
            }
            let thinking = value.get("thinking").and_then(Value::as_str);
            let reasoning = thinking.and_then(extract_reasoning_summary);

            let tool_calls = value.get("tool_calls").and_then(Value::as_array);
            if let Some(tool_calls) = tool_calls
                && !tool_calls.is_empty()
            {
                if let Some(r) = reasoning {
                    events.push(ParsedEvent::Thinking { reasoning: Some(r) });
                }

                for tool in tool_calls {
                    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                    let lower_name = name.to_ascii_lowercase();
                    let arguments = tool_arguments(tool);

                    if lower_name == "update_steps"
                        && let Some(steps) = arguments
                            .as_ref()
                            .and_then(|args| args.get("steps"))
                            .and_then(parse_steps_array)
                    {
                        events.push(ParsedEvent::StepsUpdated { steps });
                        continue;
                    }

                    if lower_name == "notify_user"
                        && arguments
                            .as_ref()
                            .is_some_and(|args| arg_is_true(args, "BlockedOnUser"))
                    {
                        events.push(ParsedEvent::WaitingForInput {
                            activity: "Waiting for input".to_string(),
                        });
                        continue;
                    }

                    if matches!(lower_name.as_str(), "run_command" | "schedule")
                        && arguments
                            .as_ref()
                            .is_some_and(|args| arg_is_true(args, "IsDaemon"))
                    {
                        events.push(ParsedEvent::DaemonToolStarted);
                    }

                    if let Some(metadata) = extract_antigravity_metadata(arguments.as_ref())
                        && !events.contains(&metadata)
                    {
                        events.push(metadata);
                    }

                    if let Some(agent) = extract_antigravity_agent(name, arguments.as_ref()) {
                        events.push(ParsedEvent::AgentDetected { agent });
                    }

                    events.push(ParsedEvent::ToolStarted {
                        activity: tool_activity_from_parts(name, arguments),
                    });
                }
            } else {
                let content = value.get("content").and_then(Value::as_str);
                if content.is_some_and(|c| !c.trim().is_empty()) {
                    events.push(ParsedEvent::TerminalCandidate);
                } else if reasoning.is_some() || thinking.is_some_and(|t| !t.trim().is_empty()) {
                    events.push(ParsedEvent::Thinking { reasoning });
                } else if value.get("status").and_then(Value::as_str) == Some("DONE") {
                    events.push(ParsedEvent::TerminalCandidate);
                }
            }
        }
        "GENERIC" => {
            let status = value.get("status").and_then(Value::as_str).unwrap_or("");
            let content = value.get("content").and_then(Value::as_str).unwrap_or("");
            let created_at_ms = value.get("created_at").and_then(timestamp_ms);

            if status == "RUNNING" {
                if let Some(task_id) = extract_background_task_id(content) {
                    let activity = if content.contains("Task Description: Timer:")
                        || content.contains("Task Description: Cron:")
                    {
                        "Waiting on timer"
                    } else {
                        "Waiting on background task"
                    };
                    events.push(ParsedEvent::BackgroundTaskStarted {
                        task_id,
                        activity: activity.to_string(),
                    });
                }
            } else if status == "DONE" {
                if content.contains("Waiting for a message that calls on you") {
                    events.push(ParsedEvent::Waiting {
                        activity: "Waiting on swarm".to_string(),
                        started_at_ms: created_at_ms,
                    });
                } else {
                    events.push(ParsedEvent::ToolFinished);
                }
                for task_id in extract_confirmed_stopped_task_ids(content) {
                    events.push(ParsedEvent::BackgroundTaskFinished { task_id });
                }
            } else if status == "ERROR" {
                events.push(ParsedEvent::ToolFinished);
            }

            if !content.is_empty() {
                let is_subagent_creation = content.contains("Created the following subagent");
                for conv_id in extract_conversation_ids_from_generic(content) {
                    if is_subagent_creation {
                        events.push(ParsedEvent::BackgroundTaskStarted {
                            task_id: conv_id.clone(),
                            activity: "Waiting on subagent".to_string(),
                        });
                    }
                    events.push(ParsedEvent::SubagentSpawned {
                        conversation_id: conv_id,
                        agent: String::new(),
                    });
                }
                if let Some(metadata) = extract_metadata_from_workspace_uris(content)
                    && !events.contains(&metadata)
                {
                    events.push(metadata);
                }
            }
        }
        "SYSTEM_MESSAGE" => {
            let content = value.get("content").and_then(Value::as_str).unwrap_or("");
            parse_antigravity_system_message(content, &mut events);
        }
        _ => {}
    }

    events
}

pub(crate) fn arg_is_true(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().trim_matches('"').eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn extract_confirmed_stopped_task_ids(content: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Task \"") else {
            continue;
        };
        let Some((id, tail)) = rest.split_once('"') else {
            continue;
        };
        let tail_lower = tail.trim().to_ascii_lowercase();
        if !id.is_empty()
            && id.len() <= 128
            && (tail_lower.starts_with("cancelled")
                || tail_lower.starts_with("canceled")
                || tail_lower.starts_with("killed")
                || tail_lower.starts_with("stopped"))
            && !ids.iter().any(|existing| existing == id)
        {
            ids.push(id.to_string());
        }
    }
    ids
}

fn extract_background_task_id(content: &str) -> Option<String> {
    const MARKER: &str = "running as a background task with task id:";
    let lower = content.to_ascii_lowercase();
    let start = lower.find(MARKER)? + MARKER.len();
    let rest = content.get(start..)?.trim_start();
    let token = rest
        .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .next()
        .filter(|s| !s.is_empty() && s.len() <= 128)?;
    Some(token.to_string())
}

fn parse_antigravity_system_message(content: &str, events: &mut Vec<ParsedEvent>) {
    if content.contains("All your subagents and background tasks have been stopped") {
        events.push(ParsedEvent::BackgroundTasksCleared);
        return;
    }

    let mut woke = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("[Message]") {
            continue;
        }
        let Some(sender_pos) = trimmed.find("sender=") else {
            continue;
        };
        let after_sender = &trimmed[sender_pos + "sender=".len()..];
        let sender = after_sender.split_whitespace().next().unwrap_or("").trim();
        if sender.is_empty() || sender.eq_ignore_ascii_case("system") {
            continue;
        }
        let msg_body = trimmed
            .find("content=")
            .map(|idx| &trimmed[idx + "content=".len()..])
            .unwrap_or("");
        if sender.contains("/task-") {
            let recurring_tick = msg_body.contains("(iteration ")
                && !msg_body.contains("finished with result:")
                && !msg_body.contains("stopped")
                && !msg_body.contains("cancelled");
            if !recurring_tick {
                events.push(ParsedEvent::BackgroundTaskFinished {
                    task_id: sender.to_string(),
                });
            }
            woke = true;
        } else {
            events.push(ParsedEvent::BackgroundTaskFinished {
                task_id: sender.to_string(),
            });
            woke = true;
        }
    }

    if woke {
        events.push(ParsedEvent::Thinking { reasoning: None });
    }
}

fn is_internal_path(path_str: &str) -> bool {
    path_str.split(['/', '\\']).any(|component| {
        matches!(
            component.to_ascii_lowercase().as_str(),
            ".gemini"
                | ".codex"
                | ".claude"
                | ".cargo"
                | ".rustup"
                | "node_modules"
                | "site-packages"
                | ".nuget"
        )
    })
}

fn is_absolute_like(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

pub(crate) fn detect_project_root(path_str: &str) -> Option<(String, String)> {
    detect_project_root_with_hint(path_str, false)
}

fn detect_project_root_with_hint(path_str: &str, is_dir_hint: bool) -> Option<(String, String)> {
    if is_internal_path(path_str) {
        return None;
    }
    let path = Path::new(path_str);
    let start_dir = if is_dir_hint || path.is_dir() {
        path
    } else if path.is_file() || path.extension().is_some() {
        path.parent()?
    } else {
        path
    };

    let mut current = Some(start_dir);
    let mut best_root = None;
    let mut src_parent = None;
    while let Some(dir) = current {
        if dir.join(".git").exists()
            || dir.join("Cargo.toml").exists()
            || dir.join("package.json").exists()
            || dir.join("go.mod").exists()
            || dir.join("pyproject.toml").exists()
        {
            best_root = Some(dir);
            break;
        }
        if src_parent.is_none()
            && let Some(name) = dir.file_name().and_then(|n| n.to_str())
            && matches!(
                name,
                "src" | "lib" | "tests" | "test" | "bin" | "dist" | "build" | "pkg" | "target"
            )
            && let Some(parent) = dir.parent()
        {
            src_parent = Some(parent);
        }
        current = dir.parent();
    }

    let root = best_root.or(src_parent).unwrap_or(start_dir);
    let cwd = root.to_string_lossy().to_string();
    let project = project_name(&cwd)?;
    Some((project, cwd))
}

fn extract_antigravity_metadata(arguments: Option<&Value>) -> Option<ParsedEvent> {
    let obj = arguments?;

    for key in ["Cwd", "cwd"] {
        if let Some(cwd_str) = obj.get(key).and_then(clean_arg_str)
            && is_absolute_like(&cwd_str)
            && !is_internal_path(&cwd_str)
            && let Some(project) = project_name(&cwd_str)
        {
            return Some(ParsedEvent::SessionMetadata {
                project,
                cwd: cwd_str,
            });
        }
    }

    let path_keys = [
        "Path",
        "AbsolutePath",
        "TargetFile",
        "SearchPath",
        "DirectoryPath",
        "SearchDirectory",
        "ScriptPath",
        "path",
        "file_path",
        "filepath",
    ];
    for key in path_keys {
        if let Some(path_str) = obj.get(key).and_then(clean_arg_str)
            && is_absolute_like(&path_str)
            && let Some((project, cwd)) = detect_project_root(&path_str)
        {
            return Some(ParsedEvent::SessionMetadata { project, cwd });
        }
    }

    None
}

fn clean_arg_str(val: &Value) -> Option<String> {
    let s = val.as_str()?;
    let trimmed = s.trim();
    if trimmed.starts_with('"')
        && trimmed.ends_with('"')
        && trimmed.len() >= 2
        && let Ok(unquoted) = serde_json::from_str::<String>(trimmed)
        && !unquoted.is_empty()
    {
        return Some(unquoted);
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

fn tool_activity(payload: &Value) -> ToolActivity {
    let name = payload.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = tool_arguments(payload);
    tool_activity_from_parts(name, arguments)
}

pub(crate) fn tool_activity_from_parts(name: &str, arguments: Option<Value>) -> ToolActivity {
    let lower_name = name.to_ascii_lowercase();
    let command = arguments
        .as_ref()
        .and_then(|value| {
            value
                .get("cmd")
                .or_else(|| value.get("command"))
                .or_else(|| value.get("CommandLine"))
        })
        .and_then(clean_arg_str)
        .unwrap_or_default();

    let agent_detected = arguments
        .as_ref()
        .and_then(|args| extract_antigravity_agent(&lower_name, Some(args)))
        .or_else(|| {
            arguments
                .as_ref()
                .and_then(|args| extract_claude_subagent(&lower_name, Some(args)))
        });

    let label = if let Some(agent) = agent_detected {
        format!("Running {agent}")
    } else {
        classify_tool(&lower_name, &command).to_string()
    };

    let file = arguments.as_ref().and_then(extract_file_basename);
    let language = file
        .as_deref()
        .and_then(language_from_file)
        .map(str::to_string);

    ToolActivity {
        label,
        file,
        language,
    }
}

pub(crate) fn tool_arguments(payload: &Value) -> Option<Value> {
    let raw = payload
        .get("arguments")
        .or_else(|| payload.get("input"))
        .or_else(|| payload.get("args"))?;
    match raw {
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Object(_) => Some(raw.clone()),
        _ => None,
    }
}

pub(crate) fn classify_tool(name: &str, command: &str) -> &'static str {
    let command = command.to_ascii_lowercase();

    if name.contains("apply_patch")
        || name == "patch"
        || name == "edit"
        || name == "write"
        || name.contains("multiedit")
    {
        return "Editing files";
    }
    if name.contains("view_image") || name.contains("image") {
        return "Inspecting image";
    }
    if name.contains("preview_screenshot") {
        return "Capturing preview";
    }
    if name.contains("preview_") {
        return "Testing live preview";
    }
    if name.contains("browser") || name.contains("web") || name.contains("search") {
        return "Browsing documentation";
    }
    if name == "grep" || name == "glob" || name == "rg" || name.contains("find") {
        return "Searching project";
    }
    if name.contains("read")
        || name.contains("open")
        || name.contains("view")
        || name.contains("list")
    {
        return "Reading project files";
    }
    if name == "swarm_wait" {
        return "Waiting on swarm";
    }
    if name == "task"
        || name.contains("agent")
        || name.contains("manage_task")
        || name.contains("schedule")
    {
        return "Running coding agent";
    }
    if name.contains("request_user_input")
        || name.contains("ask")
        || name == "exitplanmode"
        || name == "exit_plan_mode"
        || name == "question"
    {
        return "Waiting for input";
    }
    if name.contains("todo") || name.contains("plan") || name.contains("update_steps") {
        return "Planning changes";
    }

    if name.contains("exec")
        || name == "pwsh"
        || name == "bash"
        || name.contains("shell")
        || name.contains("command")
        || !command.is_empty()
    {
        if command.contains("cargo test") {
            return "Running Rust tests";
        }
        if command.contains("cargo build") {
            return "Building Rust project";
        }
        if command.contains("cargo check") {
            return "Checking Rust project";
        }
        if command.contains("cargo clippy") {
            return "Running Clippy";
        }
        if command.contains("cargo fmt") {
            return "Formatting Rust code";
        }
        if command.contains("npm test")
            || command.contains("pnpm test")
            || command.contains("yarn test")
            || command.contains("vitest")
            || command.contains("jest")
        {
            return "Running JavaScript tests";
        }
        if command.contains("npm run build")
            || command.contains("pnpm build")
            || command.contains("yarn build")
        {
            return "Building web app";
        }
        if command.contains("dotnet test") {
            return "Running .NET tests";
        }
        if command.contains("dotnet build") {
            return "Building .NET project";
        }
        if command.contains("mvn test") || command.contains("gradle test") {
            return "Running Java tests";
        }
        if command.contains("mvn ") || command.contains("gradle ") {
            return "Building Java project";
        }
        if command.contains("git diff")
            || command.contains("git status")
            || command.contains("git log")
        {
            return "Reviewing repository";
        }
        if command.contains("rg ") || command.contains("ripgrep") {
            return "Searching project";
        }
        if command.contains("python ") || command.contains("python3 ") {
            return "Running Python";
        }
        return "Running command";
    }

    match name {
        "write_file" | "edit_file" | "replace_file_content" | "write_to_file" => "Editing files",
        "read_file" | "list_files" | "view_file" | "list_dir" => "Reading project files",
        "grep_search" | "find_by_name" => "Searching project",
        _ => "Using development tools",
    }
}

pub(crate) fn extract_file_basename(arguments: &Value) -> Option<String> {
    for key in [
        "path",
        "file",
        "file_path",
        "filepath",
        "Path",
        "ScriptPath",
        "AbsolutePath",
        "TargetFile",
        "SearchPath",
        "DirectoryPath",
        "SearchDirectory",
    ] {
        if let Some(path) = arguments.get(key).and_then(clean_arg_str)
            && let Some(name) = basename(&path)
        {
            return Some(name);
        }
    }

    let patch = arguments.get("patch").and_then(Value::as_str)?;
    for line in patch.lines() {
        let path = line
            .strip_prefix("*** Update File: ")
            .or_else(|| line.strip_prefix("*** Add File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "));
        if let Some(path) = path
            && let Some(name) = basename(path.trim())
        {
            return Some(name);
        }
    }
    None
}

pub(crate) fn basename(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    normalized
        .rsplit('/')
        .find(|part| !part.is_empty())
        .map(str::to_string)
}

pub(crate) fn language_from_file(file: &str) -> Option<&'static str> {
    let extension = file.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "rs" => Some("Rust"),
        "ts" => Some("TypeScript"),
        "tsx" => Some("TypeScript / React"),
        "js" | "mjs" | "cjs" => Some("JavaScript"),
        "jsx" => Some("JavaScript / React"),
        "java" => Some("Java"),
        "kt" | "kts" => Some("Kotlin"),
        "py" => Some("Python"),
        "go" => Some("Go"),
        "cs" => Some("C#"),
        "cpp" | "cc" | "cxx" | "hpp" => Some("C++"),
        "c" | "h" => Some("C"),
        "swift" => Some("Swift"),
        "php" => Some("PHP"),
        "rb" => Some("Ruby"),
        "html" | "htm" => Some("HTML"),
        "css" => Some("CSS"),
        "scss" | "sass" => Some("Sass"),
        "vue" => Some("Vue"),
        "svelte" => Some("Svelte"),
        "sql" => Some("SQL"),
        "md" => Some("Markdown"),
        "json" | "toml" | "yaml" | "yml" => Some("Configuration"),
        _ => None,
    }
}

fn strip_list_prefix(line: &str) -> &str {
    let s = line.trim_start();
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
        .or_else(|| s.strip_prefix("• "))
    {
        return rest.trim_start();
    }
    let digits_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
    if digits_end > 0 {
        let rest = &s[digits_end..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return after.trim_start();
        }
    }
    for prefix in ["step ", "phase "] {
        if s.to_ascii_lowercase().starts_with(prefix) {
            let rest = &s[prefix.len()..];
            let num_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
            if num_end > 0 {
                let after_num = rest[num_end..].trim_start();
                if let Some(after_sep) = after_num
                    .strip_prefix(':')
                    .or_else(|| after_num.strip_prefix('-'))
                    .or_else(|| after_num.strip_prefix('—'))
                {
                    return after_sep.trim_start();
                }
            }
        }
    }
    s
}

fn is_generic_callout(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "note" | "warning" | "caution" | "important" | "tip" | "info" | "remember" | "details"
    )
}

pub fn extract_reasoning_summary(thinking: &str) -> Option<String> {
    let trimmed = thinking.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut latest_heading = None;
    let mut in_code_block = false;

    for line in trimmed.lines() {
        let line_trimmed = line.trim();
        if line_trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block || line_trimmed.is_empty() {
            continue;
        }

        let stripped = strip_list_prefix(line_trimmed);

        if let Some(heading) = stripped.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            if !heading.is_empty() && !heading.starts_with('[') {
                let cleaned = clean_reasoning_text(heading);
                if !cleaned.is_empty() && !is_generic_callout(&cleaned) {
                    latest_heading = Some(cleaned);
                    continue;
                }
            }
        }

        if let Some(rest) = stripped.strip_prefix("**")
            && let Some(end) = rest.find("**")
        {
            let heading = rest[..end].trim();
            if !heading.is_empty() && heading.len() <= 80 {
                let cleaned = clean_reasoning_text(heading);
                if !cleaned.is_empty() && !is_generic_callout(&cleaned) {
                    latest_heading = Some(cleaned);
                    continue;
                }
            }
        }
    }

    latest_heading
}

fn clean_reasoning_text(text: &str) -> String {
    let stripped = text
        .trim()
        .trim_start_matches(['*', '-', '#', '`', ' '])
        .trim_end_matches(['*', '`', ':', ' ']);

    let single_line: String = stripped
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();

    let collapsed = single_line.split_whitespace().collect::<Vec<_>>().join(" ");

    if collapsed.len() > 60 {
        let mut end = 60;
        while end > 0 && !collapsed.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(last_space) = collapsed[..end].rfind(' ')
            && last_space >= 30
        {
            end = last_space;
        }
        format!("{}...", collapsed[..end].trim_end())
    } else {
        collapsed
    }
}

fn extract_reasoning_from_summary_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let cleaned = clean_reasoning_text(s);
            if !cleaned.is_empty() {
                Some(cleaned)
            } else {
                None
            }
        }
        Value::Array(arr) => {
            for item in arr.iter().rev() {
                if let Some(s) = item.as_str() {
                    let cleaned = clean_reasoning_text(s);
                    if !cleaned.is_empty() {
                        return Some(cleaned);
                    }
                } else if let Some(text) = item.get("text").and_then(Value::as_str) {
                    let cleaned = clean_reasoning_text(text);
                    if !cleaned.is_empty() {
                        return Some(cleaned);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_antigravity_agent(name: &str, arguments: Option<&Value>) -> Option<String> {
    let obj = arguments?;
    let lower_name = name.to_ascii_lowercase();
    if (lower_name == "invoke_subagent" || lower_name.contains("agent"))
        && let Some(subagents) = obj.get("Subagents")
    {
        let items: Option<Vec<Value>> = match subagents {
            Value::String(s) => serde_json::from_str(s).ok(),
            Value::Array(arr) => Some(arr.clone()),
            _ => None,
        };
        if let Some(items) = items {
            for item in items {
                if let Some(type_name) = item.get("TypeName").and_then(clean_arg_str) {
                    return Some(normalize_agent_name(&type_name));
                }
                if let Some(role) = item.get("Role").and_then(clean_arg_str) {
                    return Some(normalize_agent_name(&role));
                }
            }
        }
    }
    for key in [
        "agent",
        "agent_name",
        "subagent",
        "subagent_type",
        "TypeName",
    ] {
        if let Some(val) = obj.get(key).and_then(clean_arg_str) {
            return Some(normalize_agent_name(&val));
        }
    }
    None
}

fn normalize_agent_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.starts_with("DeepCoder") {
        "DeepCoder".to_string()
    } else if trimmed.starts_with("DeepInvestigator") {
        "DeepInvestigator".to_string()
    } else if trimmed.len() > 24 {
        let mut end = 21;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", trimmed[..end].trim_end())
    } else {
        trimmed.to_string()
    }
}

fn clean_claude_model(model: &str) -> Option<String> {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') || trimmed.eq_ignore_ascii_case("synthetic") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("opus") {
        Some("Claude Opus".to_string())
    } else if lower.contains("sonnet") {
        Some("Claude Sonnet".to_string())
    } else if lower.contains("haiku") {
        Some("Claude Haiku".to_string())
    } else if trimmed.len() <= 30 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn extract_claude_subagent(name: &str, arguments: Option<&Value>) -> Option<String> {
    let lower_name = name.to_ascii_lowercase();
    if lower_name == "agent" || lower_name == "task" {
        let args = arguments?;
        for key in [
            "subagent_type",
            "agent",
            "type",
            "name",
            "agent_type",
            "role",
        ] {
            if let Some(val) = args.get(key).and_then(clean_arg_str) {
                return Some(normalize_agent_name(&val));
            }
        }
    }
    None
}

fn extract_reasoning_from_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => extract_reasoning_summary(s),
        Value::Array(arr) => {
            for item in arr.iter().rev() {
                if let Some(s) = item.as_str() {
                    if let Some(summary) = extract_reasoning_summary(s) {
                        return Some(summary);
                    }
                } else if let Some(text) = item.get("text").and_then(Value::as_str)
                    && let Some(summary) = extract_reasoning_summary(text)
                {
                    return Some(summary);
                }
            }
            None
        }
        _ => None,
    }
}

fn strip_user_request_blocks(content: &str) -> (String, bool) {
    const REQ_OPEN: &str = "<USER_REQUEST>";
    const REQ_CLOSE: &str = "</USER_REQUEST>";

    let mut out = String::with_capacity(content.len());
    let mut cursor = 0;
    let mut saw_request = false;
    while let Some(rel_start) = content[cursor..].find(REQ_OPEN) {
        saw_request = true;
        let req_start = cursor + rel_start;
        out.push_str(&content[cursor..req_start]);
        let body_start = req_start + REQ_OPEN.len();
        if let Some(rel_end) = content[body_start..].find(REQ_CLOSE) {
            cursor = body_start + rel_end + REQ_CLOSE.len();
        } else {
            cursor = content.len();
            break;
        }
    }
    if cursor < content.len() {
        out.push_str(&content[cursor..]);
    }
    (out, saw_request)
}

fn extract_model_selection(content: &str) -> Option<String> {
    const OPEN_TAG: &str = "<USER_SETTINGS_CHANGE>";
    const CLOSE_TAG: &str = "</USER_SETTINGS_CHANGE>";

    let (outside_request, had_request) = strip_user_request_blocks(content);
    let scope = outside_request.as_str();

    if scope.contains(OPEN_TAG) {
        let mut cursor = 0;
        let mut latest = None;
        while let Some(rel_start) = scope[cursor..].find(OPEN_TAG) {
            let block_start = cursor + rel_start + OPEN_TAG.len();
            let (block, next_cursor) = match scope[block_start..].find(CLOSE_TAG) {
                Some(rel_end) => (
                    &scope[block_start..block_start + rel_end],
                    block_start + rel_end + CLOSE_TAG.len(),
                ),
                None => (&scope[block_start..], scope.len()),
            };
            if let Some(model) = extract_model_selection_from_slice(block) {
                latest = Some(model);
            }
            cursor = next_cursor;
        }
        return latest;
    }

    if had_request {
        return None;
    }

    extract_model_selection_from_slice(scope)
}

fn extract_model_selection_from_slice(scope: &str) -> Option<String> {
    let key = "Model Selection`";
    let start = scope.find(key)?;
    let rest = &scope[start + key.len()..];
    let to_idx = rest.find(" to ")?;
    let rest_to = rest[to_idx + 4..].trim_start();
    let end = [
        rest_to.find(". "),
        rest_to.find(".\n"),
        rest_to.find(".\r"),
        rest_to.find('\n'),
        rest_to.find('\r'),
        rest_to.find('<'),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(rest_to.len());
    let raw_model = rest_to[..end]
        .trim()
        .trim_end_matches('.')
        .trim_matches(|c: char| c == '`' || c == '"' || c == '\'')
        .trim();
    if raw_model.is_empty() || raw_model == "None" {
        return None;
    }
    let model = strip_model_effort_suffix(raw_model)
        .trim_matches(|c: char| c == '`' || c == '"' || c == '\'')
        .trim();
    if !model.is_empty() && model != "None" {
        Some(model.to_string())
    } else {
        None
    }
}

fn strip_model_effort_suffix(raw: &str) -> &str {
    let mut current = raw.trim();
    while let Some(without_close) = current.strip_suffix(')') {
        let Some(open_idx) = without_close.rfind('(') else {
            break;
        };
        let qualifier = without_close[open_idx + 1..].trim();
        let base = without_close[..open_idx].trim();
        if !base.is_empty() && is_model_effort_qualifier(qualifier) {
            current = base;
        } else {
            break;
        }
    }
    current
}

fn is_model_effort_qualifier(tag: &str) -> bool {
    matches!(
        tag.trim().to_ascii_lowercase().as_str(),
        "low"
            | "medium"
            | "high"
            | "minimal"
            | "max"
            | "xhigh"
            | "extra high"
            | "thinking"
            | "fast"
            | "default"
            | "auto"
    )
}

fn extract_conversation_ids_from_generic(content: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut search_from = 0;
    while let Some(rel) = content[search_from..].find("\"conversationId\"") {
        let start = search_from + rel + "\"conversationId\"".len();
        search_from = start;
        let rest = &content[start..];
        let Some(colon) = rest.find(':') else {
            break;
        };
        let rest_after_colon = rest[colon + 1..].trim_start();
        let Some(quote_start) = rest_after_colon.find('"') else {
            continue;
        };
        let Some(quote_end) = rest_after_colon[quote_start + 1..].find('"') else {
            break;
        };
        let id = &rest_after_colon[quote_start + 1..quote_start + 1 + quote_end];
        if !id.is_empty() && !ids.iter().any(|existing| existing == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_uri(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn metadata_from_file_uri(uri: &str) -> Option<ParsedEvent> {
    let trimmed = uri.trim();
    if !trimmed.starts_with("file://") {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("file://"))?;
    let decoded = percent_decode_uri(stripped).replace('/', "\\");
    if decoded.is_empty() {
        return None;
    }
    detect_project_root_with_hint(&decoded, true)
        .map(|(project, cwd)| ParsedEvent::SessionMetadata { project, cwd })
}

pub(crate) fn metadata_from_workspace_uris_json(raw: &str) -> Option<ParsedEvent> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(uris) = serde_json::from_str::<Vec<String>>(trimmed) {
        return uris.iter().find_map(|uri| metadata_from_file_uri(uri));
    }
    metadata_from_file_uri(trimmed)
}

fn extract_metadata_from_workspace_uris(content: &str) -> Option<ParsedEvent> {
    let key = "workspaceUris";
    let start = content.find(key)?;
    let rest = &content[start + key.len()..];
    let uri_start = rest.find("file://")?;
    let rest_uri = &rest[uri_start..];
    let uri_end = rest_uri.find('"')?;
    let uri = &rest_uri[..uri_end];
    metadata_from_file_uri(uri)
}

fn extract_antigravity_agent_from_content(content: &str) -> Option<String> {
    if let Some(model) = extract_model_selection(content) {
        return Some(model);
    }
    if content.contains("/boost") || content.contains("DeepCoder") {
        return Some("DeepCoder".to_string());
    }
    if content.contains("DeepInvestigator") || content.contains("/investigate") {
        return Some("DeepInvestigator".to_string());
    }
    if content.contains("/planner") {
        return Some("Planner".to_string());
    }
    if content.contains("/fast") {
        return Some("Gemini Flash".to_string());
    }
    None
}

pub(crate) fn sanitize_step_title(raw: &str) -> Option<String> {
    let single_line: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = single_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.len() <= MAX_STEP_TITLE_BYTES {
        return Some(collapsed);
    }
    let mut end = MAX_STEP_TITLE_BYTES.saturating_sub(3);
    while end > 0 && !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(last_space) = collapsed[..end].rfind(' ')
        && last_space >= 32
    {
        end = last_space;
    }
    Some(format!("{}...", collapsed[..end].trim_end()))
}

pub(crate) fn parse_step_status(raw: &str) -> StepStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "in_progress" | "in-progress" | "inprogress" | "running" | "active" | "working" => {
            StepStatus::InProgress
        }
        "done" | "completed" | "complete" | "finished" | "success" => StepStatus::Done,
        "skipped" | "cancelled" | "canceled" => StepStatus::Skipped,
        "failed" | "error" | "errored" => StepStatus::Failed,
        _ => StepStatus::Pending,
    }
}

pub(crate) fn parse_steps_array(value: &Value) -> Option<Vec<StepItem>> {
    let owned_array: Option<Vec<Value>> = match value {
        Value::Array(arr) => Some(arr.clone()),
        Value::String(text) => serde_json::from_str::<Vec<Value>>(text).ok(),
        _ => None,
    };
    let items = owned_array?;
    let mut out = Vec::new();
    for entry in items {
        if out.len() >= MAX_CAPTURED_STEPS {
            break;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let raw_title = ["title", "text", "step", "content", "subject", "activeForm"]
            .into_iter()
            .find_map(|key| obj.get(key).and_then(clean_arg_str));
        let Some(title) = raw_title.as_deref().and_then(sanitize_step_title) else {
            continue;
        };
        let status = obj
            .get("status")
            .and_then(clean_arg_str)
            .as_deref()
            .map(parse_step_status)
            .unwrap_or(StepStatus::Pending);
        out.push(StepItem { title, status });
    }
    (!out.is_empty()).then_some(out)
}

fn parse_task_id_value(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_claude_step_tool(name: &str, input: Option<&Value>) -> Vec<ParsedEvent> {
    let Some(args) = input else {
        return Vec::new();
    };
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "todowrite" | "todo_write" => {
            let Some(value) = args.get("todos").or_else(|| args.get("steps")) else {
                return Vec::new();
            };
            if value.as_array().is_some_and(|arr| arr.is_empty()) {
                return vec![ParsedEvent::StepsUpdated { steps: Vec::new() }];
            }
            parse_steps_array(value)
                .map(|steps| vec![ParsedEvent::StepsUpdated { steps }])
                .unwrap_or_default()
        }
        "taskcreate" | "task_create" => {
            let Some(title) = ["subject", "title", "activeForm"]
                .into_iter()
                .find_map(|key| args.get(key).and_then(clean_arg_str))
                .as_deref()
                .and_then(sanitize_step_title)
            else {
                return Vec::new();
            };
            vec![ParsedEvent::StepCreated { title }]
        }
        "taskupdate" | "task_update" => {
            let Some(task_id) = args
                .get("taskId")
                .or_else(|| args.get("task_id"))
                .or_else(|| args.get("id"))
                .and_then(parse_task_id_value)
            else {
                return Vec::new();
            };
            let title = ["subject", "title", "activeForm"]
                .into_iter()
                .find_map(|key| args.get(key).and_then(clean_arg_str))
                .as_deref()
                .and_then(sanitize_step_title);
            let raw_status = args.get("status").and_then(clean_arg_str);
            let deleted = raw_status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("deleted"));
            let status = if deleted {
                None
            } else {
                raw_status.as_deref().map(parse_step_status)
            };
            if title.is_none() && status.is_none() && !deleted {
                return Vec::new();
            }
            vec![ParsedEvent::StepStatusChanged {
                task_id,
                title,
                status,
                deleted,
            }]
        }
        "update_plan" | "mcp__ccd_turn__update_plan" => {
            if let Some(items) = args.get("items").or_else(|| args.get("steps")) {
                if items.as_array().is_some_and(|arr| arr.is_empty()) {
                    return vec![ParsedEvent::StepsUpdated { steps: Vec::new() }];
                }
                return parse_steps_array(items)
                    .map(|steps| vec![ParsedEvent::StepsUpdated { steps }])
                    .unwrap_or_default();
            }
            let mut out = Vec::new();
            if args.get("advance").and_then(Value::as_bool) == Some(true) {
                out.push(ParsedEvent::StepAdvance);
            }
            if let Some(done) = args.get("done") {
                match done {
                    Value::Array(arr) => {
                        for item in arr {
                            if let Some(task_id) = parse_task_id_value(item) {
                                out.push(ParsedEvent::StepStatusChanged {
                                    task_id,
                                    title: None,
                                    status: Some(StepStatus::Done),
                                    deleted: false,
                                });
                            }
                        }
                    }
                    other => {
                        if let Some(task_id) = parse_task_id_value(other) {
                            out.push(ParsedEvent::StepStatusChanged {
                                task_id,
                                title: None,
                                status: Some(StepStatus::Done),
                                deleted: false,
                            });
                        }
                    }
                }
            }
            if let Some(task_id) = args.get("start").and_then(parse_task_id_value) {
                out.push(ParsedEvent::StepStatusChanged {
                    task_id,
                    title: None,
                    status: Some(StepStatus::InProgress),
                    deleted: false,
                });
            }
            out
        }
        _ => Vec::new(),
    }
}

fn parse_claude_wrap_up_tool(name: &str, input: Option<&Value>) -> Option<ParsedEvent> {
    if !name.eq_ignore_ascii_case("mcp__ccd_turn__wrap_up") {
        return None;
    }
    let has_ask = input
        .and_then(|args| args.get("ask"))
        .and_then(clean_arg_str)
        .is_some();
    if has_ask {
        Some(ParsedEvent::WaitingForInput {
            activity: "Waiting for input".to_string(),
        })
    } else {
        Some(ParsedEvent::TerminalCandidate)
    }
}

pub fn line_timestamp_ms(line: &str) -> Option<i64> {
    let value: Value = serde_json::from_str(line).ok()?;
    value
        .get("timestamp")
        .or_else(|| value.get("created_at"))
        .or_else(|| value.get("time"))
        .or_else(|| value.get("createdAt"))
        .and_then(timestamp_ms)
}

pub(crate) fn project_name(cwd: &str) -> Option<String> {
    Path::new(cwd)
        .components()
        .next_back()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
}

pub(crate) fn timestamp_ms(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(if number.abs() < 10_000_000_000 {
            number.saturating_mul(1_000)
        } else {
            number
        });
    }
    if let Some(number) = value.as_f64() {
        let millis = if number.abs() < 10_000_000_000.0 {
            number * 1_000.0
        } else {
            number
        };
        return Some(millis as i64);
    }
    let text = value.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis())
}

fn current_time_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::sources::deepseek::{deepseek_model_label, parse_line as parse_deepseek_line};

    #[test]
    fn deepseek_extracts_only_model_effort_and_safe_tool_metadata() {
        let model = r#"{"type":"request/header","data":{"header":{"config":{"model":"minimax/minimax-m3.1-flash:free","reasoningEffort":"max","apiKey":"PRIVATE_KEY"},"system":"PRIVATE_SYSTEM"}}}"#;
        assert_eq!(
            parse_deepseek_line(model),
            vec![ParsedEvent::AgentDetected {
                agent: "minimax/minimax-m3.1-flash:free (max)".to_string(),
            }]
        );
        let call = r#"{"type":"tool/call","data":{"callId":"one","name":"write","arguments":"{\"file_path\":\"C:\\\\private\\\\project\\\\src\\\\main.rs\",\"content\":\"PRIVATE_CONTENT\",\"description\":\"PRIVATE_DESCRIPTION\"}"}}"#;
        assert_eq!(
            parse_deepseek_line(call),
            vec![ParsedEvent::TrackedToolStarted {
                call_id: "one".to_string(),
                activity: ToolActivity {
                    label: "Editing files".to_string(),
                    file: Some("main.rs".to_string()),
                    language: Some("Rust".to_string()),
                },
            }]
        );
        let result = r#"{"type":"tool/result","data":{"message":{"toolCallId":"one","content":"PRIVATE_OUTPUT"}}}"#;
        assert_eq!(
            parse_deepseek_line(result),
            vec![ParsedEvent::TrackedToolFinished {
                call_id: "one".to_string()
            }]
        );
        for kind in [
            "user/message",
            "assistant/message",
            "system/message",
            "assistant/attempt",
            "session/title",
        ] {
            let line = serde_json::json!({"type":kind,"data":{"content":"PRIVATE_TEXT","stream":["PRIVATE_THOUGHTS"]}}).to_string();
            assert!(parse_deepseek_line(&line).is_empty());
        }
    }

    #[test]
    fn deepseek_handles_turn_boundaries_timestamps_and_invalid_records() {
        let line = r#"{"type":"turn/start","time":1792540721885,"data":{"turn":1}}"#;
        assert_eq!(
            parse_deepseek_line(line),
            vec![ParsedEvent::TaskStarted {
                started_at_ms: 1_792_540_721_885
            }]
        );
        assert_eq!(line_timestamp_ms(line), Some(1_792_540_721_885));
        for kind in ["turn/end", "session/end-seed"] {
            assert_eq!(
                parse_deepseek_line(&serde_json::json!({"type":kind,"data":{}}).to_string()),
                vec![ParsedEvent::Completed]
            );
        }
        for line in [
            "{",
            "null",
            r#"{"type":"turn/start"}"#,
            r#"{"type":"tool/call","data":{}}"#,
            r#"{"type":"request/header","data":{"header":{"config":{"model":"PRIVATE prose\ntext"}}}}"#,
        ] {
            assert!(parse_deepseek_line(line).is_empty());
        }
        assert_eq!(
            deepseek_model_label(&serde_json::json!({"model":"deepseek-v4-pro"})),
            Some("deepseek-v4-pro".to_string())
        );
    }

    #[test]
    fn parses_session_metadata_without_exposing_path() {
        let line =
            r#"{"type":"session_meta","payload":{"cwd":"C:\\Users\\me\\Documents\\Discodex"}}"#;
        assert_eq!(
            parse_line(line),
            Some(ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"C:\Users\me\Documents\Discodex".to_string(),
            })
        );
    }

    #[test]
    fn parses_task_start_reasoning_tools_and_completion() {
        let start = r#"{"timestamp":"2026-09-12T04:00:00Z","type":"event_msg","payload":{"type":"task_started"}}"#;
        let reasoning_raw =
            r#"{"type":"response_item","payload":{"type":"reasoning","content":["PRIVATE"]}}"#;
        let reasoning_summary = r#"{"type":"response_item","payload":{"type":"reasoning","summary":["Designing schema"]}}"#;
        let tool = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"SECRET"}}"#;
        let output = r#"{"type":"response_item","payload":{"type":"function_call_output","output":"SECRET"}}"#;
        let complete = r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#;

        assert!(matches!(
            parse_line(start),
            Some(ParsedEvent::TaskStarted { .. })
        ));
        assert_eq!(
            parse_line(reasoning_raw),
            Some(ParsedEvent::Thinking { reasoning: None })
        );
        assert_eq!(
            parse_line(reasoning_summary),
            Some(ParsedEvent::Thinking {
                reasoning: Some("Designing schema".to_string())
            })
        );
        assert_eq!(
            parse_line(tool),
            Some(ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Running command".to_string(),
                    file: None,
                    language: None,
                }
            })
        );
        assert_eq!(parse_line(output), Some(ParsedEvent::ToolFinished));
        assert_eq!(parse_line(complete), Some(ParsedEvent::Completed));
    }

    #[test]
    fn turns_tool_details_into_safe_human_readable_activity() {
        let line = r#"{"type":"response_item","payload":{"type":"function_call","name":"apply_patch","arguments":"{\"patch\":\"*** Update File: src/tray.rs\\n@@\"}"}}"#;
        assert_eq!(
            parse_line(line),
            Some(ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Editing files".to_string(),
                    file: Some("tray.rs".to_string()),
                    language: Some("Rust".to_string()),
                }
            })
        );

        let build = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{\"cmd\":\"cargo build --release\"}"}}"#;
        assert_eq!(
            parse_line(build),
            Some(ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Building Rust project".to_string(),
                    file: None,
                    language: None,
                }
            })
        );
    }

    #[test]
    fn numeric_codex_start_time_is_normalized_to_milliseconds() {
        let line =
            r#"{"type":"event_msg","payload":{"type":"task_started","started_at":1789187508}}"#;
        assert_eq!(
            parse_line(line),
            Some(ParsedEvent::TaskStarted {
                started_at_ms: 1_789_187_508_000
            })
        );
    }

    #[test]
    fn extracts_top_level_event_timestamp() {
        let line = r#"{"timestamp":"2026-09-12T05:08:33Z","type":"event_msg","payload":{"type":"task_started","started_at":1789189713}}"#;
        assert_eq!(line_timestamp_ms(line), Some(1_789_189_713_000));

        let antigravity_line =
            r#"{"created_at":"2026-09-12T06:05:01Z","type":"USER_INPUT","status":"DONE"}"#;
        assert_eq!(line_timestamp_ms(antigravity_line), Some(1_789_193_101_000));
    }

    #[test]
    fn assistant_commentary_stays_active_and_final_answer_becomes_terminal_candidate() {
        let commentary = r#"{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"commentary","content":[{"text":"TOP SECRET PROMPT CONTENT"}]}}"#;
        assert_eq!(
            parse_line(commentary),
            Some(ParsedEvent::Thinking { reasoning: None })
        );

        let final_answer = r#"{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"final_answer","content":[{"text":"TOP SECRET PROMPT CONTENT"}]}}"#;
        assert_eq!(
            parse_line(final_answer),
            Some(ParsedEvent::TerminalCandidate)
        );
    }

    #[test]
    fn malformed_or_incomplete_json_is_ignored() {
        assert_eq!(parse_line("{"), None);
        assert_eq!(parse_line("not json"), None);
    }

    #[test]
    fn parses_claude_code_session_without_forwarding_message_text() {
        let user = r#"{"type":"user","cwd":"C:\\work\\Discodex","timestamp":"2026-09-12T05:00:00Z","message":{"role":"user","content":"PRIVATE PROMPT"}}"#;
        let events = parse_line_for(Provider::ClaudeCode, user);
        assert_eq!(
            events[0],
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"C:\work\Discodex".to_string(),
            }
        );
        assert!(matches!(events[1], ParsedEvent::TaskStarted { .. }));

        let tool = r#"{"type":"assistant","cwd":"C:\\work\\Discodex","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"C:\\work\\Discodex\\src\\main.rs","new_string":"PRIVATE"}}]}}"#;
        let events = parse_line_for(Provider::ClaudeCode, tool);
        assert!(matches!(
            events.last(),
            Some(ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label,
                    file: Some(file),
                    language: Some(language),
                }
            }) if label == "Editing files" && file == "main.rs" && language == "Rust"
        ));
    }

    #[test]
    fn parses_antigravity_session_events() {
        let start = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-09-12T06:05:01Z","content":"<USER_REQUEST>\nimplement it\n</USER_REQUEST>"}"#;
        let events = parse_line_for(Provider::Antigravity, start);
        assert_eq!(events.len(), 1);
        assert!(
            matches!(events[0], ParsedEvent::TaskStarted { started_at_ms } if started_at_ms == 1_789_193_101_000)
        );

        let view_file = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-09-12T06:05:04Z","tool_calls":[{"name":"view_file","args":{"AbsolutePath":"\"c:\\\\Users\\\\PC\\\\Documents\\\\Discodex\\\\src\\\\provider.rs\"","StartLine":"1","EndLine":"150"}}]}"#;
        let events = parse_line_for(Provider::Antigravity, view_file);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"c:\Users\PC\Documents\Discodex".to_string(),
            }
        );
        assert_eq!(
            events[1],
            ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Reading project files".to_string(),
                    file: Some("provider.rs".to_string()),
                    language: Some("Rust".to_string()),
                }
            }
        );

        let command = r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-09-12T06:05:10Z","tool_calls":[{"name":"run_command","args":{"CommandLine":"cargo test","Cwd":"c:\\Users\\PC\\Documents\\Discodex"}}]}"#;
        let events = parse_line_for(Provider::Antigravity, command);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"c:\Users\PC\Documents\Discodex".to_string(),
            }
        );
        assert_eq!(
            events[1],
            ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Running Rust tests".to_string(),
                    file: None,
                    language: None,
                }
            }
        );

        let tool_finished = r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-09-12T06:05:12Z","content":"Created At: ...\nCompleted At: ..."}"#;
        let events = parse_line_for(Provider::Antigravity, tool_finished);
        assert_eq!(events, vec![ParsedEvent::ToolFinished]);

        let thinking = r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-09-12T06:05:13Z","thinking":"**Planning next changes**\nReviewing files...","tool_calls":[]}"#;
        let events = parse_line_for(Provider::Antigravity, thinking);
        assert_eq!(
            events,
            vec![ParsedEvent::Thinking {
                reasoning: Some("Planning next changes".to_string())
            }]
        );

        let final_answer = r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-09-12T06:05:15Z","content":"I have implemented the changes.","tool_calls":[]}"#;
        let events = parse_line_for(Provider::Antigravity, final_answer);
        assert_eq!(events, vec![ParsedEvent::TerminalCandidate]);
    }

    #[test]
    fn detects_project_root_for_non_existent_virtual_paths() {
        let (project, cwd) =
            detect_project_root(r"Z:\nonexistent_disk_path\discodex_test\src\events.rs").unwrap();
        assert_eq!(project, "discodex_test");
        assert_eq!(cwd, r"Z:\nonexistent_disk_path\discodex_test");
    }

    #[test]
    fn extracts_reasoning_summary_from_bold_and_markdown_headers() {
        assert_eq!(
            extract_reasoning_summary(
                "**Evaluating Request and Identity**\n\nThe task involves modifying Discord..."
            ),
            Some("Evaluating Request and Identity".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("# Refactoring notification payload\n\nLooking into..."),
            Some("Refactoring notification payload".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("## Optimizing Cache Layer:\nWorking on cache..."),
            Some("Optimizing Cache Layer".to_string())
        );
        assert_eq!(
            extract_reasoning_summary(
                "**Step 1: Reading Files**\nRead done.\n\n**Step 2: Executing Fix**\nRunning..."
            ),
            Some("Step 2: Executing Fix".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("1. **Evaluating Request and Identity**\nTesting..."),
            Some("Evaluating Request and Identity".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("- **Optimizing Cache Layer**\nWorking..."),
            Some("Optimizing Cache Layer".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("Step 1: **Fixing Build**\nCompiling..."),
            Some("Fixing Build".to_string())
        );
        assert_eq!(
            extract_reasoning_summary("**Note:** This is an implementation detail."),
            None
        );
        assert_eq!(
            extract_reasoning_summary("**Warning:** High memory usage detected."),
            None
        );
        assert_eq!(
            extract_reasoning_summary("The function is **deprecated** in this version."),
            None
        );
        assert_eq!(
            extract_reasoning_summary("Looking up secret auth token in environment variable"),
            None
        );
        assert_eq!(
            extract_reasoning_summary("```rust\n# [derive(Debug)]\nstruct Test;\n```"),
            None
        );
    }

    #[test]
    fn extracts_agent_from_boost_prompt_and_subagent_invocation() {
        let boost_start = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-09-12T06:05:01Z","content":"<USER_REQUEST>\n/boost can u add the agent + reasoning in the discord noti\n</USER_REQUEST>"}"#;
        let events = parse_line_for(Provider::Antigravity, boost_start);
        assert!(events.contains(&ParsedEvent::AgentDetected {
            agent: "DeepCoder".to_string()
        }));

        let subagent_call = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-09-12T06:05:04Z","tool_calls":[{"name":"invoke_subagent","args":{"Subagents":"[{\"TypeName\":\"DeepInvestigator\",\"Role\":\"Investigator\"}]"}}]}"#;
        let events = parse_line_for(Provider::Antigravity, subagent_call);
        assert!(events.contains(&ParsedEvent::AgentDetected {
            agent: "DeepInvestigator".to_string()
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            ParsedEvent::ToolStarted { activity } if activity.label == "Running DeepInvestigator"
        )));
    }

    #[test]
    fn extracts_agent_from_model_selection_and_subagent_generic_response() {
        let model_change = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-09-12T06:05:01Z","content":"<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 3.8 Flash (High). No need to comment...\n</USER_SETTINGS_CHANGE>"}"#;
        let events = parse_line_for(Provider::Antigravity, model_change);
        assert!(events.contains(&ParsedEvent::AgentDetected {
            agent: "Gemini 3.8 Flash".to_string()
        }));

        let subagent_result = r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-09-12T06:05:05Z","content":"Created the following subagents:\n{\n  \"conversationId\": \"ded4c290-aa9c-4bbe-8021-dbf5bb37ed96\",\n  \"workspaceUris\": [\"file:///c%3A/Users/PC/Documents/Discodex\"]\n}"}"#;
        let events = parse_line_for(Provider::Antigravity, subagent_result);
        assert!(events.contains(&ParsedEvent::SubagentSpawned {
            conversation_id: "ded4c290-aa9c-4bbe-8021-dbf5bb37ed96".to_string(),
            agent: String::new(),
        }));
        assert!(events.contains(&ParsedEvent::SessionMetadata {
            project: "Discodex".to_string(),
            cwd: r"c:\Users\PC\Documents\Discodex".to_string(),
        }));
    }

    #[test]
    fn antigravity_v2_file_tools_extract_project_and_file_basename() {
        for (tool_name, expected_label) in [
            ("read_file", "Reading project files"),
            ("edit_file", "Editing files"),
            ("write_file", "Editing files"),
        ] {
            let line = serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-11-19T07:30:20Z",
                "tool_calls": [{
                    "name": tool_name,
                    "arguments": {
                        "Path": "\"C:\\\\Users\\\\PC\\\\Documents\\\\Discodex\\\\src\\\\events.rs\""
                    }
                }]
            })
            .to_string();
            let events = parse_line_for(Provider::Antigravity, &line);
            assert!(events.contains(&ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"C:\Users\PC\Documents\Discodex".to_string(),
            }));
            assert!(events.contains(&ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: expected_label.to_string(),
                    file: Some("events.rs".to_string()),
                    language: Some("Rust".to_string()),
                }
            }));
        }
    }

    #[test]
    fn antigravity_ignores_internal_and_dependency_paths() {
        for path in [
            r"C:\Users\PC\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\autocfg-1.5.1\src\lib.rs",
            r"C:\Users\PC\Documents\Discodex\node_modules\pkg\index.js",
            r"C:\Users\PC\.gemini\antigravity\brain\123\scratch\test.rs",
        ] {
            assert_eq!(detect_project_root(path), None, "path={path}");
            let line = serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{
                    "name": "read_file",
                    "arguments": { "Path": path }
                }]
            })
            .to_string();
            let events = parse_line_for(Provider::Antigravity, &line);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, ParsedEvent::SessionMetadata { .. })),
                "unexpected SessionMetadata for {path}: {events:?}"
            );
        }
    }

    #[test]
    fn preserves_model_variant_suffixes_and_ignores_prompt_spoofing() {
        let cases = [
            ("Orchestrator (Neon)", "Orchestrator (Neon)"),
            ("Orchestrator (Argon)", "Orchestrator (Argon)"),
            ("Orchestrator (Neon) (High)", "Orchestrator (Neon)"),
            ("Gemini 4 Neon (High)", "Gemini 4 Neon"),
            ("Claude Opus 4.6 (Thinking)", "Claude Opus 4.6"),
        ];
        for (raw, expected) in cases {
            let line = serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-11-19T07:30:12Z",
                "content": format!(
                    "<USER_REQUEST>\nhi\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to {raw}. No need to comment.\n</USER_SETTINGS_CHANGE>"
                )
            })
            .to_string();
            let events = parse_line_for(Provider::Antigravity, &line);
            assert!(
                events.contains(&ParsedEvent::AgentDetected {
                    agent: expected.to_string(),
                }),
                "raw={raw}, events={events:?}"
            );
        }

        let spoofed = serde_json::json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-19T07:30:12Z",
            "content": "<USER_REQUEST>\nThe user changed setting `Model Selection` from None to FakeModel (Neon).\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to FakeTagModel (Neon).\n</USER_SETTINGS_CHANGE>\n</USER_REQUEST>"
        })
        .to_string();
        let events = parse_line_for(Provider::Antigravity, &spoofed);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ParsedEvent::AgentDetected { .. })),
            "prompt text must not spoof AgentDetected: {events:?}"
        );

        let quoted_plus_real = serde_json::json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-19T07:30:12Z",
            "content": "<USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to FakeQuotedModel (Neon).\n</USER_SETTINGS_CHANGE>\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Orchestrator (Neon).\n</USER_SETTINGS_CHANGE>"
        })
        .to_string();
        let events = parse_line_for(Provider::Antigravity, &quoted_plus_real);
        assert!(events.contains(&ParsedEvent::AgentDetected {
            agent: "Orchestrator (Neon)".to_string(),
        }));
        assert!(!events.contains(&ParsedEvent::AgentDetected {
            agent: "FakeQuotedModel (Neon)".to_string(),
        }));
    }

    #[test]
    fn parses_workspace_uris_json_with_percent_encoding_and_dotted_dirs() {
        assert_eq!(
            metadata_from_workspace_uris_json(r#"["file:///Z:/nonexistent/My%20Project"]"#),
            Some(ParsedEvent::SessionMetadata {
                project: "My Project".to_string(),
                cwd: r"Z:\nonexistent\My Project".to_string(),
            })
        );
        assert_eq!(
            metadata_from_workspace_uris_json(r#"["file:///C:/Users/PC/Documents/demo"]"#),
            Some(ParsedEvent::SessionMetadata {
                project: "demo".to_string(),
                cwd: r"C:\Users\PC\Documents\demo".to_string(),
            })
        );
        assert_eq!(
            metadata_from_workspace_uris_json(r#"["file:///Z:/nonexistent/my.app"]"#),
            Some(ParsedEvent::SessionMetadata {
                project: "my.app".to_string(),
                cwd: r"Z:\nonexistent\my.app".to_string(),
            })
        );
        assert_eq!(metadata_from_workspace_uris_json(""), None);
    }

    #[test]
    fn parses_antigravity_update_steps_from_json_string_and_array() {
        let string_steps = serde_json::json!({
            "step_index": 3,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [
                {
                    "name": "update_steps",
                    "args": {
                        "steps": r#"[{"title":"Audit handlers","status":"done"},{"title":"Fix bugs","status":"in_progress"},{"title":"Verify online","status":"pending"}]"#
                    }
                },
                {
                    "name": "read_file",
                    "args": {
                        "Path": r"C:\Users\Alice\Documents\Discodex\src\events.rs"
                    }
                }
            ]
        })
        .to_string();
        let events = parse_line_for(Provider::Antigravity, &string_steps);
        assert!(events.contains(&ParsedEvent::StepsUpdated {
            steps: vec![
                StepItem {
                    title: "Audit handlers".to_string(),
                    status: StepStatus::Done,
                },
                StepItem {
                    title: "Fix bugs".to_string(),
                    status: StepStatus::InProgress,
                },
                StepItem {
                    title: "Verify online".to_string(),
                    status: StepStatus::Pending,
                },
            ],
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            ParsedEvent::ToolStarted { activity } if activity.label == "Reading project files"
        )));

        // Step-only turn emits StepsUpdated without a spurious "Using development tools" tool call.
        let array_steps = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{
                "name": "update_steps",
                "args": {
                    "steps": [
                        { "title": "All done\n\tclean", "status": "done" },
                        { "title": "Skipped optional", "status": "skipped" }
                    ]
                }
            }]
        })
        .to_string();
        let events = parse_line_for(Provider::Antigravity, &array_steps);
        assert_eq!(
            events,
            vec![ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "All done clean".to_string(),
                        status: StepStatus::Done,
                    },
                    StepItem {
                        title: "Skipped optional".to_string(),
                        status: StepStatus::Skipped,
                    },
                ],
            }]
        );
    }

    #[test]
    fn parses_codex_update_plan_and_plan_update_events() {
        let fn_call = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "update_plan",
                "arguments": r#"{"plan":[{"step":"Inspect parsers","status":"completed"},{"step":"Add step UI","status":"in_progress"},{"step":"Run cargo test","status":"pending"}]}"#
            }
        })
        .to_string();
        assert_eq!(
            parse_line(&fn_call),
            Some(ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "Inspect parsers".to_string(),
                        status: StepStatus::Done,
                    },
                    StepItem {
                        title: "Add step UI".to_string(),
                        status: StepStatus::InProgress,
                    },
                    StepItem {
                        title: "Run cargo test".to_string(),
                        status: StepStatus::Pending,
                    },
                ],
            })
        );

        let event_msg = serde_json::json!({
            "type": "event_msg",
            "payload": {
                "type": "plan_update",
                "plan": [
                    { "step": "Ship release", "status": "completed" }
                ]
            }
        })
        .to_string();
        assert_eq!(
            parse_line(&event_msg),
            Some(ParsedEvent::StepsUpdated {
                steps: vec![StepItem {
                    title: "Ship release".to_string(),
                    status: StepStatus::Done,
                }],
            })
        );
    }

    #[test]
    fn parses_claude_code_todowrite_and_task_tools() {
        let todo_and_edit = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [
                    {
                        "type": "tool_use",
                        "name": "TodoWrite",
                        "input": {
                            "todos": [
                                { "id": "1", "content": "Read codebase", "status": "completed" },
                                { "id": "2", "content": "Edit live view", "status": "in_progress" }
                            ]
                        }
                    },
                    {
                        "type": "tool_use",
                        "name": "Edit",
                        "input": { "file_path": r"C:\work\Discodex\src\dashboard\live.rs" }
                    }
                ]
            }
        })
        .to_string();
        let events = parse_line_for(Provider::ClaudeCode, &todo_and_edit);
        assert!(events.contains(&ParsedEvent::StepsUpdated {
            steps: vec![
                StepItem {
                    title: "Read codebase".to_string(),
                    status: StepStatus::Done,
                },
                StepItem {
                    title: "Edit live view".to_string(),
                    status: StepStatus::InProgress,
                },
            ],
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            ParsedEvent::ToolStarted { activity }
                if activity.label == "Editing files" && activity.file.as_deref() == Some("live.rs")
        )));

        let task_create = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "TaskCreate",
                    "input": { "subject": "Audit handlers", "activeForm": "Auditing handlers" }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &task_create),
            vec![ParsedEvent::StepCreated {
                title: "Audit handlers".to_string(),
            }]
        );

        let task_update = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "TaskUpdate",
                    "input": { "taskId": "1", "status": "completed" }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &task_update),
            vec![ParsedEvent::StepStatusChanged {
                task_id: "1".to_string(),
                title: None,
                status: Some(StepStatus::Done),
                deleted: false,
            }]
        );

        let clear_todos = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "TodoWrite",
                    "input": { "todos": [] }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &clear_todos),
            vec![ParsedEvent::StepsUpdated { steps: Vec::new() }]
        );
    }

    #[test]
    fn parses_claude_desktop_update_plan_wrap_up_preview_and_filters_synthetic_model() {
        let initial_plan = serde_json::json!({
            "type": "assistant",
            "message": {
                "model": "<synthetic>",
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__ccd_turn__update_plan",
                    "input": {
                        "scope": "first_task",
                        "items": [
                            { "content": "Inspect Claude logs", "status": "in_progress" },
                            { "content": "Wire plan parser", "status": "pending" },
                            { "content": "Verify HUD focus", "status": "pending" }
                        ]
                    }
                }]
            }
        })
        .to_string();
        let events = parse_line_for(Provider::ClaudeCode, &initial_plan);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ParsedEvent::AgentDetected { .. })),
            "<synthetic> model must be ignored"
        );
        assert_eq!(
            events,
            vec![ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "Inspect Claude logs".to_string(),
                        status: StepStatus::InProgress,
                    },
                    StepItem {
                        title: "Wire plan parser".to_string(),
                        status: StepStatus::Pending,
                    },
                    StepItem {
                        title: "Verify HUD focus".to_string(),
                        status: StepStatus::Pending,
                    },
                ],
            }]
        );

        let update_indices = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__ccd_turn__update_plan",
                    "input": { "done": [1, 2], "start": 3 }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &update_indices),
            vec![
                ParsedEvent::StepStatusChanged {
                    task_id: "1".to_string(),
                    title: None,
                    status: Some(StepStatus::Done),
                    deleted: false,
                },
                ParsedEvent::StepStatusChanged {
                    task_id: "2".to_string(),
                    title: None,
                    status: Some(StepStatus::Done),
                    deleted: false,
                },
                ParsedEvent::StepStatusChanged {
                    task_id: "3".to_string(),
                    title: None,
                    status: Some(StepStatus::InProgress),
                    deleted: false,
                },
            ]
        );

        let advance_plan = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__ccd_turn__update_plan",
                    "input": { "advance": true }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &advance_plan),
            vec![ParsedEvent::StepAdvance]
        );

        let wrap_up_done = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__ccd_turn__wrap_up",
                    "input": { "recap": "Finished updating layout." }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &wrap_up_done),
            vec![ParsedEvent::TerminalCandidate]
        );

        // A different MCP server's tool must not end the Claude session.
        let other_tool = wrap_up_done.replace("mcp__ccd_turn__", "mcp__other__");
        assert!(matches!(
            parse_line_for(Provider::ClaudeCode, &other_tool).as_slice(),
            [ParsedEvent::ToolStarted { .. }]
        ));

        let wrap_up_ask = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__ccd_turn__wrap_up",
                    "input": { "recap": "Ready to deploy.", "ask": "Should I push now?" }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &wrap_up_ask),
            vec![ParsedEvent::WaitingForInput {
                activity: "Waiting for input".to_string(),
            }]
        );

        let preview_shot = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__Claude_Browser__preview_screenshot",
                    "input": { "serverId": "srv-1" }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &preview_shot),
            vec![ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Capturing preview".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );

        let preview_start = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "mcp__Claude_Browser__preview_start",
                    "input": { "name": "dev" }
                }]
            }
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::ClaudeCode, &preview_start),
            vec![ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Testing live preview".to_string(),
                    file: None,
                    language: None,
                },
            }]
        );
    }

    #[test]
    fn parses_antigravity_background_tasks_timers_swarm_wait_and_wakeups() {
        let bg_running = serde_json::json!({
            "type": "GENERIC",
            "status": "RUNNING",
            "created_at": "2026-12-06T14:23:01Z",
            "content": "Created At: 2026-12-06T21:23:01+07:00\nTool is running as a background task with task id: conv-1/task-94\nLog output:\nPRIVATE_LOG"
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &bg_running),
            vec![ParsedEvent::BackgroundTaskStarted {
                task_id: "conv-1/task-94".to_string(),
                activity: "Waiting on background task".to_string(),
            }]
        );

        let timer_running = serde_json::json!({
            "type": "GENERIC",
            "status": "RUNNING",
            "created_at": "2026-12-06T04:36:59Z",
            "content": "Tool is running as a background task with task id: conv-1/task-62\nTask Description: Timer: 1m, Prompt: PRIVATE_PROMPT"
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &timer_running),
            vec![ParsedEvent::BackgroundTaskStarted {
                task_id: "conv-1/task-62".to_string(),
                activity: "Waiting on timer".to_string(),
            }]
        );

        let swarm_wait_done = serde_json::json!({
            "type": "GENERIC",
            "status": "DONE",
            "created_at": "2026-12-06T01:21:01Z",
            "content": "Waiting for a message that calls on you by name, or on @all posted after #5."
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &swarm_wait_done),
            vec![ParsedEvent::Waiting {
                activity: "Waiting on swarm".to_string(),
                started_at_ms: Some(1_796_520_061_000),
            }]
        );

        let bg_done_msg = serde_json::json!({
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "content": "<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-06T14:23:50Z sender=conv-1/task-94 priority=MESSAGE_PRIORITY_HIGH content=Task id \"conv-1/task-94\" finished with result: ok\n</SYSTEM_MESSAGE>"
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &bg_done_msg),
            vec![
                ParsedEvent::BackgroundTaskFinished {
                    task_id: "conv-1/task-94".to_string(),
                },
                ParsedEvent::Thinking { reasoning: None },
            ]
        );

        let server_restart = serde_json::json!({
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "content": "[Message] timestamp=2026-12-06T14:58:59Z sender=system priority=MESSAGE_PRIORITY_LOW content=[Notice] All your subagents and background tasks have been stopped due to server restart."
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &server_restart),
            vec![ParsedEvent::BackgroundTasksCleared]
        );

        let daemon_call = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{
                "name": "run_command",
                "arguments": { "CommandLine": "npm run dev", "IsDaemon": "true" }
            }]
        })
        .to_string();
        let daemon_events = parse_line_for(Provider::Antigravity, &daemon_call);
        assert!(daemon_events.contains(&ParsedEvent::DaemonToolStarted));

        let blocked_notify = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{
                "name": "notify_user",
                "arguments": { "BlockedOnUser": true, "Message": "PRIVATE_MSG" }
            }]
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &blocked_notify),
            vec![ParsedEvent::WaitingForInput {
                activity: "Waiting for input".to_string(),
            }]
        );

        let canceled = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "CANCELED"
        })
        .to_string();
        assert_eq!(
            parse_line_for(Provider::Antigravity, &canceled),
            vec![ParsedEvent::Completed]
        );

        // Multi-subagent creation registers a wait and SubagentSpawned for every worker.
        let multi_subagents = serde_json::json!({
            "type": "GENERIC",
            "status": "DONE",
            "content": "Created the following subagents:\n[{\"conversationId\":\"sub-a\"},{\"conversationId\":\"sub-b\"}]"
        })
        .to_string();
        let multi_events = parse_line_for(Provider::Antigravity, &multi_subagents);
        assert!(multi_events.contains(&ParsedEvent::BackgroundTaskStarted {
            task_id: "sub-a".to_string(),
            activity: "Waiting on subagent".to_string(),
        }));
        assert!(multi_events.contains(&ParsedEvent::BackgroundTaskStarted {
            task_id: "sub-b".to_string(),
            activity: "Waiting on subagent".to_string(),
        }));

        // Task cancellation is removed only on confirmed GENERIC DONE result, not on planner call or ERROR.
        let kill_call = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{
                "name": "manage_task",
                "arguments": { "Action": "kill", "TaskId": "conv-1/task-62" }
            }]
        })
        .to_string();
        assert!(
            !parse_line_for(Provider::Antigravity, &kill_call)
                .iter()
                .any(|e| matches!(e, ParsedEvent::BackgroundTaskFinished { .. }))
        );
        let kill_confirmed = serde_json::json!({
            "type": "GENERIC",
            "status": "DONE",
            "content": "Task \"conv-1/task-62\" cancelled."
        })
        .to_string();
        assert!(
            parse_line_for(Provider::Antigravity, &kill_confirmed).contains(
                &ParsedEvent::BackgroundTaskFinished {
                    task_id: "conv-1/task-62".to_string(),
                }
            )
        );
    }
}
