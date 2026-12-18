//! Explicit real-Edge regression: an isolated persistent profile must keep
//! cookies across the production browser adapter's close/reopen boundary.
#![cfg(windows)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use um_gateway::login::{CredentialField, LaunchRequest, LoginBrowserFactory, SystemBrowserFactory};

fn respond_to_browser(mut stream: std::net::TcpStream) {
    // Edge may connect before writing anything. Only the listener polls.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut raw = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        if raw.len() >= 16384 {
            return;
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(length) => raw.extend_from_slice(&buffer[..length]),
        }
        if raw.windows(4).any(|part| part == b"\r\n\r\n") {
            break;
        }
    }
    let request = String::from_utf8_lossy(&raw);
    let seed = request.starts_with("GET /seed ");
    let restored = request.lines().any(|line| {
        line.to_ascii_lowercase().starts_with("cookie:") && line.contains("um_fixture=retained")
    });
    let script = if !seed && restored {
        "localStorage.setItem('token','cookie-restored')"
    } else {
        "localStorage.removeItem('token')"
    };
    let body = format!("<!doctype html><script>{script}</script>");
    let cookie = if seed {
        "Set-Cookie: um_fixture=retained; Max-Age=86400; Path=/; SameSite=Lax\r\n"
    } else {
        ""
    };
    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(response.as_bytes());
}

#[test]
fn fixture_ignores_abandoned_connections_and_waits_for_complete_headers() {
    use std::net::{Shutdown, TcpStream};

    for complete in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        // Windows accepts can inherit non-blocking mode from the listener.
        server.set_nonblocking(true).unwrap();
        client.write_all(b"GET /seed HTTP/1.1\r\n").unwrap();
        let worker = thread::spawn(move || respond_to_browser(server));
        if complete {
            // Hold back the rest of the headers until we know no partial
            // response has been sent. Bound this check to avoid a deadlock.
            client
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let error = client.peek(&mut [0u8; 1]).unwrap_err();
            assert!(matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ));
            client.write_all(b"Host: localhost\r\n\r\n").unwrap();
        }
        client.shutdown(Shutdown::Write).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        worker.join().unwrap();
        if complete {
            assert!(response.starts_with("HTTP/1.1 200 "));
            assert!(response.contains("Set-Cookie: um_fixture=retained;"));
        } else {
            assert!(response.is_empty(), "abandoned navigation was served");
        }
    }
}

#[test]
#[ignore = "requires installed Edge; only uses an isolated profile and loopback fixture"]
fn real_edge_persists_cookie_across_close_and_reopen() {
    let temp = support::TempDir::new("um-rust-browser-persistence-");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stopped = Arc::new(AtomicBool::new(false));
    let stop_server = stopped.clone();
    let server = thread::spawn(move || {
        // A speculative preconnect must not hold up the actual navigation.
        thread::scope(|scope| {
            while !stop_server.load(Ordering::SeqCst) {
                let (stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("loopback fixture: {error}"),
                };
                scope.spawn(move || respond_to_browser(stream));
            }
        });
    });

    let factory = SystemBrowserFactory;
    let request = LaunchRequest {
        executable: factory.resolve_browser().expect("installed Edge"),
        profile_dir: temp.path().join("isolated-profile"),
        headful: false,
        start_minimized: false,
        display: None,
        initial_url: "about:blank".into(),
    };
    let mut first = factory.launch(&request).expect("first browser");
    first.page().goto(&format!("{base}/seed")).unwrap();
    first.close().expect("first close");
    drop(first);

    let mut second = factory.launch(&request).expect("reopened browser");
    second.page().goto(&format!("{base}/check")).unwrap();
    let restored = second.page().read_token();
    second.close().expect("second close");
    drop(second);
    stopped.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(
        restored.as_deref(),
        Some("cookie-restored"),
        "persistent cookie was lost across browser close"
    );
}

