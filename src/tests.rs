use super::*;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db;
use laravel::testing::MakesConsoleRequests;
use laravel::{Application, config::Env, notification::Receives};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const TOKEN: &str = "123456:FAKE_TEST_CREDENTIAL";
const CHAT: &str = "-100123456789";
const TEXT: &str = "Private invoice paid";

struct User(Option<String>);
impl Receives<Telegram> for User {
    fn route(&self) -> Option<String> {
        self.0.clone()
    }
}
struct Paid;
#[notification]
impl Paid {
    #[via(Telegram)]
    fn telegram(&self, _: &User) -> TelegramMessage {
        TelegramMessage::text(TEXT)
    }
}

const MARKDOWN: &str = "*Invoice paid*\nAcme\\_Inc\\.";
struct MarkdownPaid;
#[notification]
impl MarkdownPaid {
    #[via(Telegram)]
    fn telegram(&self, _: &User) -> TelegramMessage {
        TelegramMessage::markdown_v2(MARKDOWN)
    }
}

fn application(endpoint: String, database: Option<String>, key: Option<String>) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            let mut telegram = TelegramConfig::new(TOKEN);
            telegram.endpoint = Some(endpoint);
            config.set(telegram);
            config.app.key =
                Some(key.unwrap_or_else(|| Encrypter::generate_key(Cipher::Aes256Cbc)));
            if let Some(database) = database {
                config.queue.default = "database".into();
                config.database.default = "primary".into();
                config.database.connections.insert(
                    "primary".into(),
                    laravel::config::database::ConnectionConfig::new(database),
                );
            }
        })
        .create()
}

async fn fake_http(status: u16, body: Value) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/bot{TOKEN}/sendMessage",
        listener.local_addr().unwrap()
    );
    let handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0; 4096];
            let n = stream.read(&mut chunk).await.unwrap();
            assert_ne!(n, 0, "request ended before body");
            request.extend_from_slice(&chunk[..n]);
            if let Some(end) = request.windows(4).position(|v| v == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let size: usize = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if request.len() >= end + 4 + size {
                    break;
                }
            }
        }
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status} Fake\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        request
    });
    (endpoint, handle)
}

fn request_body(request: &[u8]) -> Value {
    let end = request.windows(4).position(|v| v == b"\r\n\r\n").unwrap();
    serde_json::from_slice(&request[end + 4..]).unwrap()
}

#[tokio::test]
async fn notification_entry_point_posts_send_message() {
    let (endpoint, http) = fake_http(200, json!({"ok":true,"result":{"message_id":1}})).await;
    application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap();
        })
        .await;
    let request = http.await.unwrap();
    assert!(request.starts_with(format!("POST /bot{TOKEN}/sendMessage HTTP/1.1").as_bytes()));
    assert_eq!(request_body(&request), json!({"chat_id":CHAT,"text":TEXT}));
    assert!(!request_body(&request).to_string().contains(TOKEN));
}

#[tokio::test]
async fn rate_limit_waits_before_returning_retryable_error() {
    let (endpoint, http) = fake_http(
        429,
        json!({"ok":false,"error_code":429,"parameters":{"retry_after":1},"description":TOKEN}),
    )
    .await;
    let started = std::time::Instant::now();
    let error = application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap_err()
        })
        .await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert!(error.to_string().contains("retry_after=1s"));
    assert!(!laravel_queue::queue::delivery::refused(&error));
    assert_redacted(&error);
    http.await.unwrap();
}

