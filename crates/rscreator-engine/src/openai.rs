use std::{env, io::Read, time::Duration};

use serde::{Deserialize, Serialize};
use ureq::{Agent, AgentBuilder};

use crate::{EngineError, SpeechRequest, SpeechSynthesizer, TranslationRequest, Translator};

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_TRANSLATION_MODEL: &str = "gpt-4o-mini";

#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    agent: Agent,
    api_key: Option<String>,
    base_url: String,
}

impl OpenAiProvider {
    pub fn from_env() -> Result<Self, EngineError> {
        Self::new(
            env::var("OPENAI_API_KEY")
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            env::var("OPENAI_BASE_URL").unwrap_or_else(|_| DEFAULT_OPENAI_BASE_URL.to_owned()),
        )
    }

    pub fn with_api_key(api_key: impl Into<String>) -> Result<Self, EngineError> {
        Self::new(
            Some(api_key.into()).filter(|value| !value.trim().is_empty()),
            DEFAULT_OPENAI_BASE_URL.to_owned(),
        )
    }

    pub fn with_api_key_and_base_url(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<Self, EngineError> {
        Self::new(
            Some(api_key.into()).filter(|value| !value.trim().is_empty()),
            base_url.into(),
        )
    }

    fn new(api_key: Option<String>, base_url: String) -> Result<Self, EngineError> {
        let agent = AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(120))
            .timeout_write(Duration::from_secs(120))
            .user_agent(&format!("rscreator/{}", env!("CARGO_PKG_VERSION")))
            .build();

        let base_url = base_url.trim().trim_end_matches('/').to_owned();
        if base_url.is_empty() {
            return Err(EngineError::Provider {
                kind: "openai",
                message: "OpenAI base URL cannot be empty".to_owned(),
            });
        }

        Ok(Self {
            agent,
            api_key,
            base_url,
        })
    }

    fn api_key(&self, kind: &'static str) -> Result<&str, EngineError> {
        self.api_key
            .as_deref()
            .ok_or_else(|| EngineError::Provider {
                kind,
                message: "OPENAI_API_KEY is not set".to_owned(),
            })
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }
}

impl Translator for OpenAiProvider {
    fn translate(&self, request: &TranslationRequest) -> Result<String, EngineError> {
        let payload = ChatCompletionRequest {
            model: request
                .model
                .as_deref()
                .filter(|model| !model.trim().is_empty())
                .unwrap_or(DEFAULT_TRANSLATION_MODEL)
                .to_owned(),
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: "You translate slideshow narration into the requested language. Return only the translated narration, preserving meaning, tone, punctuation, and line breaks.".to_owned(),
                },
                ChatMessage {
                    role: "user",
                    content: format!(
                        "Target language: {}\n\nText:\n{}",
                        request.target_language.as_str(),
                        request.text
                    ),
                },
            ],
            temperature: 0.0,
        };

        let response = self
            .agent
            .post(&self.endpoint("chat/completions"))
            .set(
                "Authorization",
                &format!("Bearer {}", self.api_key("translation")?),
            )
            .send_json(&payload);

        let response = match response {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                return Err(EngineError::Provider {
                    kind: "translation",
                    message: format!("OpenAI returned {status}: {}", body.trim()),
                });
            }
            Err(ureq::Error::Transport(error)) => {
                return Err(EngineError::Provider {
                    kind: "translation",
                    message: format!("request failed: {error}"),
                });
            }
        };

        let response: ChatCompletionResponse =
            response
                .into_json()
                .map_err(|error| EngineError::Provider {
                    kind: "translation",
                    message: format!("failed to decode response: {error}"),
                })?;

        let translated = response
            .choices
            .into_iter()
            .next()
            .map(|choice| choice.message.content.trim().to_owned())
            .filter(|content| !content.is_empty())
            .ok_or_else(|| EngineError::Provider {
                kind: "translation",
                message: "OpenAI returned no translated text".to_owned(),
            })?;

        Ok(translated)
    }
}

impl SpeechSynthesizer for OpenAiProvider {
    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>, EngineError> {
        let payload = SpeechSynthesisRequest {
            model: request.model.as_str(),
            voice: request.voice.as_str(),
            input: request.text.as_str(),
            speed: request.speed.as_f32(),
            response_format: "mp3",
        };

        let response = self
            .agent
            .post(&self.endpoint("audio/speech"))
            .set(
                "Authorization",
                &format!("Bearer {}", self.api_key("speech")?),
            )
            .send_json(&payload);

        let response = match response {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                return Err(EngineError::Provider {
                    kind: "speech",
                    message: format!("OpenAI returned {status}: {}", body.trim()),
                });
            }
            Err(ureq::Error::Transport(error)) => {
                return Err(EngineError::Provider {
                    kind: "speech",
                    message: format!("request failed: {error}"),
                });
            }
        };