#[test]
#[ignore = "requires installed Edge; uses only fixture form values and an isolated profile"]
fn real_edge_replaces_credentials_and_submits_without_spurious_input_events() {
    let temp = support::TempDir::new("um-rust-browser-form-");
    let factory = SystemBrowserFactory;
    let mut browser = factory
        .launch(&LaunchRequest {
            executable: factory.resolve_browser().expect("installed Edge"),
            profile_dir: temp.path().join("isolated-profile"),
            headful: false,
            start_minimized: false,
            display: None,
            initial_url: "about:blank".into(),
        })
        .expect("isolated browser");
    let html = r#"
        <!doctype html><meta charset="utf-8">
        <form>
          <input id="account" value="old-fixture-account">
          <input id="password" type="password" value="old-fixture-password">
          <input id="empty">
          <input id="hydrating" disabled>
          <input id="disabled-filled" disabled value="fixture">
          <input id="aria-filled" aria-disabled="true" value="fixture">
          <input id="zero-width-filled" style="width:0;padding:0;border:none" value="fixture">
          <input id="pending" readonly>
          <input class="duplicate" value="first"><input class="duplicate" value="second">
          <input id="locked" readonly value="read-only">
          <button id="submit">Sign in</button>
        </form>
        <input id="protected-account" type="email" value="saved-fixture@example.test">
        <input id="committing" type="text" value="saved">
        <input id="redrawn" type="text">
        <input id="wrong-redraw" type="text">
        <p id="committed-once" hidden>single replacement</p>
        <p id="protected-replaced" hidden>protected account replaced once</p>
        <p id="accepted" hidden>accepted</p>
        <p id="invalid-input" hidden>unexpected empty or synthetic input</p>
        <script>
          // Simulate a browser committing a protected suggestion at key-up and
          // moving the caret to the end after Ctrl+A. No extra input events allowed.
          const committing = document.querySelector('#committing');
          const nativeValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
          const match = committing.matches.bind(committing);
          let visible = false, commits = 0;
          Object.defineProperty(committing, 'value', {
            get: () => visible ? nativeValue.get.call(committing) : ''
          });
          committing.matches = s => s === ':-webkit-autofill' ? !visible : match(s);
          committing.addEventListener('keyup', e => {
            if (!e.isTrusted) return;
            visible = true;
            committing.setSelectionRange(committing.value.length, committing.value.length);
          });
          committing.addEventListener('input', e => {
            commits++;
            document.querySelector('#committed-once').hidden =
              !e.isTrusted || commits !== 1 || committing.value !== 'chosen';
          });
          document.querySelector('#redrawn').addEventListener('input', e => {
            const field = document.createElement('input');
            field.id = 'redrawn';
            field.value = e.target.value;
            e.target.replaceWith(field);
          });
          document.querySelector('#wrong-redraw').addEventListener('input', e => {
            const field = document.createElement('input');
            field.id = 'wrong-redraw';
            field.value = 'different';
            e.target.replaceWith(field);
          });
          const protectedAccount = document.querySelector('#protected-account');
          const accountValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
          const nativeMatches = protectedAccount.matches.bind(protectedAccount);
          const nativeSelect = protectedAccount.select.bind(protectedAccount);
          let prefillReadable = false;
          let protectedInputs = 0;
          Object.defineProperty(protectedAccount, 'value', {
            get: () => prefillReadable ? accountValue.get.call(protectedAccount) : ''
          });
          protectedAccount.matches = selector =>
            selector === ':-webkit-autofill' ? !prefillReadable : nativeMatches(selector);
          protectedAccount.select = () => {
            if (prefillReadable) nativeSelect();
          };
          protectedAccount.addEventListener('keydown', event => {
            if (event.isTrusted) prefillReadable = true;
          });
          protectedAccount.addEventListener('input', event => {
            prefillReadable = true;
            protectedInputs++;
            document.querySelector('#protected-replaced').hidden = !(
              event.isTrusted && protectedInputs === 1 &&
              protectedAccount.value === 'configured-fixture@example.test'
            );
          });
          const account = document.querySelector('#account');
          const password = document.querySelector('#password');
          let events = 0;
          let submits = 0;
          for (const field of [account, password]) {
            field.addEventListener('input', event => {
              events++;
              if (!event.isTrusted || !field.value) {
                document.querySelector('#invalid-input').hidden = false;
              }
            });
          }
          document.querySelector('form').addEventListener('submit', event => {
            event.preventDefault();
            submits++;
            const duplicates = Array.from(document.querySelectorAll('.duplicate'));
            document.querySelector('#accepted').hidden = !(
              events === 2 && submits === 1 &&
              account.value === 'fixture-account' &&
              password.value === 'fixture-password' &&
              duplicates.map(field => field.value).join(',') === 'first,second' &&
              document.querySelector('#locked').value === 'read-only'
            );
          });
        </script>"#;
    let encoded = html
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect::<String>();
    let page = browser.page();
    page.goto(&format!("data:text/html,{encoded}")).unwrap();
    assert_eq!(
        page.credential_field(&["#protected-account"]),
        CredentialField::ProtectedAutofill
    );
    page.fill(&["#protected-account"], "configured-fixture@example.test")
        .expect("replace, rather than append to, the saved account");
    assert!(page.any_visible(&["#protected-replaced"]));
    page.fill(&["#committing"], "chosen")
        .expect("replace after key-up");
    assert!(page.any_visible(&["#committed-once"]));
    assert!(page.fill(&["#wrong-redraw"], "chosen").is_err());
    page.fill(&["#redrawn"], "chosen")
        .expect("verify the unique replacement input");
    assert_eq!(
        page.credential_value(&["#redrawn"]).unwrap().as_deref(),
        Some("chosen")
    );
    assert_eq!(page.credential_field(&["#account"]), CredentialField::Filled);
    assert_eq!(page.credential_field(&["#empty"]), CredentialField::Empty);
    for selector in [
        "#hydrating",
        "#pending",
        "#disabled-filled",
        "#aria-filled",
        "#zero-width-filled",
        "#locked",
    ] {
        assert_eq!(page.credential_field(&[selector]), CredentialField::Missing);
    }
    assert_eq!(page.credential_field(&["#absent"]), CredentialField::Missing);
    assert_eq!(
        page.credential_field(&[".duplicate"]),
        CredentialField::Ambiguous
    );
    assert!(page.fill(&[".duplicate"], "changed").is_err());
    assert!(page.fill(&["#locked"], "changed").is_err());
    page.fill(&["#account"], "fixture-account").unwrap();
    page.fill(&["#password"], "fixture-password").unwrap();
    let observation = page.observe_controls(&["#submit", "[id=submit]"]).unwrap();
    assert_eq!((observation.matched, observation.visible), (1, 1));
    let clicked = observation.target.expect("single submit button");
    page.click(&clicked).unwrap();
    assert!(
        !page.any_visible(&["#invalid-input"]),
        "filling triggered unexpected input events"
    );
    assert!(
        page.any_visible(&["#accepted"]),
        "the form did not accept exactly one submission"
    );
    page.goto(&format!("data:text/html,{encoded}%20")).unwrap();
    assert!(page.click(&clicked).is_err(), "replacement page has no selected target");
    assert!(!page.any_visible(&["#accepted"]));
    page.goto("data:text/html,%3Cinput%20id=userNameInput%3E%3Cinput%20id=passwordInput%20type=password%3E")
        .unwrap();
    // A replacement document with the right selectors is still not a trusted origin.
    for selectors in [
        um_gateway::login::UMPASS_ACCOUNT_SELECTORS.as_slice(),
        um_gateway::login::UMPASS_PASSWORD_SELECTORS.as_slice(),
    ] {
        assert!(page.fill(selectors, "fixture").is_err());
        assert_eq!(page.credential_field(selectors), CredentialField::Empty);
    }
    browser.close().expect("close isolated browser");
}

