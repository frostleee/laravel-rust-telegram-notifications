//! Telegram's `sendMessage` channel for Laravel Rust, with opt-in MarkdownV2.
//!
//! See the README for configuration, queued delivery, and beta API limitations.

use laravel::notification;
use laravel_queue::queue::delivery::Refused;
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};
use tracing::instrument::WithSubscriber;

/// A package notification channel. Its stable queued job name is `telegram`.
#[derive(Clone, Copy, Debug)]
pub struct Telegram;

/// A plain-text or MarkdownV2 message. The credential is never serialized here.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TelegramMessage {
    text: String,
    // Older queued messages contain only text. Keep that representation for plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parse_mode: Option<ParseMode>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum ParseMode {
    MarkdownV2,
}

impl TelegramMessage {
    /// Construct a plain-text message (1–4096 Unicode characters).
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            parse_mode: None,
        }
    }

    /// Construct a message using Telegram's MarkdownV2 syntax, passed through unchanged.
    ///
    /// Escape dynamic text with [`escape_markdown_v2`] when inserting it into ordinary
    /// text or emphasis. Code and link destinations have different escaping rules.
    /// The local 4096-character limit applies to the source, including markup and escapes;
    /// Telegram validates the syntax and the rendered message length.
    pub fn markdown_v2(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            parse_mode: Some(ParseMode::MarkdownV2),
        }
    }
}

/// Escape literal text for ordinary MarkdownV2 text and emphasis contexts.
///
/// This escapes backslashes and all reserved MarkdownV2 punctuation, preserving Unicode
/// and newlines. It is not a Markdown converter and is not idempotent. Do not apply it to
/// an entire formatted template, code/preformatted content, or a link destination: those
/// contexts have different escaping rules.
///
/// ```
/// use telegram_notifications::{TelegramMessage, escape_markdown_v2};
/// let name = escape_markdown_v2("Acme_Inc.");
/// let message = TelegramMessage::markdown_v2(format!("*Paid*: {name}"));
/// ```
pub fn escape_markdown_v2(text: impl AsRef<str>) -> String {
    let mut escaped = String::new();
    for character in text.as_ref().chars() {
        if r"\_*[]()~`>#+-=|{}.!".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

impl fmt::Debug for TelegramMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TelegramMessage { text: [REDACTED] }")
    }
}

/// Application configuration, read again when a worker delivers a queued message.
///
/// Register with `config.set(TelegramConfig::new(token))` in `with_config`.
/// This type intentionally does not implement serialization.
#[derive(Clone)]
pub struct TelegramConfig {
    token: String,
    #[cfg(test)]
    endpoint: Option<String>,
}

impl TelegramConfig {
    /// Keep the credential in application configuration, never in a route or message.
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            #[cfg(test)]
            endpoint: None,
        }
    }
}

impl fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TelegramConfig { token: [REDACTED] }")
    }
}

#[derive(Serialize)]
struct SendMessage<'a> {
    chat_id: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_mode: Option<ParseMode>,
}

// Ignore Telegram's free-form description and result: either may echo sensitive input.
#[derive(Deserialize)]
struct Envelope {
    ok: bool,
    error_code: Option<u16>,
    parameters: Option<Parameters>,
}

#[derive(Deserialize)]
struct Parameters {
    retry_after: Option<u32>,
}

#[notification::channel(name = "telegram")]
impl Telegram {
    async fn send(chat_id: String, message: TelegramMessage) -> laravel::Result<()> {
        Self::check(&message)?;
        if chat_id.trim().is_empty() {
            return Err(Refused("Telegram: empty chat_id".into()).into());
        }
        let config = laravel::config();
        let config = config.get::<TelegramConfig>().ok_or_else(|| {
            laravel::Error::from(Refused("Telegram: missing bot configuration".into()))
        })?;
        // Restrict the token to Telegram's token alphabet before inserting it into a path.
        if config.token.is_empty()
            || !config
                .token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b":_-".contains(&c))
        {
            return Err(
                Refused("Telegram: missing or invalid bot token configuration".into()).into(),
            );
        }
        let url = format!("https://api.telegram.org/bot{}/sendMessage", config.token);
        #[cfg(test)]
        let url = config.endpoint.clone().unwrap_or(url);

        // Laravel's HTTP tracing includes URL paths, where Telegram puts its token.
        // Use a private client and suppress transport tracing for the complete future.
        // Never attach a reqwest error as a source: it may retain the credential URL.
        async {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(30))
                .connect_timeout(Duration::from_secs(10))
                .build()
                .map_err(|_| laravel::abort_with(500, "Telegram: HTTP client unavailable"))?;
            let response = client
                .post(url)
                .json(&SendMessage {
                    chat_id: &chat_id,
                    text: &message.text,
                    parse_mode: message.parse_mode,
                })
                .send()
                .await
                .map_err(|_| {
                    laravel::abort_with(500, "Telegram: transport failure; delivery status unknown")
                })?;
            let status = response.status().as_u16();
            // Bound provider input. Do not retain the body or expose decoding errors.
            let mut response = response;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| {
                laravel::abort_with(
                    500,
                    "Telegram: response read failure; delivery status unknown",
                )
            })? {
                if body.len() + chunk.len() > 65_536 {
                    return Err(laravel::abort_with(
                        500,
                        "Telegram: oversized response; delivery status unknown",
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            let envelope = serde_json::from_slice::<Envelope>(&body).ok();
            if (200..300).contains(&status) && envelope.as_ref().is_some_and(|e| e.ok) {
                return Ok(());
            }
            let code = envelope
                .as_ref()
                .and_then(|e| e.error_code)
                .unwrap_or(status);
            if status == 429 || code == 429 {
                let seconds = envelope
                    .and_then(|e| e.parameters)
                    .and_then(|p| p.retry_after)
                    .unwrap_or(1);
                // Package-channel send has no Attempt argument. Wait here before handing the
                // failure to beta's delivery wrapper; it then adds its own retry backoff.
                tokio::time::sleep(Duration::from_secs(u64::from(seconds))).await;
                return Err(laravel::abort_with(
                    500,
                    format!("Telegram: rate limited (retry_after={seconds}s)"),
                ));
            }
            if permanent(status) || permanent(code) {
                return Err(Refused(format!("Telegram: request refused (code={code})")).into());
            }
            Err(laravel::abort_with(
                500,
                format!(
                    "Telegram: invalid or temporary response (code={code}); delivery status unknown"
                ),
            ))
        }
        .with_subscriber(tracing::subscriber::NoSubscriber::default())
        .await
    }

    fn check(message: &TelegramMessage) -> laravel::Result<()> {
        let length = message.text.chars().count();
        if !(1..=4096).contains(&length) {
            return Err(Refused("Telegram: text must contain 1 to 4096 characters".into()).into());
        }
        Ok(())
    }
}

fn permanent(code: u16) -> bool {
    (400..500).contains(&code) && !matches!(code, 408 | 409 | 429)
}

#[cfg(test)]
mod tests;
