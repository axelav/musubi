use assert_cmd::cargo::cargo_bin_cmd;
use predicates::prelude::*;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

#[test]
fn link_saves_without_a_summary_when_only_openai_is_configured_and_unreachable() {
    assert_link_survives_provider_failure(None, "api.openai.com");
}

#[test]
fn link_prefers_anthropic_when_both_provider_keys_are_configured() {
    assert_link_survives_provider_failure(Some("fixture-anthropic-key"), "api.anthropic.com");
}

fn assert_link_survives_provider_failure(anthropic_key: Option<&str>, expected_host: &str) {
    const PAGE_URL: &str = "http://example.test/article";
    const HTML: &str = "<html><head><title>Test Article</title></head>\
                        <body><article>Fixture.</article></body></html>";
    let temp_dir = TempDir::new().unwrap();
    let timeout = Duration::from_secs(5);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel();

    // Serve the page but reject the API tunnel. No credentials leave the child process.
    thread::spawn(move || {
        for (status, body) in [("200 OK", HTML), ("502 Bad Gateway", "")] {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
            }
            send.send(request_line).unwrap();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });

    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.args(["link", PAGE_URL, "--dir"])
        .arg(temp_dir.path())
        .env("MUSUBI_CONFIG", temp_dir.path().join("missing.toml"))
        .env("OPENAI_API_KEY", "fixture-openai-key")
        .env("HTTP_PROXY", &proxy)
        .env("http_proxy", &proxy)
        .env("HTTPS_PROXY", &proxy)
        .env("https_proxy", &proxy)
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env_remove("ANTHROPIC_API_KEY")
        .timeout(timeout);
    if let Some(key) = anthropic_key {
        cmd.env("ANTHROPIC_API_KEY", key);
    }
    cmd.assert()
        .success()
        .stderr(predicate::str::contains("Could not generate summary"));

    assert_eq!(
        receive.recv_timeout(timeout).unwrap(),
        format!("GET {PAGE_URL} HTTP/1.1\r\n")
    );
    assert_eq!(
        receive.recv_timeout(timeout).unwrap(),
        format!("CONNECT {expected_host}:443 HTTP/1.1\r\n")
    );
    let path = fs::read_dir(temp_dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let markdown = fs::read_to_string(path).unwrap();
    assert!(markdown.contains(&format!("## Test Article\n\n{PAGE_URL}\n\n---\n\n")));
    assert!(markdown.ends_with("]] #links\n"));
}

#[test]
fn test_cli_now_subcommand_no_edit() {
    let temp_dir = TempDir::new().unwrap();

    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("now")
        .arg("--no-edit")
        .arg("--dir")
        .arg(temp_dir.path())
        .env("MUSUBI_LINKS_DIR", temp_dir.path())
        .env("MUSUBI_NOW_DIR", temp_dir.path());

    cmd.assert()
        .success()
        .stderr(predicate::str::contains("✓ Created:"));

    // Verify a file was created
    let entries: Vec<_> = fs::read_dir(temp_dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();

    assert_eq!(entries.len(), 1, "Should create exactly one file");
    assert_eq!(
        entries[0].path().extension().and_then(|e| e.to_str()),
        Some("md")
    );
}

#[test]
fn test_cli_now_subcommand_with_title_no_edit() {
    let temp_dir = TempDir::new().unwrap();

    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("now")
        .arg("test note title")
        .arg("--no-edit")
        .arg("--dir")
        .arg(temp_dir.path())
        .env("MUSUBI_LINKS_DIR", temp_dir.path())
        .env("MUSUBI_NOW_DIR", temp_dir.path());

    cmd.assert()
        .success()
        .stderr(predicate::str::contains("✓ Created:"));

    // Verify the file contains the title
    let entries: Vec<_> = fs::read_dir(temp_dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();

    assert_eq!(entries.len(), 1);
    let content = fs::read_to_string(entries[0].path()).unwrap();
    assert!(content.contains("title: test note title"));
}

#[test]
fn test_cli_requires_subcommand() {
    let mut cmd = cargo_bin_cmd!("musubi");

    // Running without any subcommand should fail
    cmd.assert()
        .failure()
        .stderr(predicate::str::contains("Usage:"));
}

#[test]
fn test_cli_link_requires_url() {
    let temp_dir = TempDir::new().unwrap();

    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("link")
        .arg("--dir")
        .arg(temp_dir.path())
        .env("MUSUBI_LINKS_DIR", temp_dir.path())
        .env("MUSUBI_NOW_DIR", temp_dir.path());

    // Should fail because URL is required
    cmd.assert()
        .failure()
        .stderr(predicate::str::contains("required"));
}

#[test]
fn test_cli_invalid_subcommand() {
    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("invalid-command");

    cmd.assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

#[test]
fn test_cli_now_dir_override() {
    let temp_dir = TempDir::new().unwrap();
    let custom_dir = temp_dir.path().join("custom");

    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("now")
        .arg("--no-edit")
        .arg("--dir")
        .arg(&custom_dir)
        .env("MUSUBI_LINKS_DIR", temp_dir.path())
        .env("MUSUBI_NOW_DIR", temp_dir.path());

    cmd.assert().success();

    // Verify file was created in custom directory
    assert!(custom_dir.exists());
    let entries: Vec<_> = fs::read_dir(&custom_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();

    assert_eq!(entries.len(), 1);
}

#[test]
fn test_cli_help_shows_subcommands() {
    let mut cmd = cargo_bin_cmd!("musubi");
    cmd.arg("--help");

    cmd.assert()
        .success()
        .stdout(predicate::str::contains("link"))
        .stdout(predicate::str::contains("now"));
}
