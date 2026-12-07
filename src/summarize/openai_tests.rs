use super::{OpenAIProvider, Summary};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const CUSTOM_PROMPT: &str = "Lead with what requires zero configuration.";
const SUMMARY: &str = "The tool saves web links as Markdown.";
const TAGS: [&str; 3] = ["markdown", "bookmarks", "command-line"];

fn assistant_output(text: &str) -> Value {
    json!({
        "type": "message", "role": "assistant", "phase": "final_answer", "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}]
    })
}

fn summarize_with_response(status: &str, body: Value) -> (Result<Summary>, Value) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let body = body.to_string();
    let status = status.to_owned();
    let timeout = Duration::from_secs(5);
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut headers = String::new();
        reader.read_line(&mut headers).unwrap();
        assert_eq!(headers, "POST /v1/responses HTTP/1.1\r\n");

        let mut length = None;
        let mut authorized = false;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse().unwrap());
            } else if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == "Bearer fixture-key";
            }
        }
        assert!(authorized, "OpenAI request omitted fixture credentials");
        let mut request = vec![0; length.expect("missing Content-Length")];
        reader.read_exact(&mut request).unwrap();
        send.send(serde_json::from_slice::<Value>(&request).unwrap())
            .unwrap();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()
        .unwrap();
    let result = OpenAIProvider::new("fixture-key".into()).generate_summary_at(
        &client,
        &origin,
        "Local Fixture",
        "An offline tool with no setup.",
        Some(CUSTOM_PROMPT),
    );
    (result, receive.recv_timeout(timeout).unwrap())
}

#[test]
fn requests_a_private_structured_summary_and_reads_the_final_answer() {
    let response = json!({
        "status": "completed",
        "output": [
            {"type": "reasoning", "summary": []},
            {"type": "message", "role": "assistant", "phase": "commentary", "content": [
                {"type": "output_text", "text": "I will summarize it now."}
            ]},
            assistant_output(&json!({"summary": SUMMARY, "tags": TAGS}).to_string())
        ]
    });
    let (result, request) = summarize_with_response("200 OK", response);
    let summary = result.unwrap();
    assert_eq!(summary.summary, SUMMARY);
    assert_eq!(summary.tags, TAGS);

    assert_eq!(request["store"], false);
    let input = request["input"].as_str().unwrap();
    assert!(input.contains(CUSTOM_PROMPT));
    assert!(input.contains("Title: Local Fixture"));
    assert!(input.contains("Content: An offline tool with no setup."));
    let format = &request["text"]["format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["strict"], true);
    let schema = &format["schema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["summary", "tags"]));
    assert_eq!(schema["properties"]["summary"]["type"], "string");
    assert_eq!(schema["properties"]["tags"]["type"], "array");
    assert_eq!(schema["properties"]["tags"]["items"]["type"], "string");
}

#[test]
fn rejects_an_http_api_error() {
    let (result, _) = summarize_with_response(
        "429 Too Many Requests",
        json!({"error": {"message": "Quota exhausted"}}),
    );
    assert!(result.unwrap_err().to_string().contains("429"));
}

#[test]
fn rejects_incomplete_output_even_when_it_contains_valid_json() {
    let (result, _) = summarize_with_response(
        "200 OK",
        json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [assistant_output(&json!({"summary": SUMMARY, "tags": TAGS}).to_string())]
        }),
    );
    assert!(result.unwrap_err().to_string().contains("incomplete"));
}

#[test]
fn rejects_a_refusal_even_if_other_text_is_present() {
    let (result, _) = summarize_with_response(
        "200 OK",
        json!({
            "status": "completed",
            "output": [
                assistant_output(&json!({"summary": SUMMARY, "tags": TAGS}).to_string()),
                {"type": "message", "role": "assistant", "content": [
                    {"type": "refusal", "refusal": "I cannot summarize this."}
                ]}
            ]
        }),
    );
    assert!(result.unwrap_err().to_string().contains("refused"));
}

#[test]
fn rejects_invalid_or_missing_structured_output() {
    for output in [
        json!([assistant_output("not json")]),
        json!([assistant_output(r#"{"summary":"Missing tags"}"#)]),
        json!([assistant_output(r#"{"summary":"Wrong type","tags":[1]}"#)]),
        json!([assistant_output(
            r#"{"summary":"Extra field","tags":[],"confidence":1}"#
        )]),
    ] {
        let (result, _) =
            summarize_with_response("200 OK", json!({"status": "completed", "output": output}));
        assert!(result.unwrap_err().to_string().contains("Invalid summary"));
    }

    let (result, _) = summarize_with_response(
        "200 OK",
        json!({"status": "completed", "output": [{"type": "reasoning", "summary": []}]}),
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("did not contain a summary"));
}
