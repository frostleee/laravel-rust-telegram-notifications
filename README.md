# Laravel Rust Telegram Notifications

Send Telegram alerts from Laravel Rust using the same notification API as the built-in Slack channel. Deliver immediately with `.send()` or hand off to a Laravel worker with `.queue()`.

**Requires:** Rust 1.99+ and Laravel Rust beta `0.1.4`.

## Quick start

### 1. Add the dependency

Add the following to your application's `Cargo.toml`, adjusting the path to your checkout. If your application already declares `laravel`, keep its entry and features, and pin the version to `=0.1.4`.

```toml
[dependencies]
laravel = { package = "laravel-rust", version = "=0.1.4" }
telegram_notifications = { package = "laravel-rust-telegram-notifications", path = "../laravel-rust-telegram-notifications" }
```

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

## Delivery notes

- Plain text only, 1–4,096 Unicode characters. No Markdown parsing or attachments.
- Permanent errors such as an inaccessible chat are not retried. After a temporary failure, a retry can produce a duplicate if Telegram already accepted the first request.
- On HTTP `429`, the channel waits for Telegram's `retry_after` in the worker before returning a retryable error. A long wait can hit Laravel's job timeout.
- Verified against the live Telegram Bot API for both direct delivery and a separate SQLite queue worker.

## Development

See [the full example](examples/notification.rs). Run `cargo check --locked --example notification` to compile it or `cargo test --locked --all-targets` to run the tests. Neither command needs a real bot token.

## License

[MIT](LICENSE)
