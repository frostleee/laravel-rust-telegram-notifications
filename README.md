# Laravel Rust Telegram Notifications

[![crates.io](https://img.shields.io/crates/d/laravel-rust-telegram-notifications?label=crates.io)](https://crates.io/crates/laravel-rust-telegram-notifications)
[![GitHub CI](https://github.com/frostleee/laravel-rust-telegram-notifications/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/frostleee/laravel-rust-telegram-notifications/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](https://github.com/frostleee/laravel-rust-telegram-notifications/blob/main/LICENSE)
[![Version](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fcrates.io%2Fapi%2Fv1%2Fcrates%2Flaravel-rust-telegram-notifications&query=%24.crate.max_stable_version&label=version)](https://crates.io/crates/laravel-rust-telegram-notifications/versions)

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