        let mut audio = Vec::new();
        response
            .into_reader()
            .read_to_end(&mut audio)
            .map_err(|error| EngineError::Provider {
                kind: "speech",
                message: format!("failed to read audio response: {error}"),
            })?;

        Ok(audio)
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct ChatMessage {
    role: &'static str,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessageResponse,
}

#[derive(Debug, Deserialize)]
struct ChatMessageResponse {
    content: String,
}

#[derive(Debug, Serialize)]
struct SpeechSynthesisRequest<'a> {
    model: &'a str,
    voice: &'a str,
    input: &'a str,
    speed: f32,
    response_format: &'a str,
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use rscreator_core::{LanguageTag, SpeechSpeed};

    use super::OpenAiProvider;
    use crate::{EngineError, SpeechRequest, SpeechSynthesizer, TranslationRequest, Translator};

    #[test]
    fn translation_uses_default_model_and_trims_content() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/chat/completions")
                .header("authorization", "Bearer test-key")
                .body_contains("\"model\":\"gpt-4o-mini\"")
                .body_contains("Target language: fr")
                .body_contains("hello world");
            then.status(200).json_body_obj(&json!({
                "choices": [
                    { "message": { "content": " bonjour le monde \n" } }
                ]
            }));
        });

        let provider = OpenAiProvider::with_api_key_and_base_url("test-key", server.base_url())
            .expect("provider");
        let translated = provider
            .translate(&TranslationRequest {
                text: "hello world".to_owned(),
                target_language: LanguageTag::new("fr").expect("language"),
                model: None,
            })
            .expect("translate");

        assert_eq!(translated, "bonjour le monde");
        mock.assert();
    }

    #[test]
    fn translation_uses_request_model_override() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/chat/completions")
                .body_contains("\"model\":\"gpt-4.1-mini\"");
            then.status(200).json_body_obj(&json!({
                "choices": [
                    { "message": { "content": "ciao" } }
                ]
            }));
        });

        let provider = OpenAiProvider::with_api_key_and_base_url("test-key", server.base_url())
            .expect("provider");
        let translated = provider
            .translate(&TranslationRequest {
                text: "hello".to_owned(),
                target_language: LanguageTag::new("it").expect("language"),
                model: Some("gpt-4.1-mini".to_owned()),
            })
            .expect("translate");

        assert_eq!(translated, "ciao");
        mock.assert();
    }

    #[test]
    fn speech_uses_requested_model_and_voice() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/audio/speech")
                .header("authorization", "Bearer test-key")
                .body_contains("\"model\":\"tts-1-hd\"")
                .body_contains("\"voice\":\"alloy\"")
                .body_contains("\"speed\":1.25")
                .body_contains("\"response_format\":\"mp3\"")
                .body_contains("hello there");
            then.status(200).body(vec![1_u8, 2, 3, 4]);
        });

        let provider = OpenAiProvider::with_api_key_and_base_url("test-key", server.base_url())
            .expect("provider");
        let audio = provider
            .synthesize(&SpeechRequest {
                text: "hello there".to_owned(),
                language: LanguageTag::new("en").expect("language"),
                model: "tts-1-hd".to_owned(),
                voice: "alloy".to_owned(),
                speed: SpeechSpeed::new(1.25).expect("speed"),
            })
            .expect("synthesize");

        assert_eq!(audio, vec![1, 2, 3, 4]);
        mock.assert();
    }

    #[test]
    fn missing_api_key_surfaces_clear_error() {
        let provider =
            OpenAiProvider::with_api_key_and_base_url("", "http://localhost").expect("provider");

        let error = provider
            .translate(&TranslationRequest {
                text: "hello".to_owned(),
                target_language: LanguageTag::new("fr").expect("language"),
                model: None,
            })
            .expect_err("missing key should fail");

        match error {
            EngineError::Provider { kind, message } => {
                assert_eq!(kind, "translation");
                assert!(message.contains("OPENAI_API_KEY"));
            }
            other => panic!("unexpected error: {other}"),
        }
    }
}
