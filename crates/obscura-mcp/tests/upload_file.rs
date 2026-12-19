//! End-to-end checks for the `browser_upload_file` MCP tool: files land in a
//! real `<input type=file>`, page code sees them through `change` and
//! `file.text()`, and the upload-directory guard refuses everything else.

use std::io::{Read, Write};
use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use obscura_mcp::FileAccess;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::LocalSet;
use tokio::time::{sleep, timeout};

/// Page under test. The change handler waits for every `file.text()` and then
/// writes what it saw into #out, so the test reads exactly what page code got.
const FIXTURE: &str = r#"<!doctype html>
<html><body>
<input id="one" type="file">
<input id="many" type="file" multiple>
<input id="txt" type="text">
<pre id="out"></pre>
<script>
function hook(id) {
  var el = document.getElementById(id);
  el.addEventListener("change", function (e) {
    var files = Array.prototype.slice.call(el.files);
    Promise.all(files.map(function (f) { return f.text(); })).then(function (texts) {
      document.getElementById("out").textContent = JSON.stringify({
        id: id,
        trusted: e.isTrusted,
        count: el.files.length,
        files: files.map(function (f, i) {
          return { name: f.name, size: f.size, type: f.type, text: texts[i] };
        })
      });
    });
  });
}
hook("one");
hook("many");
</script>
</body></html>"#;

fn pick_free_port() -> u16 {
    let l = StdListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

fn spawn_fixture_server() -> String {
    let listener = StdListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let mut s = match incoming {
                Ok(s) => s,
                Err(_) => continue,
            };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                FIXTURE.len(),
                FIXTURE
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    format!("http://{}/", addr)
}

/// Fresh `<tmp>/obscura-upload-<pid>-<tag>/{root,outside}` tree.
fn temp_tree(tag: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("obscura-upload-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("root");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("a.txt"), "hello").unwrap();
    std::fs::write(root.join("b.json"), "{\"k\":1}").unwrap();
    std::fs::write(outside.join("secret.txt"), "top secret").unwrap();
    (root, outside)
}

fn p(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

/// One JSON-RPC `tools/call` over the MCP HTTP transport. Returns
/// (is_error, text).
async fn call(port: u16, name: &str, args: Value) -> (bool, String) {
    let body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    }))
    .unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&body).await.unwrap();
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    timeout(Duration::from_secs(60), stream.read_to_end(&mut raw))
        .await
        .expect("MCP call timed out")
        .expect("read failed");
    let raw = String::from_utf8_lossy(&raw);
    let json_start = raw.find("\r\n\r\n").expect("no HTTP body") + 4;
    let resp: Value = serde_json::from_str(&raw[json_start..]).expect("invalid JSON-RPC body");
    let result = &resp["result"];
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string();
    (result["isError"].as_bool().unwrap_or(false), text)
}

/// Start the MCP HTTP server with `files`, load the fixture, run `body`.
async fn with_server<F, Fut>(files: FileAccess, body: F)
where
    F: FnOnce(u16) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    let fixture = spawn_fixture_server();
    let port = pick_free_port();
    let local = LocalSet::new();
    let server = local.spawn_local(async move {
        let _ =
            obscura_mcp::http::run("127.0.0.1".to_string(), port, None, None, false, files).await;
    });
    local
        .run_until(async {
            for _ in 0..100 {
                if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
            let (err, text) = call(port, "browser_navigate", json!({ "url": fixture })).await;
            assert!(!err, "navigate failed: {text}");
            body(port).await;
        })
        .await;
    server.abort();
}

