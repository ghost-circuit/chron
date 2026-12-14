use std::time::Duration;

use chrono::NaiveDate;
use reqwest::{
    StatusCode,
    blocking::{
        Client, RequestBuilder,
        multipart::{Form, Part},
    },
    redirect::Policy,
};
use serde_json::{Value, json};

use super::validate_token;
use crate::db::Report;

const MAX_MESSAGE_CHARS: usize = 4_096;
const MAX_PAIRING_PAGES: usize = 20;

pub(super) struct Api {
    client: Client,
    base_url: String,
}

#[derive(Debug)]
pub(super) enum SendError {
    Retry { after_seconds: u64 },
    Rejected(String),
    Unconfirmed,
}

#[derive(Debug)]
enum CallError {
    Connect,
    Transport,
    Malformed,
    Rejected(StatusCode, Option<u64>),
}

impl Api {
    pub(super) fn new() -> Result<Self, String> {
        Self::build("https://api.telegram.org")
    }

    fn build(base_url: &str) -> Result<Self, String> {
        let client = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Could not initialize Telegram connection".to_owned())?;
        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    #[cfg(test)]
    pub(super) fn with_base(base_url: &str) -> Result<Self, String> {
        Self::build(base_url)
    }

    pub(super) fn bot_username(&self, token: &str) -> Result<String, String> {
        validate_token(token)?;
        let bot = self
            .call_json(token, "getMe", &[])
            .map_err(safe_call_error)?;
        let username = bot
            .get("username")
            .and_then(Value::as_str)
            .filter(|name| {
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
            .ok_or_else(|| "Telegram did not return this bot's username".to_owned())?
            .to_owned();
        let webhook = self
            .call_json(token, "getWebhookInfo", &[])
            .map_err(safe_call_error)?;
        let url = webhook
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| "Telegram returned an invalid webhook response".to_owned())?;
        if !url.is_empty() {
            return Err(
                "This bot has a webhook configured. Connect a dedicated bot to Chron.".into(),
            );
        }
        Ok(username)
    }

    pub(super) fn find_chat(
        &self,
        token: &str,
        nonce: &str,
        username: &str,
    ) -> Result<Option<(i64, String)>, String> {
        if nonce.is_empty()
            || nonce.len() > 64
            || !nonce
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err("The Telegram pairing code is invalid".into());
        }
        validate_token(token)?;
        let mut offset: Option<i64> = None;
        for _ in 0..MAX_PAIRING_PAGES {
            let mut query = vec![
                ("timeout", "0".to_owned()),
                ("limit", "100".to_owned()),
                ("allowed_updates", "[\"message\"]".to_owned()),
            ];
            if let Some(offset) = offset {
                query.push(("offset", offset.to_string()));
            }
            let updates = self
                .call_json(token, "getUpdates", &query)
                .map_err(safe_call_error)?;
            let updates = updates
                .as_array()
                .ok_or_else(|| "Telegram returned an invalid updates response".to_owned())?;
            if updates.is_empty() {
                return Ok(None);
            }

            let mut last_id = None;
            for update in updates {
                let Some(update_id) = update.get("update_id").and_then(Value::as_i64) else {
                    continue;
                };
                last_id = Some(last_id.map_or(update_id, |last: i64| last.max(update_id)));
                let Some(message) = update.get("message") else {
                    continue;
                };
                let Some(chat) = message.get("chat") else {
                    continue;
                };
                if chat.get("type").and_then(Value::as_str) != Some("private") {
                    continue;
                }
                let Some(chat_id) = chat.get("id").and_then(Value::as_i64) else {
                    continue;
                };
                let Some(text) = message.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if start_payload(text, username) != Some(nonce) {
                    continue;
                }
                let name = chat
                    .get("username")
                    .and_then(Value::as_str)
                    .map(|username| format!("@{username}"))
                    .or_else(|| {
                        chat.get("first_name")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "Private chat".into());
                let display = format!("{name} ({chat_id})");
                return Ok(Some((chat_id, display)));
            }
            let Some(last_id) = last_id else {
                return Err("Telegram returned updates without identifiers".into());
            };
            offset = Some(last_id.saturating_add(1));
            if updates.len() < 100 {
                return Ok(None);
            }
        }
        Ok(None)
    }

    pub(super) fn send_report(
        &self,
        token: &str,
        chat_id: i64,
        start: NaiveDate,
        end: NaiveDate,
        report: Report,
    ) -> Result<(), SendError> {
        validate_token(token).map_err(SendError::Rejected)?;
        let text = report_text(start, end, &report);
        if text.encode_utf16().count() <= MAX_MESSAGE_CHARS {
            return self.send_message(token, chat_id, &text);
        }

        let caption = format!(
            "Chron weekly report · {}–{}\nTotal tracked: {}",
            start.format("%Y-%m-%d"),
            end.format("%Y-%m-%d"),
            format_duration(report.total_ms),
        );
        let form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", caption)
            .part(
                "document",
                Part::bytes(text.into_bytes())
                    .file_name("chron-weekly-report.txt")
                    .mime_str("text/plain")
                    .map_err(|_| {
                        SendError::Rejected("Could not prepare the weekly report".into())
                    })?,
            );
        self.call_multipart(token, "sendDocument", form)
            .and_then(|message| sent_message(message, chat_id))
            .map_err(send_error)
    }

    fn send_message(&self, token: &str, chat_id: i64, text: &str) -> Result<(), SendError> {
        let body = json!({"chat_id": chat_id, "text": text, "link_preview_options": {"is_disabled": true}});
        self.call_json_body(token, "sendMessage", &body)
            .and_then(|message| sent_message(message, chat_id))
            .map_err(send_error)
    }

    fn call_json(
        &self,
        token: &str,
        method: &str,
        query: &[(&str, String)],
    ) -> Result<Value, CallError> {
        self.call(self.client.get(self.url(token, method)).query(query))
    }

    fn call_json_body(&self, token: &str, method: &str, body: &Value) -> Result<Value, CallError> {
        self.call(self.client.post(self.url(token, method)).json(body))
    }

    fn call_multipart(&self, token: &str, method: &str, form: Form) -> Result<Value, CallError> {
        self.call(self.client.post(self.url(token, method)).multipart(form))
    }

    fn call(&self, request: RequestBuilder) -> Result<Value, CallError> {
        let response = request.send().map_err(transport_error)?;
        parse_response(response)
    }

    fn url(&self, token: &str, method: &str) -> String {
        format!("{}/bot{token}/{method}", self.base_url)
    }
}

fn start_payload<'a>(text: &'a str, username: &str) -> Option<&'a str> {
    let mut parts = text.split_whitespace();
    let command = parts.next()?;
    if command != "/start"
        && !command
            .strip_prefix("/start@")
            .is_some_and(|mentioned| mentioned.eq_ignore_ascii_case(username))
    {
        return None;
    }
    parts.next().filter(|_| parts.next().is_none())
}

