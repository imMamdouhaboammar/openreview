use crate::error::{AppError, Result};
use crate::llm::traits::LlmProvider;
use crate::llm::types::{
    ChatMessage, CompletionStatus, LlmResponse, MessageRole, ToolCall, ToolDefinition,
};

/// Map a Gemini candidate `finishReason` onto the shared completion outcome.
fn completion_status(finish_reason: Option<&str>) -> CompletionStatus {
    match finish_reason {
        Some("STOP") | Some("FINISH_REASON_UNSPECIFIED") | None => CompletionStatus::Complete,
        Some(other) => CompletionStatus::Incomplete(other.to_string()),
    }
}
use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tracing::debug;

pub struct GeminiProvider {
    client: reqwest::Client,
    api_key: String,
    model: String,
    custom_base_url: Option<String>,
}

impl GeminiProvider {
    pub fn new(api_key: String, model: String) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let client = crate::llm::http::HttpDeadlines::from_env()?.client(headers, false)?;

        Ok(Self {
            client,
            api_key,
            model,
            custom_base_url: None,
        })
    }

    /// OpenCode's custom gateway takes a bearer key and a native Gemini path,
    /// never a Google API key in the request URL.
    pub fn with_opencode_custom(mut self, base_url: String) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", self.api_key))
                .map_err(|error| AppError::Config(error.to_string()))?,
        );
        self.client = crate::llm::http::HttpDeadlines::from_env()?.client(headers, true)?;
        self.custom_base_url = Some(base_url);
        Ok(self)
    }
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    async fn complete(
        &self,
        system: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<LlmResponse> {
        let url = if let Some(base) = &self.custom_base_url {
            format!("{base}/models/{}:generateContent", self.model)
        } else {
            format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
                self.model, self.api_key
            )
        };

        let mut contents: Vec<Value> = Vec::new();
        let mut pending_function_responses: Vec<Value> = Vec::new();

        for msg in messages {
            // One Gemini model turn may request several tools in parallel.
            // Their results belong to a single user content with one part per call.
            // Flush before any non-tool message to preserve conversation boundaries.
            if msg.role != MessageRole::Tool && !pending_function_responses.is_empty() {
                contents.push(json!({
                    "role": "user",
                    "parts": std::mem::take(&mut pending_function_responses)
                }));
            }
            match msg.role {
                MessageRole::User => {
                    contents.push(json!({
                        "role": "user",
                        "parts": [{ "text": msg.content }]
                    }));
                }
                MessageRole::Assistant => {
                    let mut parts = Vec::new();
                    if !msg.content.is_empty() {
                        parts.push(json!({ "text": msg.content }));
                    }
                    for tc in &msg.tool_calls {
                        let mut part = json!({
                            "functionCall": {
                                "name": tc.name,
                                "args": tc.arguments
                            }
                        });
                        // Gemini thinking models require the exact opaque signature
                        // from each original functionCall part on subsequent turns.
                        if let Some(signature) = &tc.thought_signature {
                            part["thoughtSignature"] = json!(signature);
                        }
                        parts.push(part);
                    }
                    contents.push(json!({
                        "role": "model",
                        "parts": parts
                    }));
                }
                MessageRole::Tool => {
                    let function_name = msg
                        .tool_call_id
                        .as_deref()
                        .and_then(|call_id| {
                            messages
                                .iter()
                                .rev()
                                .flat_map(|previous| previous.tool_calls.iter())
                                .find(|call| call.id == call_id)
                        })
                        .map(|call| call.name.as_str())
                        .unwrap_or("tool_result");
                    // Function responses use the original function name, not
                    // an internal tool-call ID. Keep parallel results as parts
                    // of the same user content rather than separate messages.
                    pending_function_responses.push(json!({
                        "functionResponse": {
                            "name": function_name,
                            "response": { "output": msg.content }
                        }
                    }));
                }
                MessageRole::System => {}
            }
        }
        if !pending_function_responses.is_empty() {
            contents.push(json!({
                "role": "user",
                "parts": pending_function_responses
            }));
        }

        let mut body = json!({
            "contents": contents,
        });

        if !system.is_empty() {
            body["systemInstruction"] = json!({
                "parts": [{ "text": system }]
            });
        }

        if !tools.is_empty() {
            let decls: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    })
                })
                .collect();
            body["tools"] = json!([{ "functionDeclarations": decls }]);
        } else {
            // Omitting function declarations does not reliably terminate
            // native Gemini tool loops when prior turns contain functionCall
            // parts. The caller explicitly supplied no available tools (as
            // on a bounded Review's final turn): prohibit new calls.
            body["toolConfig"] = json!({
                "functionCallingConfig": { "mode": "NONE" }
            });
        }

        debug!("Dispatching Google Gemini completion request");

        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Llm(format!("Gemini network error: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AppError::Llm(format!(
                "Gemini API error ({status}): {text}"
            )));
        }

        let json_resp: Value = resp
            .json()
            .await
            .map_err(|e| AppError::Llm(format!("Gemini JSON parse error: {e}")))?;

        let candidate = json_resp["candidates"]
            .get(0)
            .ok_or_else(|| AppError::Llm("No candidate in Gemini response".to_string()))?;

        let mut text_output = String::new();
        let mut tool_calls = Vec::new();

        if let Some(parts) = candidate["content"]["parts"].as_array() {
            for (idx, part) in parts.iter().enumerate() {
                if let Some(t) = part["text"].as_str() {
                    text_output.push_str(t);
                }
                if let Some(fc) = part.get("functionCall") {
                    let name = fc["name"].as_str().unwrap_or_default().to_string();
                    let arguments = fc.get("args").cloned().unwrap_or(json!({}));
                    let id = format!("call_{}_{idx}", name);
                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                        thought_signature: part["thoughtSignature"].as_str().map(str::to_owned),
                    });
                }
            }
        }

        let input_tokens = json_resp["usageMetadata"]["promptTokenCount"]
            .as_u64()
            .unwrap_or(0) as usize;
        let output_tokens = json_resp["usageMetadata"]["candidatesTokenCount"]
            .as_u64()
            .unwrap_or(0) as usize;

        Ok(LlmResponse {
            content: if text_output.is_empty() {
                None
            } else {
                Some(text_output)
            },
            tool_calls,
            input_tokens,
            output_tokens,
            completion: completion_status(candidate["finishReason"].as_str()),
        })
    }

    fn model_name(&self) -> &str {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_stop_finish_reasons_are_incomplete() {
        for reason in ["MAX_TOKENS", "SAFETY", "RECITATION"] {
            assert_eq!(
                completion_status(Some(reason)),
                CompletionStatus::Incomplete(reason.into())
            );
        }
        assert_eq!(completion_status(Some("STOP")), CompletionStatus::Complete);
        assert_eq!(completion_status(None), CompletionStatus::Complete);
    }
}