#[test]
#[ignore = "isolated real Edge with an interactive window"]
fn real_edge_hides_login_form_until_confirmation() {
    let temp = support::TempDir::new("um-quiet-form-");
    let factory = SystemBrowserFactory;
    let mut browser = factory.launch(&LaunchRequest {
        executable: factory.resolve_browser().unwrap(),
        profile_dir: temp.path().join("profile"),
        headful: true,
        start_minimized: true,
        display: None,
        initial_url: "about:blank".into(),
    }).unwrap();
    let page = browser.page();
    let html = r#"<button id="entry" style="position:fixed;left:48%;top:52%" onclick="if (event.detail===0 &amp;&amp; document.hidden) this.hidden=true">Continue with UMPASS</button>
        <input id="user"><input type="password" id="pass">
        <span id="submitButton" tabindex="4" role="button">Sign in</span>
        <div id="prompt" hidden>Confirm</div>
        <script>
        let early = !document.hidden;
        let submitted = 0;
        document.querySelector('#submitButton').onclick = event => {
            submitted++;
            if (event.detail === 0 && document.hidden && window.ready && submitted === 1)
                document.body.id = 'submitted';
        };
        document.onvisibilitychange = () => {
            if (!document.hidden && !window.ready) early = true;
            if (!document.hidden && window.ready && !early) document.querySelector('#prompt').hidden = false;
        };
        document.querySelector('#pass').oninput = () => {
            window.ready = document.hidden && !early;
            document.body.id = window.ready ? 'quiet' : 'early';
        };
        </script>"#;
    let encoded = html.bytes().map(|byte| format!("%{byte:02X}")).collect::<String>();
    page.goto(&format!("data:text/html,{encoded}")).unwrap();
    let entry = page.observe_controls(&["#entry"]).unwrap().target.unwrap();
    assert!(page.activate_background_sso(&entry, "about:blank").is_err());
    assert!(page.any_visible(&["#entry"]));
    page.activate_background_sso(&entry, &page.url()).unwrap();
    assert!(!page.any_visible(&["#entry"]));
    page.fill(&["#user"], "fixture").unwrap();
    page.fill(&["#pass"], "fixture").unwrap();
    assert!(page.any_visible(&["body#quiet"]), "form surfaced before confirmation");
    let submit = page.one_visible(&["span#submitButton[role=\"button\"]"]).unwrap();
    assert!(page.submit_background_form(&submit, "about:blank").is_err());
    page.submit_background_form(&submit, &page.url()).unwrap();
    assert!(page.any_visible(&["body#submitted"]), "minimized custom submit was lost");
    page.reveal_for_confirmation().unwrap();
    for _ in 0..40 {
        if page.any_visible(&["#prompt"]) { break; }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(page.any_visible(&["#prompt"]));
    browser.close().unwrap();
}
