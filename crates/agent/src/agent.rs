//! Tool-calling agent loop over the OpenAI-compatible chat format used by Groq.

use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc, time::Instant};

use serde_json::{Value, json};

use crate::client::{self, Client};

/// Extra attempts after a Groq `tool_use_failed` error.
const TOOL_RETRIES: u32 = 2;

type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
type Handler = Arc<dyn Fn(Value) -> ToolFuture + Send + Sync>;

/// A function the model may call. `parameters` is a JSON Schema object.
#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    handler: Handler,
}

impl Tool {
    /// `handler` gets the parsed arguments; `Err(msg)` is sent back to the model as the tool result.
    pub fn new<F, Fut>(name: &str, description: &str, parameters: Value, handler: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, String>> + Send + 'static,
    {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
            handler: Arc::new(move |args| Box::pin(handler(args))),
        }
    }

    /// Run the handler directly (tests, CLI).
    pub async fn call(&self, args: Value) -> Result<Value, String> {
        (self.handler)(args).await
    }

    fn spec(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            }
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Client(#[from] client::Error),
    #[error("model response had no message: {0}")]
    BadResponse(Value),
    #[error("agent stopped after {0} model calls without a final answer")]
    TooManySteps(usize),
}

/// Result of one agent run.
#[derive(Debug)]
pub struct Run {
    /// Final assistant text.
    pub reply: String,
    /// Full conversation, including tool calls and results; pass back to `continue_run`.
    pub messages: Vec<Value>,
    /// Tool calls made, in order: (name, arguments, result or error).
    pub tool_calls: Vec<(String, Value, Result<Value, String>)>,
    /// Model requests made (each may include client-side retries).
    pub model_calls: u32,
    /// Time waiting for the model, in milliseconds.
    pub model_ms: u64,
    /// Time running tools, in milliseconds.
    pub tool_ms: u64,
}

pub struct Agent {
    client: Client,
    system: String,
    tools: HashMap<String, Tool>,
    pub max_steps: usize,
    /// Stop as soon as this tool succeeds; its `note_for_owner` argument is the reply.
    /// Saves the model call that would only write a summary.
    pub finish_on: Option<&'static str>,
}

impl Agent {
    pub fn new(client: Client, system: impl Into<String>, tools: Vec<Tool>) -> Self {
        Self {
            client,
            system: system.into(),
            tools: tools.into_iter().map(|t| (t.name.clone(), t)).collect(),
            max_steps: 10,
            finish_on: None,
        }
    }

    /// Groq answers 400 `tool_use_failed` when the model writes a malformed tool call.
    /// That is the model's mistake, not the request's, so the same call is retried.
    async fn chat_with_tool_retry(&self, body: &Value) -> Result<Value, client::Error> {
        let mut attempts = 0;
        loop {
            match self.client.chat(body.clone()).await {
                Err(client::Error::Api {
                    status: 400,
                    body: err,
                }) if err.contains("tool_use_failed") && attempts < TOOL_RETRIES => {
                    attempts += 1;
                }
                other => return other,
            }
        }
    }

    /// Start a conversation with one user message.
    pub async fn run(&self, user: &str) -> Result<Run, AgentError> {
        let messages = vec![
            json!({ "role": "system", "content": self.system }),
            json!({ "role": "user", "content": user }),
        ];
        self.continue_run(messages).await
    }

