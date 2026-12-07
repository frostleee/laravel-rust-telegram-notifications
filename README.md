# Laravel Rust Telegram Notifications

[![crates.io](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fcrates.io%2Fapi%2Fv1%2Fcrates%2Flaravel-rust-telegram-notifications&query=%24.crate.max_stable_version&label=crates.io)](https://crates.io/crates/laravel-rust-telegram-notifications)
[![GitHub CI](https://github.com/frostleee/laravel-rust-telegram-notifications/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/frostleee/laravel-rust-telegram-notifications/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](https://github.com/frostleee/laravel-rust-telegram-notifications/blob/main/LICENSE)

Send Telegram alerts from Laravel Rust using the same notification API as the built-in Slack channel. Deliver immediately with `.send()` or hand off to a Laravel worker with `.queue()`.

**Requires:** Rust 1.99+ and Laravel Rust beta `0.1.4`.

## Quick start

### 1. Add the dependency

From your Laravel Rust application's directory, run:

```sh
cargo add laravel-rust-telegram-notifications --rename telegram_notifications
```

The `--rename` flag makes the dependency available as `telegram_notifications` in Rust code, matching the examples below. Keep your existing `laravel` dependency and its features, and set its version requirement to `=0.1.4`.

### 2. Configure a Telegram bot

Create a bot with [@BotFather](https://t.me/BotFather) and set `TELEGRAM_BOT_TOKEN` in your app's environment or secret manager. Add the configuration while building your Laravel application, before `.create()`:

```rust
.with_config(|config, env| {
    config.set(telegram_notifications::TelegramConfig::new(
        env.get::<String>("TELEGRAM_BOT_TOKEN").unwrap_or_default(),
    ));
})
```

Use the target Telegram chat ID as a string. For a private chat, have the recipient start the bot first. For a group, add the bot and allow it to send messages. For a channel, grant it posting rights.

### 3. Send your first notification

```rust
use laravel::notification;
use laravel::notification::Receives;
use telegram_notifications::{Telegram, TelegramMessage};

pub struct User {
    pub telegram_chat_id: Option<String>,
}

impl Receives<Telegram> for User {
    fn route(&self) -> Option<String> {
        self.telegram_chat_id.clone()
    }
}

pub struct InvoicePaid {
    pub invoice_id: i64,
}

#[notification]
impl InvoicePaid {
    #[via(Telegram)]
    fn telegram(&self, _user: &User) -> TelegramMessage {
        TelegramMessage::text(format!("Invoice #{} has been paid.", self.invoice_id))
    }
}

pub async fn send_invoice_paid(user: &User) -> laravel::Result<()> {
    notification::to(user)
        .send(InvoicePaid { invoice_id: 42 })
        .await
}
```

Call `send_invoice_paid(&user)` from a handler or job. If `telegram_chat_id` is `None`, Laravel skips this channel for that recipient.

## MarkdownV2 formatting

Plain text is still the default: `TelegramMessage::text("*literal text*")` sends the asterisks literally and omits `parse_mode`. Opt in to Telegram's [MarkdownV2 syntax](https://core.telegram.org/bots/api#markdownv2-style) with `TelegramMessage::markdown_v2(...)`:

```rust
use telegram_notifications::{TelegramMessage, escape_markdown_v2};

let customer = escape_markdown_v2("Acme_Inc.");
let message = TelegramMessage::markdown_v2(format!("*Invoice paid*\nCustomer: {customer}"));
```

Return this message from the same `#[via(Telegram)]` notification method. Both `.send()` and `.queue()` preserve the formatting mode. The text is sent unchanged with `parse_mode: "MarkdownV2"`; this does not convert CommonMark, GitHub Markdown, or Telegram's legacy `Markdown` syntax. For example, Telegram uses `*bold*`, `_italic_`, and `[label](https://example.com)`.

`escape_markdown_v2` escapes backslashes and the reserved punctuation ``_ * [ ] ( ) ~ ` > # + - = | { } . !``, preserving Unicode and newlines. Use it once for dynamic literal text inserted into ordinary text or emphasis. Do not escape the complete formatted template, because that would turn its markup into literal characters. The helper is not idempotent and is not intended for code/preformatted content or link destinations: code/preformatted content must escape backslashes and backticks; link destinations must escape backslashes and closing parentheses.

The local limit of 1–4096 Unicode characters applies to the source string, including markup and escape characters. This is deliberately conservative: some longer sources that render to 4096 characters would be rejected locally. The package does not parse or validate Markdown syntax or compute rendered length. Telegram performs those checks; an invalid entity response is a permanent refusal with the same safe error handling as other HTTP 400 errors. It is not retried as plain text.

See [examples/markdown.rs](examples/markdown.rs) for a compilable notification example. Running it only builds configuration and does not send messages.

### Existing queued notifications

New workers accept older messages containing only `text` and deliver them as plain text. Plain messages keep their original serialized representation; the new optional `parse_mode` field is omitted. The channel job name remains `telegram`, and tokens still come only from configuration at delivery time.

Upgrade all workers before producers begin queueing MarkdownV2 messages. Older workers do not support the formatting field and may display raw markup as plain text. Drain MarkdownV2 jobs before downgrading workers.

## Queue delivery

With a persistent Laravel [queue connection](https://laravel.com/rust/docs/queues), replace `.send()` with:

```rust
notification::to(user)
    .queue(InvoicePaid { invoice_id: 42 })
    .on_queue("notifications")
    .await?;
```

Start a worker for that queue:

```sh
laravel queue:work --queue=notifications
```

The app and worker need the same application encryption key and queue storage. Configure `TELEGRAM_BOT_TOKEN` on both. The bot token is read from configuration at delivery time and is not stored in the job.


## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --doc
cargo package --locked
```

Tests use fake credentials and local HTTP, never a real bot. They cover plain-text defaults, MarkdownV2 request JSON, escaping, serialization round trips, safe permanent formatting errors, and separate-process SQLite workers consuming both MarkdownV2 jobs and an explicitly constructed old-format encrypted payload. Existing tests also cover 429 delays, permanent failures, secret redaction, and validation.

No live Telegram rendering or permissions are checked. The beta's existing queue behavior still applies: three attempts, 10/60-second backoff, and a 60-second default job timeout. A 429 waits inside the channel for `retry_after` before returning a transient error; a long wait can be interrupted by that timeout. Delivery is not exactly once: uncertain transport outcomes and retries can duplicate messages.