fn assert_redacted(error: &laravel::Error) {
    let rendered = format!(
        "{error}\n{error:?}\n{}",
        error
            .chain()
            .map(|e| format!("{e}\n{e:?}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    for secret in [TOKEN, CHAT, TEXT] {
        assert!(!rendered.contains(secret), "secret in error");
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Log {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn invalid_chat_is_permanent_and_provider_secrets_are_discarded() {
    let log = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .without_time()
        .with_writer(log.clone())
        .finish();
    let (endpoint, http) = fake_http(
        400,
        json!({"ok":false,"error_code":400,"description":format!("{TOKEN} {CHAT} {TEXT}")}),
    )
    .await;
    let error = application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap_err()
        })
        .with_subscriber(subscriber)
        .await;
    assert!(laravel_queue::queue::delivery::refused(&error));
    assert_redacted(&error);
    http.await.unwrap();
    let output = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    for secret in [TOKEN, CHAT, TEXT] {
        assert!(!output.contains(secret), "secret in tracing output");
    }
    assert!(!format!("{:?}", TelegramConfig::new(TOKEN)).contains(TOKEN));
    assert!(!format!("{:?}", TelegramMessage::text(TEXT)).contains(TEXT));
}

#[tokio::test]
async fn provider_envelope_rejects_even_with_http_200() {
    let (endpoint, http) = fake_http(
        200,
        json!({"ok":false,"error_code":403,"description":TOKEN}),
    )
    .await;
    let error = application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap_err()
        })
        .await;
    assert!(laravel_queue::queue::delivery::refused(&error));
    assert_redacted(&error);
    http.await.unwrap();
}

#[tokio::test]
async fn missing_config_returns_safe_error_before_http() {
    let error = Application::configure()
        .replace_env(Env::default())
        .create()
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap_err()
        })
        .await;
    assert!(laravel_queue::queue::delivery::refused(&error));
    assert_redacted(&error);
}

#[tokio::test]
async fn transport_failure_does_not_expose_credential_url() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/bot{TOKEN}/sendMessage",
        socket.local_addr().unwrap()
    );
    drop(socket);
    let error = application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(Paid)
                .await
                .unwrap_err()
        })
        .await;
    assert_redacted(&error);
    assert!(!laravel_queue::queue::delivery::refused(&error));
}

#[tokio::test]
async fn validation_and_missing_route_use_notification_entry_point() {
    struct Empty;
    #[notification]
    impl Empty {
        #[via(Telegram)]
        fn telegram(&self, _: &User) -> TelegramMessage {
            TelegramMessage::text("")
        }
    }
    application("http://127.0.0.1:1/never".into(), None, None)
        .scope(async || {
            notification::to(&User(None)).send(Paid).await.unwrap();
            let error = notification::to(&User(Some(CHAT.into())))
                .send(Empty)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("1 to 4096"));
        })
        .await;
    assert!(Telegram::check(&TelegramMessage::text("🦀".repeat(4096))).is_ok());
    assert!(Telegram::check(&TelegramMessage::text("x".repeat(4097))).is_err());
}

