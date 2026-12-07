//! Compile this example with `cargo check --example markdown`.
//! The entry point builds configuration only; it never sends a Telegram message.
use laravel::notification;
use laravel::notification::Receives;
use telegram_notifications::{Telegram, TelegramConfig, TelegramMessage, escape_markdown_v2};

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
        let invoice = escape_markdown_v2(format!("#{}", self.invoice_id));
        TelegramMessage::markdown_v2(format!("*Invoice paid*\nInvoice: {invoice}"))
    }
}

/// Call from your application's context to deliver immediately.
pub async fn send(user: &User) -> laravel::Result<()> {
    notification::to(user)
        .send(InvoicePaid { invoice_id: 42 })
        .await
}

/// Call from your application's context to persist a delivery job.
pub async fn queue(user: &User) -> laravel::Result<()> {
    notification::to(user)
        .queue(InvoicePaid { invoice_id: 42 })
        .on_queue("notifications")
        .await
}

fn main() {
    let _app = laravel::Application::configure()
        .with_config(|config, env| {
            config.set(TelegramConfig::new(
                env.get::<String>("TELEGRAM_BOT_TOKEN").unwrap_or_default(),
            ));
        })
        .create();
}
