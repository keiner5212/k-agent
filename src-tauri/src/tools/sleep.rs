use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{toon_doc, Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue};

pub const NAME: &str = "sleep";

const DESCRIPTION: &str = "Wait without doing anything. Use it when the answer depends on something that takes time, for example a build that runs in the background or a job that must settle first. The wait ends early when the turn is cancelled. At most 15 minutes per call.";

const MAX_SECONDS: f64 = 900.0;
const TICK: Duration = Duration::from_millis(500);

pub struct SleepTool;

impl Tool for SleepTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME,
            description: DESCRIPTION,
            parameters: json!({
                "type": "object",
                "properties": {
                    "seconds": {
                        "type": "number",
                        "minimum": 1,
                        "maximum": MAX_SECONDS,
                        "description": "How long to wait, in seconds. At most 900."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why the wait is needed."
                    }
                },
                "required": ["seconds"]
            }),
        }
    }

    fn execute(&self, args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
        let _ = (args, ctx);
        super::context_error(None, "sleep must run on the async dispatch path.")
    }
}

pub async fn execute_async(arguments: &str, ctx: &ToolContext<'_>) -> ToolOutcome {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let seconds = args
        .get("seconds")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    if !seconds.is_finite() || seconds <= 0.0 {
        return super::context_error(None, "sleep needs `seconds` greater than 0.");
    }
    let seconds = seconds.min(MAX_SECONDS);
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if ctx
            .cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return super::context_error(None, "The wait was cancelled.");
        }
        tokio::time::sleep(remaining.min(TICK)).await;
    }
    ToolOutcome {
        text: toon_doc(&[
            ("status", ToonValue::Str("ok")),
            ("waitedSeconds", ToonValue::Int(seconds as i64)),
        ]),
        display: ToolDisplay {
            kind: super::TOOL_KIND_CONTEXT.to_string(),
            status: Some("ok".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}
