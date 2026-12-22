use crate::notifications::Notification;
use serde::Deserialize;
use std::io::Read;
use std::sync::mpsc::Sender;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_BODY_BYTES: u64 = 65_536;

#[derive(Deserialize)]
struct IncomingNotification {
    title: Option<String>,
    message: String,
}

pub fn start(port: u16, token: String, sender: Sender<Notification>) -> Result<(), String> {
    let server = Server::http(("0.0.0.0", port))
        .map_err(|error| format!("Could not start notification receiver: {error}"))?;
    thread::Builder::new()
        .name("notification-receiver".into())
        .spawn(move || {
            for request in server.incoming_requests() {
                handle_request(request, &token, &sender);
            }
        })
        .map_err(|error| format!("Could not start notification receiver thread: {error}"))?;
    Ok(())
}

fn handle_request(mut request: Request, token: &str, sender: &Sender<Notification>) {
    if request.method() != &Method::Post || request.url() != "/api/notify" {
        respond(request, StatusCode(404), "Not found");
        return;
    }

    let expected_authorization = format!("Bearer {token}");
    if !request
        .headers()
        .iter()
        .any(|header| header.field.equiv("Authorization") && header.value.as_str() == expected_authorization)
    {
        respond(request, StatusCode(401), "Unauthorized");
        return;
    }

    let mut body = String::new();
    if request
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_string(&mut body)
        .is_err()
        || body.len() as u64 > MAX_BODY_BYTES
    {
        respond(request, StatusCode(413), "Request body too large or invalid");
        return;
    }

    let incoming: IncomingNotification = match serde_json::from_str::<IncomingNotification>(&body) {
        Ok(incoming) if !incoming.message.trim().is_empty() => incoming,
        _ => {
            respond(request, StatusCode(400), "A non-empty message is required");
            return;
        }
    };
    let title = incoming
        .title
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| "Home Assistant".into());
    if sender
        .send(Notification::new(&title, incoming.message.trim(), "home_assistant"))
        .is_err()
    {
        respond(request, StatusCode(503), "Notification receiver unavailable");
        return;
    }
    respond(request, StatusCode(202), "Accepted");
}

fn respond(request: Request, status: StatusCode, body: &str) {
    let response = Response::from_string(body)
        .with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", "text/plain; charset=utf-8").unwrap());
    let _ = request.respond(response);
}

#[cfg(test)]
mod tests {
    use super::{handle_request, IncomingNotification};
    use std::sync::mpsc;
    use std::thread;
    use tiny_http::Server;

    #[test]
    fn accepts_mobile_app_style_message_and_optional_title() {
        let incoming: IncomingNotification =
            serde_json::from_str(r#"{"title":"Door","message":"Opened"}"#).unwrap();
        assert_eq!(incoming.title.as_deref(), Some("Door"));
        assert_eq!(incoming.message, "Opened");
    }

    #[test]
    fn rejects_missing_message() {
        assert!(serde_json::from_str::<IncomingNotification>(r#"{"title":"Door"}"#).is_err());
    }

    #[test]
    fn authenticated_http_notification_reaches_history_channel() {
        let server = Server::http(("127.0.0.1", 0)).unwrap();
        let address = server.server_addr().to_ip().unwrap();
        let (sender, receiver) = mpsc::channel();
        let server_thread = thread::spawn(move || {
            let request = server.incoming_requests().next().unwrap();
            handle_request(request, "test-token", &sender);
        });

        let response = reqwest::blocking::Client::new()
            .post(format!("http://{address}/api/notify"))
            .bearer_auth("test-token")
            .json(&serde_json::json!({"title": "Front door", "message": "Motion detected"}))
            .send()
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
        let notification = receiver.recv().unwrap();
        assert_eq!(notification.title, "Front door");
        assert_eq!(notification.message, "Motion detected");
        assert_eq!(notification.source, "home_assistant");
        server_thread.join().unwrap();
    }

    #[test]
    fn unauthenticated_http_notification_is_rejected() {
        let server = Server::http(("127.0.0.1", 0)).unwrap();
        let address = server.server_addr().to_ip().unwrap();
        let (sender, receiver) = mpsc::channel();
        let server_thread = thread::spawn(move || {
            let request = server.incoming_requests().next().unwrap();
            handle_request(request, "test-token", &sender);
        });

        let response = reqwest::blocking::Client::new()
            .post(format!("http://{address}/api/notify"))
            .json(&serde_json::json!({"message": "Should not arrive"}))
            .send()
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert!(receiver.try_recv().is_err());
        server_thread.join().unwrap();
    }
}
