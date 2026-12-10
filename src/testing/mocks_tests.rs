use super::*;

fn req(method: &str, url: &str) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        url: url.to_string(),
        headers: Vec::new(),
        body: String::new(),
        timeout_ms: 0,
    }
}

fn ok(status: i64, body: &str) -> Result<HttpResponse, String> {
    Ok(HttpResponse {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    })
}

fn fixture(method: &str, url: &str, reply: Result<HttpResponse, String>) -> NetFixture {
    NetFixture {
        method: method.to_string(),
        url: url.to_string(),
        reply,
    }
}

#[test]
fn replay_matches_method_and_url() {
    let net = ReplayNet::new(vec![
        fixture("GET", "https://x/a", ok(200, "get a")),
        fixture("POST", "https://x/a", ok(201, "post a")),
    ]);
    assert_eq!(
        net.request(&req("get", "https://x/a")).unwrap().body,
        "get a"
    );
    let posted = net.request(&req("POST", "https://x/a")).unwrap();
    assert_eq!((posted.status, posted.body.as_str()), (201, "post a"));
    assert!(net.unmatched().borrow().is_empty());
}

#[test]
fn replay_serves_repeated_keys_in_order_then_repeats_the_last() {
    let net = ReplayNet::new(vec![
        fixture("GET", "u", ok(429, "slow down")),
        fixture("GET", "u", ok(200, "fine")),
    ]);
    let statuses: Vec<i64> = (0..3)
        .map(|_| net.request(&req("GET", "u")).unwrap().status)
        .collect();
    assert_eq!(statuses, vec![429, 200, 200]);
}

#[test]
fn replay_unknown_request_is_err_and_recorded() {
    let net = ReplayNet::new(vec![fixture("GET", "u", ok(200, ""))]);
    let err = net.request(&req("DELETE", "u")).unwrap_err();
    assert_eq!(err, "Net.replay: no fixture for DELETE u");
    assert_eq!(*net.unmatched().borrow(), vec!["DELETE u".to_string()]);
}

#[test]
fn replay_transport_error_fixture_is_err() {
    let net = ReplayNet::new(vec![fixture("GET", "u", Err("timed out".to_string()))]);
    assert_eq!(net.request(&req("GET", "u")).unwrap_err(), "timed out");
    assert!(net.unmatched().borrow().is_empty());
}

#[test]
fn replay_get_and_post_follow_their_status_rules() {
    let net = ReplayNet::new(vec![
        fixture("GET", "u", ok(200, "body")),
        fixture("POST", "u", ok(500, "boom")),
    ]);
    assert!(matches!(net.get("u").unwrap(), Value::Text(b) if b == "body"));
    assert!(net.post("u", "x").unwrap_err().contains("status code 500"));
}

#[test]
fn fixture_file_parses_every_field() {
    let json = r#"[
      {"method": "post", "url": "https://api/x", "status": 429,
       "headers": {"Retry-After": "3"}, "body": {"ok": false}},
      {"method": "GET", "url": "https://api/y"},
      {"method": "GET", "url": "https://api/z", "error": "connection refused"}
    ]"#;
    let fixtures = parse_net_fixtures(json).unwrap();
    assert_eq!(fixtures.len(), 3);
    assert_eq!(fixtures[0].method, "POST");
    let first = fixtures[0].reply.as_ref().unwrap();
    assert_eq!(first.status, 429);
    assert_eq!(
        first.headers,
        vec![("retry-after".to_string(), "3".to_string())]
    );
    assert_eq!(first.body, r#"{"ok":false}"#);
    assert_eq!(fixtures[1].reply, ok(200, ""));
    assert_eq!(fixtures[2].reply, Err("connection refused".to_string()));
}

#[test]
fn fixture_file_errors_name_the_fixture() {
    let err = parse_net_fixtures(r#"[{"method": "GET"}]"#).unwrap_err();
    assert_eq!(err, "fixture 0: `url` must be text");
    assert!(parse_net_fixtures("{}").unwrap_err().contains("array"));
    assert!(parse_net_fixtures("[")
        .unwrap_err()
        .contains("invalid JSON"));
}

#[test]
fn read_only_fs_reads_inside_root_and_refuses_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    std::fs::create_dir_all(base.join("fixtures/sub")).unwrap();
    std::fs::write(base.join("fixtures/sub/a.json"), "{\"a\": 1}").unwrap();
    std::fs::write(base.join("secret.txt"), "no").unwrap();

    let fs = ReadOnlyFs::new(base, "fixtures").unwrap();
    assert_eq!(fs.read("fixtures/sub/a.json").unwrap(), "{\"a\": 1}");
    assert!(fs.exists("fixtures/sub/a.json"));
    assert!(!fs.exists("fixtures/missing.json"));
    assert!(fs.read("secret.txt").unwrap_err().contains("outside"));
    assert!(fs
        .read("fixtures/../secret.txt")
        .unwrap_err()
        .contains("outside"));
    assert!(!fs.exists("secret.txt"));
    assert!(fs.write("fixtures/new.txt", "x").is_err());
    assert!(!base.join("fixtures/new.txt").exists());
}

#[test]
fn read_only_fs_requires_an_existing_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert!(ReadOnlyFs::new(dir.path(), "nope").is_err());
}
