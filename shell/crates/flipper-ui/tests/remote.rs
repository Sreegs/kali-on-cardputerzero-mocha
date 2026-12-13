//! The browser view's wire protocol, exercised over a real socket.
//!
//! Only built with `--features remote`.

#![cfg(feature = "remote")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use flipper_ui::pixel::{Gray8, Rect};
use flipper_ui::platform::{Frame, FrameSink, InputSource};
use flipper_ui::remote::RemoteView;
use flipper_ui::{FlipperKey, PANEL_H, PANEL_W};

fn view() -> RemoteView {
    RemoteView::bind(
        "127.0.0.1:0",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/remote"),
    )
    .expect("bind")
}

fn request(addr: std::net::SocketAddr, request: &str) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream.write_all(request.as_bytes()).expect("write");
    let mut reader = BufReader::new(stream);

    let mut status = String::new();
    reader.read_line(&mut status).expect("status line");
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("header");
        if line.trim_end().is_empty() {
            break;
        }
    }
    let mut body = Vec::new();
    reader.read_to_end(&mut body).expect("body");
    (status, body)
}

#[test]
fn serves_the_page_and_the_device_photo() {
    let view = view();
    let addr = view.addr();

    let (status, body) = request(addr, "GET / HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(status.contains("200"), "page status: {status}");
    let page = String::from_utf8_lossy(&body);
    assert!(page.contains("<canvas id=\"panel\""), "page has the panel canvas");
    // Every key of the CardputerZero keyboard is drawn, and clickable by its id,
    // and so are the buttons beside the screen.
    let keys = "1 2 3 4 5 6 7 8 9 0 del sym q w e r t y u i o p shift a s d f g h j k l ok \
                fn ctrl alt z x c v b n m space esc tab";
    for key in keys.split_whitespace() {
        assert!(page.contains(&format!("id=\"key-{key}\"")), "the page has no key-{key}");
    }
    for ctl in ["up", "down", "left", "right", "ok", "apps", "enter", "esc"] {
        assert!(page.contains(&format!("id=\"ctl-{ctl}\"")), "the page has no ctl-{ctl}");
    }
    assert!(page.contains("fetch('input'"), "the page sends keys to /input");
}

/// With nobody watching, a commit must do no work. That is what lets the view be
/// compiled into flipctl without being a tax when unused.
#[test]
fn commits_are_free_while_unwatched() {
    let mut view = view();
    assert_eq!(view.viewers(), 0);

    let pixels = vec![Gray8::WHITE; usize::from(PANEL_W) * usize::from(PANEL_H)];
    view.commit(Frame::new(&pixels, PANEL_W, PANEL_H), Rect::new(0, 0, PANEL_W, PANEL_H))
        .expect("commit");
    assert_eq!(view.viewers(), 0);
}

/// A viewer gets a whole frame, header first, as soon as one is available.
///
/// Whole frames rather than damaged regions: a single shared damage accumulator
/// is drained by whichever viewer reads first, so a second viewer or a reconnect
/// would get a partial screen. 36 KB at 30fps is affordable; a wrong screen is
/// not.
#[test]
fn streams_whole_frames_with_a_header() {
    let mut view = view();
    let addr = view.addr();

    let mut pixels = vec![Gray8::WHITE; usize::from(PANEL_W) * usize::from(PANEL_H)];
    pixels[0] = Gray8::BLACK;

    // Damage accumulated while unwatched.
    view.commit(Frame::new(&pixels, PANEL_W, PANEL_H), Rect::new(0, 0, 10, 10))
        .expect("unwatched commit");

    let mut stream = TcpStream::connect(addr).expect("connect");
    stream.write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n").expect("write");
    stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
    let mut reader = BufReader::new(stream);

    let mut status = String::new();
    reader.read_line(&mut status).expect("status");
    assert!(status.contains("200"), "stream status: {status}");
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("header");
        if line.trim_end().is_empty() {
            break;
        }
    }

    // Wait for the server to register the viewer before committing.
    for _ in 0..100 {
        if view.viewers() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(view.viewers(), 1, "the stream must register as a viewer");

    view.commit(Frame::new(&pixels, PANEL_W, PANEL_H), Rect::new(20, 20, 8, 4))
        .expect("watched commit");

    // One chunk: hex length, CRLF, body, CRLF.
    let mut size_line = String::new();
    reader.read_line(&mut size_line).expect("chunk size");
    let size = usize::from_str_radix(size_line.trim_end(), 16).expect("hex chunk size");
    let mut body = vec![0; size];
    reader.read_exact(&mut body).expect("chunk body");

    let x = u16::from_le_bytes([body[0], body[1]]);
    let y = u16::from_le_bytes([body[2], body[3]]);
    let w = u16::from_le_bytes([body[4], body[5]]);
    let h = u16::from_le_bytes([body[6], body[7]]);

    assert_eq!((x, y), (0, 0), "whole frames always start at the origin");
    assert_eq!((w, h), (PANEL_W, PANEL_H), "a whole frame, not a sub-region");
    assert_eq!(size, 8 + usize::from(w) * usize::from(h) * 2, "header plus w*h*2 RGB565 bytes");
    assert_eq!(
        u16::from_le_bytes([body[8], body[9]]),
        Gray8::BLACK.0,
        "the ink pixel at (0,0) came through"
    );
}

/// A POST becomes a key event on the same queue the buttons feed.
#[test]
fn input_posts_become_key_events() {
    let mut view = view();
    let addr = view.addr();

    for (key, down) in [(FlipperKey::View, true), (FlipperKey::Run, false)] {
        let body = format!("{{\"key\":\"{}\",\"down\":{down}}}", key.name());
        let mut stream = TcpStream::connect(addr).expect("connect");
        write!(
            stream,
            "POST /input HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("write");
        drop(stream);

        let mut got = None;
        for _ in 0..100 {
            if let Some(event) = view.poll() {
                got = Some(event);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let event = got.expect("the POST should have produced an event");
        assert_eq!(event.key, key);
        assert_eq!(event.down, down);
    }

    // An unknown key name is ignored rather than crashing the connection.
    let body = "{\"key\":\"del\",\"down\":true}";
    let mut stream = TcpStream::connect(addr).expect("connect");
    write!(
        stream,
        "POST /input HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("write");
    drop(stream);
    std::thread::sleep(Duration::from_millis(100));
    assert!(view.poll().is_none(), "there is no Del key");
}

/// The case a shared damage accumulator got wrong: a viewer that connects after
/// another has already drained it must still receive a complete screen.
#[test]
fn a_second_viewer_also_gets_a_whole_frame() {
    let mut view = view();
    let addr = view.addr();

    let mut pixels = vec![Gray8::WHITE; usize::from(PANEL_W) * usize::from(PANEL_H)];
    pixels[0] = Gray8::BLACK;

    let mut first_frames = Vec::new();
    for round in 0..2 {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n").expect("write");
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
        let mut reader = BufReader::new(stream);

        let mut line = String::new();
        reader.read_line(&mut line).expect("status");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("header");
            if header.trim_end().is_empty() {
                break;
            }
        }

        for _ in 0..100 {
            if view.viewers() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        view.commit(Frame::new(&pixels, PANEL_W, PANEL_H), Rect::new(0, 0, PANEL_W, PANEL_H))
            .expect("commit");

        // Skip any keepalive and take the first real frame.
        let (w, h) = loop {
            let mut size_line = String::new();
            reader.read_line(&mut size_line).expect("chunk size");
            let size = usize::from_str_radix(size_line.trim_end(), 16).expect("hex");
            let mut body = vec![0; size];
            reader.read_exact(&mut body).expect("body");
            let mut crlf = [0; 2];
            reader.read_exact(&mut crlf).expect("chunk crlf");
            let w = u16::from_le_bytes([body[4], body[5]]);
            let h = u16::from_le_bytes([body[6], body[7]]);
            if w != 0 && h != 0 {
                break (w, h);
            }
        };
        first_frames.push((round, w, h));
        drop(reader);
        for _ in 0..100 {
            if view.viewers() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    assert_eq!(
        first_frames,
        vec![(0, PANEL_W, PANEL_H), (1, PANEL_W, PANEL_H)],
        "both viewers must receive a complete screen"
    );
}

#[test]
fn pin_auth_gates_stream_and_input_blocks_csrf_and_unbinds_on_drop() {
    use flipper_ui::remote::AuthConfig;

    let mut view = RemoteView::bind_secured(
        &["127.0.0.1:0"],
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/remote"),
        Some(AuthConfig::new("654321".into(), true)),
    )
    .expect("bind secured");
    let addr = view.addr();
    let host = format!("127.0.0.1:{}", addr.port());

    // 1. Unauthenticated `/` serves the PIN login gate, not the KVM canvas.
    let (status, body) = request(addr, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"));
    assert!(status.contains("200"), "login gate status: {status}");
    let html = String::from_utf8_lossy(page_slice(&body));
    assert!(html.contains("Web KVM Locked"), "should serve PIN login gate");
    assert!(!html.contains("<canvas id=\"panel\""), "must not leak KVM page before login");

    // 2. Unauthenticated `/stream` and `/input` are rejected with 401.
    let (st_stream, _) = request(addr, &format!("GET /stream HTTP/1.1\r\nHost: {host}\r\n\r\n"));
    assert!(st_stream.contains("401"), "unauth stream must 401: {st_stream}");
    let payload = "{\"key\":\"ok\",\"down\":true}";
    let (st_in, _) = request(
        addr,
        &format!(
            "POST /input HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        ),
    );
    assert!(st_in.contains("401"), "unauth input must 401: {st_in}");
    assert!(view.poll().is_none(), "unauthenticated POST must not inject keys");

    // 3. DNS-rebinding Host header is rejected with 403.
    let (st_rebind, _) = request(addr, "GET / HTTP/1.1\r\nHost: evil.example.com\r\n\r\n");
    assert!(st_rebind.contains("403"), "rebinding Host must 403: {st_rebind}");

    // 4. Login with valid PIN issues HttpOnly SameSite=Strict session cookie.
    let login_body = "{\"pin\":\"654321\"}";
    let mut stream = TcpStream::connect(addr).expect("connect login");
    write!(
        stream,
        "POST /login HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Length: {}\r\n\r\n{login_body}",
        login_body.len()
    )
    .expect("write login");
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).expect("login status");
    assert!(status_line.contains("200"), "valid PIN should succeed: {status_line}");
    let mut cookie = String::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).expect("hdr");
        let ht = h.trim_end();
        if ht.is_empty() {
            break;
        }
        if let Some((_, v)) =
            ht.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        {
            cookie = v.split(';').next().unwrap_or("").trim().to_string();
            assert!(v.contains("HttpOnly") && v.contains("SameSite=Strict"));
        }
    }
    assert!(cookie.starts_with("cz_kvm="), "expected session cookie, got {cookie}");

    // A valid HTTP login cannot receive or answer a password prompt.
    assert!(view.offer_approval(flipper_ui::admin::Action::Reboot, false).is_none());
    for endpoint in ["GET /sudo/events", "POST /sudo/answer", "POST /sudo/cancel"] {
        let req = format!("{endpoint} HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\nX-Forwarded-Proto: https\r\n\r\n");
        assert!(request(addr, &req).0.contains("403"));
    }

    // 5. Cross-origin POST even with valid cookie is blocked (403).
    let (st_csrf, _) = request(
        addr,
        &format!(
            "POST /input HTTP/1.1\r\nHost: {host}\r\nOrigin: http://attacker.invalid\r\nCookie: {cookie}\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        ),
    );
    assert!(st_csrf.contains("403"), "cross-origin POST must 403: {st_csrf}");
    assert!(view.poll().is_none());

    // 6. Same-origin authenticated POST /input succeeds.
    let (st_ok, _) = request(
        addr,
        &format!(
            "POST /input HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        ),
    );
    assert!(st_ok.contains("200"), "authenticated POST /input must 200: {st_ok}");
    assert_eq!(view.poll().map(|e| e.key), Some(FlipperKey::Ok));

    // 7. Dropping RemoteView immediately closes the TCP listener so the port can be rebound.
    drop(view);
    for _ in 0..50 {
        if std::net::TcpListener::bind(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("listener port {addr} remained bound after dropping RemoteView");
}

fn page_slice(b: &[u8]) -> &[u8] {
    b
}

#[test]
fn https_approval_requires_pin_origin_and_one_live_request() {
    use flipper_ui::{
        admin::Action,
        remote::{Answer, AuthConfig},
    };
    use rustls::{
        pki_types::{pem::PemObject, CertificateDer},
        ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    };
    use std::{fs, process::Command, sync::Arc};

    // Generate an ephemeral localhost identity. Never ship a private key.
    let tmp = Command::new("mktemp").arg("-d").output().unwrap();
    assert!(tmp.status.success());
    let dir = std::path::PathBuf::from(String::from_utf8(tmp.stdout).unwrap().trim());
    let config = || AuthConfig::new("654321".into(), true).with_tls(&dir);
    assert!(config().is_err());
    let cert = Command::new("openssl")
        .current_dir(&dir)
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-keyout",
            "privkey.pem",
            "-out",
            "fullchain.pem",
        ])
        .output()
        .unwrap();
    assert!(cert.status.success(), "{}", String::from_utf8_lossy(&cert.stderr));
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(dir.join("fullchain.pem")).unwrap()).unwrap();
    let client =
        Arc::new(ClientConfig::builder().with_root_certificates(roots).with_no_client_auth());
    let auth = config().unwrap();
    fs::remove_file(dir.join("privkey.pem")).unwrap();
    assert!(config().is_err());
    fs::remove_file(dir.join("fullchain.pem")).unwrap();
    fs::remove_dir(dir).unwrap();

    let mut view =
        RemoteView::bind_secured(&["127.0.0.1:0"], Default::default(), Some(auth)).unwrap();
    let addr = view.addr();
    let host = format!("localhost:{}", addr.port());
    let origin = format!("Origin: https://{host}\r\n");
    let plain = format!("POST /login HTTP/1.1\r\nHost: {host}\r\n\r\n");
    assert!(request(addr, &plain).0.contains("403"));
    let send = |line: &str, headers: &str, body: &str, status: u16| {
        let tcp = TcpStream::connect(addr).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let conn = ClientConnection::new(client.clone(), "localhost".try_into().unwrap()).unwrap();
        let mut stream = StreamOwned::new(conn, tcp);
        write!(
            stream,
            "{line} HTTP/1.1\r\nHost: {host}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        assert!(first.starts_with(&format!("HTTP/1.1 {status} ")), "{line}: {first}");
        reader
    };
    send("GET /sudo/events", "", "", 401);
    let mut login = send("POST /login", &origin, "pin=654321", 200);
    let cookie = login
        .by_ref()
        .lines()
        .map(Result::unwrap)
        .take_while(|s| !s.is_empty())
        .find(|s| s.starts_with("Set-Cookie: __Host-cz_kvm="))
        .unwrap();
    assert!(
        cookie.contains("; Secure")
            && cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict")
    );
    let session = format!("Cookie: {}\r\n", cookie[12..].split(';').next().unwrap());
    let mut events = send("GET /sudo/events", &session, "", 200).lines();
    let mut next =
        || events.by_ref().map(Result::unwrap).find(|s| s.starts_with("data: ")).unwrap();
    assert_eq!(next(), "data: null");
    let ticket = view.offer_approval(Action::Reboot, false).unwrap();
    let id_of = |event: String| {
        event.split("\"id\":\"").nth(1).unwrap().split('"').next().unwrap().to_string()
    };
    let id = id_of(next());
    let header = format!("{session}X-CZ-Request: {id}\r\n");
    let valid = format!("{origin}{header}");
    send("POST /sudo/answer", &header, "test", 403);
    send("POST /sudo/answer", &format!("Origin: https://other.invalid\r\n{header}"), "test", 403);
    send("POST /sudo/answer", &valid, "two\nlines", 400);
    assert!(ticket.take().is_none());
    send("POST /sudo/answer", &valid, "test", 204);
    assert!(matches!(ticket.take(),Some(Answer::Password(p)) if p.as_str()=="test"));
    assert!(view.poll_raw().is_none() && view.poll().is_none());
    assert_eq!(next(), "data: null");
    let retry = view.offer_approval(Action::Reboot, true).unwrap();
    let event = next();
    assert!(event.contains("\"retry\":true"));
    let new_id = id_of(event);
    assert_ne!(id, new_id);
    send("POST /sudo/answer", &valid, "test", 409);
    send("POST /sudo/cancel", &valid.replace(&id, &new_id), "", 204);
    assert!(matches!(retry.take(), Some(Answer::Cancel)));
    assert_eq!(next(), "data: null");
    let expired = view.offer_approval(Action::Shutdown, false).unwrap();
    let old = id_of(next());
    drop(expired);
    send("POST /sudo/answer", &valid.replace(&id, &old), "test", 409);

    // A certificate or mode change must disconnect even an idle stream.
    assert_eq!(next(), "data: null");
    drop(view);
    assert_eq!(events.next().unwrap().unwrap(), "");
    match events.next() {
        None => {}
        Some(Err(e))
            if matches!(
                e.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
            ) => {}
        other => panic!("stale approval stream: {other:?}"),
    }
}