fn transport_error(error: reqwest::Error) -> CallError {
    if error.is_connect() {
        CallError::Connect
    } else {
        CallError::Transport
    }
}

fn sent_message(message: Value, chat_id: i64) -> Result<(), CallError> {
    if message
        .get("message_id")
        .and_then(Value::as_i64)
        .is_none_or(|id| id <= 0)
    {
        return Err(CallError::Malformed);
    }
    let chat = message.get("chat").ok_or(CallError::Malformed)?;
    if chat.get("id").and_then(Value::as_i64) != Some(chat_id)
        || chat.get("type").and_then(Value::as_str) != Some("private")
    {
        return Err(CallError::Malformed);
    }
    Ok(())
}

fn parse_response(response: reqwest::blocking::Response) -> Result<Value, CallError> {
    let status = response.status();
    let value = match response.json::<Value>() {
        Ok(value) => value,
        Err(_)
            if status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::UNAUTHORIZED
                || status.is_server_error() =>
        {
            return Err(CallError::Rejected(status, None));
        }
        Err(_) => return Err(CallError::Malformed),
    };
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let retry_after = value
            .get("parameters")
            .and_then(|parameters| parameters.get("retry_after"))
            .and_then(Value::as_u64);
        let code = value
            .get("error_code")
            .and_then(Value::as_u64)
            .and_then(|code| u16::try_from(code).ok())
            .and_then(|code| StatusCode::from_u16(code).ok())
            .unwrap_or(status);
        return Err(CallError::Rejected(code, retry_after));
    }
    if !status.is_success() || value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(CallError::Malformed);
    }
    value.get("result").cloned().ok_or(CallError::Malformed)
}

fn safe_call_error(error: CallError) -> String {
    match error {
        CallError::Connect => "Could not connect to Telegram".into(),
        CallError::Transport | CallError::Malformed => {
            "Telegram returned an unreadable response".into()
        }
        CallError::Rejected(status, _) if status == StatusCode::UNAUTHORIZED => {
            "Telegram rejected the bot token".into()
        }
        CallError::Rejected(_, _) => "Telegram could not complete the pairing request".into(),
    }
}

fn send_error(error: CallError) -> SendError {
    match error {
        CallError::Connect => SendError::Retry { after_seconds: 5 },
        CallError::Transport | CallError::Malformed => SendError::Unconfirmed,
        CallError::Rejected(status, retry_after) if status == StatusCode::TOO_MANY_REQUESTS => {
            SendError::Retry {
                after_seconds: retry_after.unwrap_or(5).max(1),
            }
        }
        CallError::Rejected(status, _) if status.is_server_error() => SendError::Unconfirmed,
        CallError::Rejected(status, _) if status == StatusCode::UNAUTHORIZED => {
            SendError::Rejected("Telegram rejected the bot token".into())
        }
        CallError::Rejected(_, _) => {
            SendError::Rejected("Telegram rejected the weekly report".into())
        }
    }
}

