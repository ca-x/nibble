//! Assistant chat backed by the instance-wide AI provider.
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde::{Deserialize, Serialize};

use crate::{
    App, ai_settings,
    error::{Error, Result as AppResult},
};

const MAX_MESSAGES: usize = 20;
const MAX_MESSAGE_BYTES: usize = 8 * 1024;
const MAX_OUTPUT_TOKENS: u32 = 2_048;
const INSTRUCTIONS: &str = "You are the Nibble assistant. Nibble hosts code snippets. \
Answer briefly and concretely in the language of the user's message. \
When you show code, use fenced code blocks.";

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/assistant/chat", post(chat))
}

#[derive(Deserialize)]
struct Turn {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatRequest {
    #[serde(default)]
    messages: Vec<Turn>,
}

#[derive(Serialize)]
struct ChatReply {
    text: String,
}

/// Coarse provider failures only: never surface keys, addresses or response bodies.
fn chat_error(error: &aimux_core::error::AiMuxError) -> Error {
    match error.status_code() {
        Some(401 | 403) => Error::bad("The AI provider rejected the API key"),
        Some(429) => Error::bad("The AI provider rate limit was reached"),
        Some(_) => Error::upstream("The AI provider returned an error"),
        None => Error::upstream("The AI provider is unreachable"),
    }
}

fn conversation(turns: &[Turn]) -> AppResult<Vec<aimux_core::message::ModelMessage>> {
    if turns.is_empty() {
        return Err(Error::bad("Send a message first"));
    }
    if turns.len() > MAX_MESSAGES {
        return Err(Error::bad("This conversation is too long"));
    }
    let mut messages = Vec::with_capacity(turns.len());
    for turn in turns {
        let content = turn.content.trim();
        if content.is_empty() {
            return Err(Error::bad("Send a message first"));
        }
        if content.len() > MAX_MESSAGE_BYTES {
            return Err(Error::bad("This message is too long"));
        }
        messages.push(match turn.role.as_str() {
            "user" => aimux_core::message::ModelMessage::user(content),
            "assistant" => aimux_core::message::ModelMessage::assistant(content),
            _ => return Err(Error::bad("Unsupported message role")),
        });
    }
    if turns.last().is_some_and(|turn| turn.role != "user") {
        return Err(Error::bad("Send a message first"));
    }
    Ok(messages)
}

async fn chat(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<ChatRequest>,
) -> AppResult<Json<ChatReply>> {
    let user = crate::auth::require(&app, &headers).await?;
    user.allow("read")?;
    let messages = conversation(&input.messages)?;
    let saved = ai_settings::current(&app.db).await?;
    let provider = ai_settings::provider(&app.config, &saved)?
        .ok_or_else(|| Error::bad("Set an AI provider in the AI settings first"))?;
    let model_id = saved
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::bad("Choose an AI model in the AI settings first"))?;
    // Never fall back to process environment variables for the key.
    let api_key = provider.api_key.or_else(|| {
        crate::gists::KEYLESS_PROVIDERS
            .contains(&provider.name.as_str())
            .then(String::new)
    });
    let client = aimux_providers::create_provider(
        &provider.name,
        aimux_providers::PresetSettings {
            api_key: api_key.map(Into::into),
            base_url: provider.base_url,
            ..Default::default()
        },
    )
    .map_err(|_| Error::bad("Unsupported AI provider"))?;
    let model = client
        .language_model(model_id)
        .map_err(|_| Error::bad("The chosen AI model is unavailable"))?;
    let options = aimux_core::generate::GenerateTextOptions {
        instructions: Some(INSTRUCTIONS.to_owned()),
        max_output_tokens: Some(MAX_OUTPUT_TOKENS),
        max_retries: Some(0),
        timeout: Some(aimux_core::options::TimeoutConfiguration {
            total_ms: Some(60_000),
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = aimux_core::generate::generate_text(
        model.as_ref(),
        aimux_core::message::ModelPrompt::Messages(messages),
        options,
    )
    .await
    .map_err(|error| chat_error(&error))?;
    let text = result.text().trim().to_owned();
    if text.is_empty() {
        return Err(Error::upstream("The AI provider returned an empty answer"));
    }
    Ok(Json(ChatReply { text }))
}