async fn page_output(port: u16) -> Value {
    let (_, text) = call(
        port,
        "browser_evaluate",
        json!({ "expression": "document.getElementById('out').textContent" }),
    )
    .await;
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

async fn file_count(port: u16, id: &str) -> String {
    let (_, text) = call(
        port,
        "browser_evaluate",
        json!({ "expression": format!("String(document.getElementById('{id}').files.length)") }),
    )
    .await;
    text
}

fn access(root: &Path) -> FileAccess {
    FileAccess {
        upload_dir: Some(root.to_path_buf()),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_single_file() {
    let (root, _) = temp_tree("single");
    let file = root.join("a.txt");
    with_server(access(&root), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#one", "paths": [p(&file)] }),
        )
        .await;
        assert!(!err, "upload failed: {text}");
        assert!(
            text.contains("a.txt (5 bytes, text/plain)"),
            "summary: {text}"
        );

        let out = page_output(port).await;
        assert_eq!(out["id"], "one", "change not received: {out}");
        assert_eq!(out["trusted"], true);
        assert_eq!(out["count"], 1);
        assert_eq!(out["files"][0]["name"], "a.txt");
        assert_eq!(out["files"][0]["size"], 5);
        assert_eq!(out["files"][0]["type"], "text/plain");
        assert_eq!(out["files"][0]["text"], "hello");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_multiple_files() {
    let (root, _) = temp_tree("multi");
    let a = root.join("a.txt");
    let b = root.join("b.json");
    with_server(access(&root), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#many", "paths": [p(&a), p(&b)] }),
        )
        .await;
        assert!(!err, "upload failed: {text}");
        assert!(text.contains("Attached 2 file(s)"), "summary: {text}");
        assert!(
            text.contains("b.json (7 bytes, application/json)"),
            "summary: {text}"
        );

        let out = page_output(port).await;
        assert_eq!(out["id"], "many", "change not received: {out}");
        assert_eq!(out["count"], 2);
        assert_eq!(out["files"][0]["text"], "hello");
        assert_eq!(out["files"][1]["name"], "b.json");
        assert_eq!(out["files"][1]["text"], "{\"k\":1}");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_several_files_without_multiple() {
    let (root, _) = temp_tree("nomulti");
    let a = root.join("a.txt");
    let b = root.join("b.json");
    with_server(access(&root), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#one", "paths": [p(&a), p(&b)] }),
        )
        .await;
        assert!(err, "expected an error, got: {text}");
        assert!(text.contains("multiple"), "message: {text}");
        assert_eq!(file_count(port, "one").await, "0");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_missing_file() {
    let (root, _) = temp_tree("missing");
    let missing = root.join("nope.txt");
    with_server(access(&root), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#one", "paths": [p(&missing)] }),
        )
        .await;
        assert!(err, "expected an error, got: {text}");
        assert!(text.contains("File not found"), "message: {text}");
        assert_eq!(file_count(port, "one").await, "0");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_paths_outside_upload_dir() {
    let (root, outside) = temp_tree("outside");
    let secret = outside.join("secret.txt");
    let dotdot = format!("{}/../outside/secret.txt", p(&root));
    let relative = "a.txt".to_string();
    let link = root.join("link.txt");
    #[cfg(unix)]
    let have_link = std::os::unix::fs::symlink(&secret, &link).is_ok();
    // Creating symlinks on Windows needs Developer Mode or admin rights.
    #[cfg(windows)]
    let have_link = std::os::windows::fs::symlink_file(&secret, &link).is_ok();
    with_server(access(&root), move |port| async move {
        let upload = move |path: String| async move {
            call(
                port,
                "browser_upload_file",
                json!({ "selector": "#one", "paths": [path] }),
            )
            .await
        };

        let (err, text) = upload(p(&secret)).await;
        assert!(
            err && text.contains("outside the upload directory"),
            "{text}"
        );

        let (err, text) = upload(dotdot).await;
        assert!(err && text.contains("'..'"), "{text}");

        let (err, text) = upload(relative).await;
        assert!(err && text.contains("must be absolute"), "{text}");

        if have_link {
            let (err, text) = upload(p(&link)).await;
            assert!(
                err && text.contains("outside the upload directory"),
                "{text}"
            );
        } else {
            eprintln!("symlink case skipped: cannot create symlinks here");
        }

        assert_eq!(file_count(port, "one").await, "0");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_wrong_or_missing_element() {
    let (root, _) = temp_tree("element");
    let a = root.join("a.txt");
    with_server(access(&root), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#txt", "paths": [p(&a)] }),
        )
        .await;
        assert!(err && text.contains("not <input type=file>"), "{text}");

        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#absent", "paths": [p(&a)] }),
        )
        .await;
        assert!(err && text.contains("Element not found"), "{text}");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabled_without_upload_dir() {
    let (root, _) = temp_tree("disabled");
    let a = root.join("a.txt");
    with_server(FileAccess::default(), move |port| async move {
        let (err, text) = call(
            port,
            "browser_upload_file",
            json!({ "selector": "#one", "paths": [p(&a)] }),
        )
        .await;
        assert!(err && text.contains("--upload-dir"), "{text}");
        assert_eq!(file_count(port, "one").await, "0");
    })
    .await;
}