const CREATE_JOBS: &str = "CREATE TABLE jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, queue VARCHAR(255) NOT NULL, payload TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, reserved_at TIMESTAMP(6), available_at TIMESTAMP(6) NOT NULL, created_at TIMESTAMP(6) NOT NULL)";
const CREATE_FAILED: &str = "CREATE TABLE failed_jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, job_id VARCHAR(36) NOT NULL UNIQUE, connection VARCHAR(255) NOT NULL, queue VARCHAR(255) NOT NULL, payload TEXT NOT NULL, error TEXT NOT NULL, failed_at TIMESTAMP(6) NOT NULL)";
#[derive(db::FromRow)]
struct Payload {
    payload: String,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_delivery_runs_in_a_separate_worker_process() {
    queued_worker_case(200, false, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_permanent_error_fails_without_retry() {
    queued_worker_case(400, false, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_rate_limit_releases_for_retry() {
    queued_worker_case(429, false, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_markdown_survives_a_separate_worker_process() {
    queued_worker_case(200, true, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_queued_payload_delivers_as_plain_text() {
    queued_worker_case(200, false, true).await;
}

async fn queued_worker_case(status: u16, markdown: bool, legacy: bool) {
    let message = if markdown {
        TelegramMessage::markdown_v2(MARKDOWN)
    } else {
        TelegramMessage::text(TEXT)
    };
    let expected_request = if markdown {
        json!({"chat_id": CHAT, "text": MARKDOWN, "parse_mode": "MarkdownV2"})
    } else {
        json!({"chat_id": CHAT, "text": TEXT})
    };
    let body = if status == 200 {
        json!({"ok":true,"result":{"message_id":2}})
    } else {
        json!({"ok":false,"error_code":status,"description":format!("{TOKEN} {CHAT} {TEXT}"),"parameters":{"retry_after":1}})
    };
    let (endpoint, http) = fake_http(status, body).await;
    std::fs::create_dir_all("target").unwrap();
    let directory = tempfile::tempdir_in("target").unwrap();
    let database = format!(
        "sqlite://{}?mode=rwc",
        directory
            .path()
            .canonicalize()
            .unwrap()
            .join("queue.sqlite")
            .display()
    );
    let key = Encrypter::generate_key(Cipher::Aes256Cbc);
    let app = application(endpoint.clone(), Some(database.clone()), Some(key.clone()));
    app.scope(async || {
        let connection = db::default_connection().unwrap();
        connection.query(CREATE_JOBS).statement().await.unwrap();
        connection.query(CREATE_FAILED).statement().await.unwrap();
        let user = User(Some(CHAT.into()));
        if markdown {
            notification::to(&user).queue(MarkdownPaid).await.unwrap();
        } else {
            notification::to(&user).queue(Paid).await.unwrap();
        }
        let rows: Vec<Payload> = connection
            .query("SELECT payload FROM jobs")
            .select_as()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].payload.contains(TOKEN));
        let payload: Value = serde_json::from_str(&rows[0].payload).unwrap();
        // The real framework serializes the route/message tuple encrypted inside job data.
        let encrypted = payload["data"]["payload"].as_str().unwrap();
        let decoded: (String, TelegramMessage) = laravel::crypt::decrypt(encrypted).unwrap();
        assert_eq!(decoded, (CHAT.into(), message.clone()));
        assert!(!serde_json::to_string(&decoded).unwrap().contains(TOKEN));
        if legacy {
            // Replace the encrypted tuple with an explicit pre-Markdown schema fixture.
            // A new worker must consume this persisted job without parse_mode present.
            let old_message = json!([CHAT, {"text": TEXT}]);
            let mut payload = payload;
            payload["data"]["payload"] = json!(laravel::crypt::encrypt(&old_message).unwrap());
            connection
                .query("UPDATE jobs SET payload = ?")
                .bind(payload.to_string())
                .statement()
                .await
                .unwrap();
        }
    })
    .await;
    let started = std::time::Instant::now();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::worker_child", "--nocapture"])
        .env("TELEGRAM_TEST_WORKER_DB", database)
        .env("TELEGRAM_TEST_WORKER_ENDPOINT", endpoint)
        .env("TELEGRAM_TEST_WORKER_KEY", key)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let output = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap())
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "worker child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request = tokio::time::timeout(Duration::from_secs(10), http)
        .await
        .expect("worker never sent HTTP")
        .unwrap();
    assert_eq!(request_body(&request), expected_request);
    app.scope(async || {
        let connection = db::default_connection().unwrap();
        let jobs: Vec<Payload> = connection
            .query("SELECT payload FROM jobs")
            .select_as()
            .await
            .unwrap();
        let failures: Vec<Payload> = connection
            .query("SELECT payload FROM failed_jobs")
            .select_as()
            .await
            .unwrap();
        match status {
            200 => {
                assert!(jobs.is_empty(), "worker did not acknowledge job");
                assert!(failures.is_empty(), "worker failed delivery");
            }
            400 => {
                assert!(jobs.is_empty(), "permanent error was retried");
                assert_eq!(failures.len(), 1);
                #[derive(db::FromRow)]
                struct Failure {
                    error: String,
                }
                let errors: Vec<Failure> = connection
                    .query("SELECT error FROM failed_jobs")
                    .select_as()
                    .await
                    .unwrap();
                for secret in [TOKEN, CHAT, TEXT] {
                    assert!(!errors[0].error.contains(secret), "secret in failed_jobs");
                }
            }
            429 => {
                assert!(started.elapsed() >= Duration::from_secs(1));
                assert_eq!(jobs.len(), 1, "rate limit was not released");
                assert!(failures.is_empty());
                #[derive(db::FromRow)]
                struct Retry {
                    attempts: i64,
                    reserved_at: Option<laravel::time::Timestamp>,
                    available_at: laravel::time::Timestamp,
                }
                let retries: Vec<Retry> = connection
                    .query("SELECT attempts, reserved_at, available_at FROM jobs")
                    .select_as()
                    .await
                    .unwrap();
                assert_eq!(retries[0].attempts, 1);
                assert!(retries[0].reserved_at.is_none());
                assert!(retries[0].available_at > laravel::time::Timestamp::now());
            }
            _ => unreachable!(),
        }
    })
    .await;
}

#[tokio::test]
async fn worker_child() {
    let Ok(database) = std::env::var("TELEGRAM_TEST_WORKER_DB") else {
        return;
    };
    let app = application(
        std::env::var("TELEGRAM_TEST_WORKER_ENDPOINT").unwrap(),
        Some(database),
        Some(std::env::var("TELEGRAM_TEST_WORKER_KEY").unwrap()),
    );
    tokio::time::timeout(
        Duration::from_secs(20),
        app.command("queue:work --stop-when-empty"),
    )
    .await
    .expect("worker did not finish")
    .assert_successful();
}

#[test]
fn markdown_serialization_preserves_plain_text_and_legacy_messages() {
    let legacy = json!({"text": "*literal* _text_"});
    let decoded: TelegramMessage = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(decoded, TelegramMessage::text("*literal* _text_"));
    assert_eq!(serde_json::to_value(&decoded).unwrap(), legacy);
    let markdown = TelegramMessage::markdown_v2(MARKDOWN);
    let encoded = serde_json::to_value(&markdown).unwrap();
    assert_eq!(
        encoded,
        json!({"text": MARKDOWN, "parse_mode": "MarkdownV2"})
    );
    assert_eq!(
        serde_json::from_value::<TelegramMessage>(encoded).unwrap(),
        markdown
    );
    assert!(!format!("{markdown:?}").contains(MARKDOWN));
    assert!(Telegram::check(&TelegramMessage::markdown_v2("")).is_err());
    assert!(Telegram::check(&TelegramMessage::markdown_v2("x".repeat(4097))).is_err());
}

#[test]
fn markdown_escape_handles_all_reserved_characters_and_preserves_unicode() {
    let reserved = r"\_*[]()~`>#+-=|{}.!";
    for character in reserved.chars() {
        assert_eq!(
            escape_markdown_v2(character.to_string()),
            format!("\\{character}")
        );
    }
    assert_eq!(
        escape_markdown_v2("Acme_Inc. 🦀\nПривет!"),
        "Acme\\_Inc\\. 🦀\nПривет\\!"
    );
    assert_eq!(escape_markdown_v2(""), "");
    assert_eq!(escape_markdown_v2(r"\*"), r"\\\*");
}

#[tokio::test]
async fn markdown_entry_point_posts_explicit_parse_mode() {
    let (endpoint, http) = fake_http(200, json!({"ok": true, "result": {"message_id": 3}})).await;
    application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(MarkdownPaid)
                .await
                .unwrap();
        })
        .await;
    assert_eq!(
        request_body(&http.await.unwrap()),
        json!({"chat_id": CHAT, "text": MARKDOWN, "parse_mode": "MarkdownV2"})
    );
}

#[tokio::test]
async fn malformed_markdown_error_is_permanent_and_redacted() {
    let (endpoint, http) = fake_http(
        400,
        json!({"ok": false, "error_code": 400,
        "description": format!("cannot parse entities: {TOKEN} {CHAT} {MARKDOWN}")}),
    )
    .await;
    let error = application(endpoint, None, None)
        .scope(async || {
            notification::to(&User(Some(CHAT.into())))
                .send(MarkdownPaid)
                .await
                .unwrap_err()
        })
        .await;
    assert!(laravel_queue::queue::delivery::refused(&error));
    assert_redacted(&error);
    assert!(!format!("{error:?}").contains(MARKDOWN));
    http.await.unwrap();
}