fn report_text(start: NaiveDate, end: NaiveDate, report: &Report) -> String {
    let mut text = format!(
        "Chron weekly report\n{}–{}\nTotal tracked: {}",
        start.format("%Y-%m-%d"),
        end.format("%Y-%m-%d"),
        format_duration(report.total_ms),
    );
    let mut projects = report.projects.iter().collect::<Vec<_>>();
    projects.sort_by_key(|project| {
        (
            std::cmp::Reverse(project.duration_ms),
            project.project_name.to_lowercase(),
            project.project_id,
        )
    });
    for project in projects {
        let name = project
            .project_name
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect::<String>();
        let name = if name.trim().is_empty() {
            "No project"
        } else {
            name.trim()
        };
        text.push_str(&format!(
            "\n{name} — {}",
            format_duration(project.duration_ms)
        ));
    }
    text
}

fn format_duration(milliseconds: i64) -> String {
    let minutes = milliseconds.max(0) / 60_000;
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ReportProject;
    use crate::telegram::tests::{json_response, mock_api};

    fn report(name: &str) -> Report {
        Report {
            total_ms: 3_600_000,
            projects: vec![ReportProject {
                project_id: Some(1),
                project_name: name.into(),
                duration_ms: 3_600_000,
            }],
        }
    }

    #[test]
    fn pairing_uses_only_exact_private_start_payload() {
        let responses = vec![json_response(json!({
            "ok":true,
            "result":[
                {"update_id":1,"message":{"text":"/start wrong","chat":{"id":12,"type":"private","first_name":"Sam"}}},
                {"update_id":2,"message":{"text":"/start abc_123","chat":{"id":13,"type":"group","first_name":"Other"}}},
                {"update_id":3,"message":{"text":"/start@chron_bot abc_123","chat":{"id":14,"type":"private","username":"sam"}}}
            ]
        }))];
        let (api, server) = mock_api(responses);
        let chat = api
            .find_chat("123456:secret_token", "abc_123", "chron_bot")
            .unwrap();
        assert_eq!(chat, Some((14, "@sam (14)".into())));
        let requests = server.join().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.contains("/bot123456:secret_token/"))
        );
        assert!(requests[0].contains("allowed_updates=%5B%22message%22%5D"));
    }

    #[test]
    fn webhook_conflict_does_not_remove_webhook() {
        let responses = vec![
            json_response(json!({"ok":true,"result":{"username":"chron_bot"}})),
            json_response(json!({"ok":true,"result":{"url":"https://example.test/hook"}})),
        ];
        let (api, server) = mock_api(responses);
        let error = api.bot_username("123456:secret_token").unwrap_err();
        assert!(error.contains("webhook configured"));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|request| !request.contains("deleteWebhook"))
        );
    }

    #[test]
    fn short_report_is_sent_as_plain_text_without_redirects() {
        let (api, server) = mock_api(vec![json_response(json!({
            "ok":true,
            "result":{"message_id":9,"chat":{"id":987,"type":"private"}}
        }))]);
        api.send_report(
            "123456:secret_token",
            987,
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
            report("Research"),
        )
        .unwrap();
        let request = server.join().unwrap().remove(0);
        assert!(request.starts_with("POST /bot123456:secret_token/sendMessage "));
        assert!(request.contains("\"chat_id\":987"));
        assert!(request.contains("Research — 1h 00m"));
        assert!(request.contains("2026-12-07–2026-12-11"));
    }

    #[test]
    fn long_report_is_attached_and_caption_keeps_the_total() {
        let long_name = "x".repeat(4_100);
        let (api, server) = mock_api(vec![json_response(json!({
            "ok":true,
            "result":{"message_id":10,"chat":{"id":987,"type":"private"}}
        }))]);
        api.send_report(
            "123456:secret_token",
            987,
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
            report(&long_name),
        )
        .unwrap();
        let request = server.join().unwrap().remove(0);
        assert!(request.starts_with("POST /bot123456:secret_token/sendDocument "));
        assert!(request.contains("filename=\"chron-weekly-report.txt\""));
        assert!(request.contains("Total tracked: 1h 00m"));
    }

    #[test]
    fn mismatched_message_destination_is_unconfirmed() {
        let (api, server) = mock_api(vec![json_response(json!({
            "ok":true,
            "result":{"message_id":10,"chat":{"id":123,"type":"group"}}
        }))]);
        assert!(matches!(
            api.send_report(
                "123456:secret_token",
                987,
                NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
                report("Research"),
            ),
            Err(SendError::Unconfirmed)
        ));
        server.join().unwrap();
    }

    #[test]
    fn rate_limit_is_retried_and_send_transport_failure_is_unconfirmed() {
        let body = r#"{"ok":false,"error_code":429,"parameters":{"retry_after":12}}"#;
        let rate_limit = format!(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (api, server) = mock_api(vec![rate_limit]);
        assert!(matches!(
            api.send_report(
                "123456:secret_token",
                987,
                NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
                report("Research"),
            ),
            Err(SendError::Retry { after_seconds: 12 })
        ));
        server.join().unwrap();
    }

    #[test]
    fn incomplete_send_response_is_unconfirmed() {
        let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{}".to_owned();
        let (api, server) = mock_api(vec![response]);
        assert!(matches!(
            api.send_report(
                "123456:secret_token",
                987,
                NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
                report("Research"),
            ),
            Err(SendError::Unconfirmed)
        ));
        server.join().unwrap();
    }
}