    /// Call the model, run requested tools, feed results back, until it answers without tools.
    pub async fn continue_run(&self, mut messages: Vec<Value>) -> Result<Run, AgentError> {
        // Sorted so the request prefix is identical across calls.
        let mut specs: Vec<&Tool> = self.tools.values().collect();
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        let specs: Vec<Value> = specs.iter().map(|t| t.spec()).collect();
        let mut tool_calls = Vec::new();
        let (mut model_calls, mut model_ms, mut tool_ms) = (0u32, 0u64, 0u64);
        let ms = |since: Instant| since.elapsed().as_millis() as u64;

        for _ in 0..self.max_steps {
            let mut body = json!({ "messages": messages });
            if !specs.is_empty() {
                body["tools"] = json!(specs);
                body["tool_choice"] = json!("auto");
            }
            let started = Instant::now();
            let resp = self.chat_with_tool_retry(&body).await?;
            model_calls += 1;
            model_ms += ms(started);
            let msg = resp
                .pointer("/choices/0/message")
                .cloned()
                .ok_or_else(|| AgentError::BadResponse(resp.clone()))?;
            let calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();
            let content = msg["content"].as_str().unwrap_or_default().to_owned();

            // Send back only standard fields; providers reject unknown ones (e.g. reasoning).
            let mut echo = json!({ "role": "assistant", "content": content });
            if !calls.is_empty() {
                echo["tool_calls"] = json!(calls);
            }
            messages.push(echo);

            if calls.is_empty() {
                return Ok(Run {
                    reply: content,
                    messages,
                    tool_calls,
                    model_calls,
                    model_ms,
                    tool_ms,
                });
            }

            // Run this reply's calls together (searches for every item at once), then
            // answer them in the order the model asked.
            let started = Instant::now();
            let results = futures_util::future::join_all(calls.iter().map(|call| async move {
                let id = call["id"].as_str().unwrap_or_default().to_owned();
                let name = call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default().to_owned();
                let raw = call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
                let (args, result) = match serde_json::from_str::<Value>(raw) {
                    Err(e) => (json!(raw), Err(format!("arguments are not valid JSON: {e}"))),
                    Ok(args) => {
                        let result = match self.tools.get(&name) {
                            Some(tool) => tool.call(args.clone()).await,
                            None => Err(format!("unknown tool `{name}`")),
                        };
                        (args, result)
                    }
                };
                (id, name, args, result)
            }))
            .await;
            tool_ms += ms(started);
            for (id, name, args, result) in results {
                let content = match &result {
                    Ok(v) => v.to_string(),
                    Err(e) => json!({ "error": e }).to_string(),
                };
                messages.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                tool_calls.push((name, args, result));
            }
            // This round's last call was the finishing tool and it worked: done.
            if let Some(finish) = self.finish_on
                && let Some((name, args, Ok(_))) = tool_calls.last()
                && name == finish
            {
                let reply = args["note_for_owner"].as_str().unwrap_or_default().trim().to_owned();
                return Ok(Run { reply, messages, tool_calls, model_calls, model_ms, tool_ms });
            }
        }
        Err(AgentError::TooManySteps(self.max_steps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{answer, mock_chat as mock};

    fn tool_call(id: &str, name: &str, args: &str) -> Value {
        json!({ "choices": [{ "message": { "role": "assistant", "content": null, "reasoning": "x",
            "tool_calls": [{ "id": id, "type": "function", "function": { "name": name, "arguments": args } }] } }] })
    }

    fn add_tool() -> Tool {
        Tool::new(
            "add",
            "Add two numbers",
            json!({ "type": "object", "properties": { "a": {"type": "number"}, "b": {"type": "number"} }, "required": ["a", "b"] }),
            |args| async move {
                let (a, b) = (args["a"].as_f64(), args["b"].as_f64());
                match (a, b) {
                    (Some(a), Some(b)) => Ok(json!(a + b)),
                    _ => Err("a and b must be numbers".into()),
                }
            },
        )
    }

    #[tokio::test]
    async fn runs_tool_and_returns_final_answer() {
        let (seen, client) = mock(vec![
            tool_call("c1", "add", r#"{"a":2,"b":3}"#),
            answer("5"),
        ])
        .await;
        let run = Agent::new(client, "sys", vec![add_tool()])
            .run("2+3?")
            .await
            .unwrap();

        assert_eq!(run.reply, "5");
        assert_eq!(run.tool_calls.len(), 1);
        assert_eq!(run.tool_calls[0].2, Ok(json!(5.0)));

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0]["tools"][0]["function"]["name"], "add");
        let second = seen[1]["messages"].as_array().unwrap();
        assert!(
            second[2].get("reasoning").is_none(),
            "non-standard fields must not be echoed"
        );
        assert_eq!(
            second[3],
            json!({ "role": "tool", "tool_call_id": "c1", "content": "5.0" })
        );
    }

    #[tokio::test]
    async fn bad_arguments_and_unknown_tool_go_back_to_model_as_errors() {
        let (seen, client) = mock(vec![
            tool_call("c1", "add", "{not json"),
            tool_call("c2", "nope", "{}"),
            answer("sorry"),
        ])
        .await;
        let run = Agent::new(client, "sys", vec![add_tool()])
            .run("hi")
            .await
            .unwrap();

        assert_eq!(run.reply, "sorry");
        assert!(
            run.tool_calls[0]
                .2
                .as_ref()
                .unwrap_err()
                .contains("not valid JSON")
        );
        assert!(
            run.tool_calls[1]
                .2
                .as_ref()
                .unwrap_err()
                .contains("unknown tool")
        );
        let msgs = seen.lock().unwrap()[2]["messages"]
            .as_array()
            .unwrap()
            .clone();
        assert!(msgs[3]["content"].as_str().unwrap().contains("error"));
    }

    #[tokio::test]
    async fn stops_after_max_steps() {
        let (_, client) = mock(vec![tool_call("c", "add", r#"{"a":1,"b":1}"#)]).await;
        let mut agent = Agent::new(client, "sys", vec![add_tool()]);
        agent.max_steps = 3;
        assert!(matches!(
            agent.run("loop").await,
            Err(AgentError::TooManySteps(3))
        ));
    }

    #[tokio::test]
    async fn malformed_tool_call_from_groq_is_retried() {
        use crate::test_util::status;
        let (seen, client) = mock(vec![
            status(400, "tool_use_failed"),
            tool_call("c1", "add", r#"{"a":1,"b":2}"#),
            answer("3"),
        ])
        .await;
        let run = Agent::new(client, "sys", vec![add_tool()])
            .run("1+2?")
            .await
            .unwrap();
        assert_eq!(run.reply, "3");
        assert_eq!(seen.lock().unwrap().len(), 3);

        // Gives up after the retries; other 400s are not retried.
        let (seen, client) = mock(vec![status(400, "tool_use_failed")]).await;
        let err = Agent::new(client, "sys", vec![add_tool()])
            .run("x")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AgentError::Client(client::Error::Api { status: 400, .. })
        ));
        assert_eq!(seen.lock().unwrap().len(), 3);
        let (seen, client) = mock(vec![status(400, "invalid_request_error")]).await;
        assert!(
            Agent::new(client, "sys", vec![add_tool()])
                .run("x")
                .await
                .is_err()
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn run_reports_model_calls_and_timings() {
        let slow = Tool::new("slow", "waits", json!({ "type": "object" }), |_| async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            Ok(json!("done"))
        });
        let (_, client) = mock(vec![tool_call("c1", "slow", "{}"), answer("ok")]).await;
        let run = Agent::new(client, "sys", vec![slow])
            .run("go")
            .await
            .unwrap();
        assert_eq!(run.model_calls, 2);
        assert!(run.tool_ms >= 30, "tool time {}", run.tool_ms);
    }
}
