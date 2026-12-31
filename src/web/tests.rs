use super::*;
use axum::body::to_bytes;
use tower::ServiceExt;

const ADMIN: &str = "76561190000000001";
const BASE: &str = "https://panel.example";

fn test_app(name: &str) -> Shared {
    let root = env::temp_dir().join(format!("astro-web-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let paths = Paths::new(&root);
    for dir in [paths.saves(), paths.backups(), paths.config(), paths.state()] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(paths.saves().join("A$1.savegame"), "world").unwrap();
    fs::write(paths.settings_ini(), "[/Script/Astro.AstroServerSettings]\nConsolePassword=topsecret\n").unwrap();
    let config = WebConfig { base: BASE.into(), admins: vec![ADMIN.into()] };
    app(config, paths, Arc::new(Control::new(Config::default())), |_| Ok("is_valid:true\n".into()))
}

async fn send(
    app: &Shared,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    let response = router(app.clone()).oneshot(request.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = String::from_utf8_lossy(&to_bytes(body, 1 << 20).await.unwrap()).into_owned();
    (parts.status, parts.headers, body)
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test);
}

#[test]
fn web_url_matches_what_browsers_send() {
    for (url, origin) in [
        ("http://192.0.2.1:80/", "http://192.0.2.1"),
        ("https://Panel.example:443", "https://panel.example"),
        ("https://panel.example/", "https://panel.example"),
        ("http://localhost:8080", "http://localhost:8080"),
        ("http://192.0.2.1:443", "http://192.0.2.1:443"),
        ("https://panel.example:80", "https://panel.example:80"),
        ("http://[2001:db8::80]", "http://[2001:db8::80]"),
        ("", ""),
    ] {
        assert_eq!(as_origin(url), origin);
    }
}

#[test]
fn everything_private_needs_a_session() {
    run(async {
        let app = test_app("anon");
        for (method, path) in [
            ("GET", "/api/status"),
            ("GET", "/api/log"),
            ("GET", "/api/players"),
            ("GET", "/api/settings"),
            ("GET", "/api/files"),
            ("GET", "/files/saves/A$1.savegame"),
            ("POST", "/api/action"),
            ("POST", "/api/kick"),
            ("POST", "/api/category"),
            ("POST", "/api/command"),
            ("POST", "/api/settings"),
            ("POST", "/api/delete-backup"),
            ("POST", "/api/logout"),
        ] {
            for cookie in ["", "__Host-session=", "__Host-session=guess"] {
                let (code, ..) = send(&app, method, path, &[("cookie", cookie), ("x-astro", "1")], "{}").await;
                assert_eq!(code, StatusCode::UNAUTHORIZED, "{method} {path}");
            }
        }
    });
}

#[test]
fn requests_from_other_sites_are_refused() {
    run(async {
        let app = test_app("csrf");
        app.control.set_state(State::Running);
        let cookie = format!("__Host-session={}", app.sessions.create(ADMIN).unwrap());
        let body = r#"{"action":"stop"}"#;
        let (code, ..) = send(&app, "POST", "/api/action", &[("cookie", &cookie)], body).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (code, ..) = send(
            &app,
            "POST",
            "/api/action",
            &[("cookie", &cookie), ("x-astro", "1"), ("origin", "https://evil.example")],
            body,
        )
        .await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        assert_eq!(app.control.take_action(), None);
        let (code, ..) =
            send(&app, "POST", "/api/action", &[("cookie", &cookie), ("x-astro", "1"), ("origin", BASE)], body).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(app.control.take_action(), Some(Action::Stop));
    });
}

#[test]
fn login_lets_in_admins_only() {
    run(async {
        let app = test_app("login");
        let (code, headers, _) = send(&app, "GET", "/login", &[], "").await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert!(headers["location"].to_str().unwrap().starts_with(auth::STEAM));
        let set = headers["set-cookie"].to_str().unwrap();
        assert!(set.contains("HttpOnly") && set.contains("Secure") && set.contains("SameSite=Lax"));
        let cookie = set.split(';').next().unwrap();
        let state = cookie.split_once('=').unwrap().1;

        let query = |id: &str| {
            let pairs = auth::tests::answer(BASE, state, id);
            pairs.iter().map(|(k, v)| format!("{k}={}", auth::encode(v))).collect::<Vec<_>>().join("&")
        };
        let stranger = "76561190000000002";
        let (_, headers, _) = send(&app, "GET", &format!("/auth?{}", query(stranger)), &[("cookie", cookie)], "").await;
        assert_eq!(headers["location"], format!("/?denied={stranger}"));
        assert!(!headers.get_all("set-cookie").iter().any(|c| c.to_str().unwrap().starts_with("__Host-session")));
        // Without the cookie from /login the same answer is worthless.
        let (_, headers, _) = send(&app, "GET", &format!("/auth?{}", query(ADMIN)), &[], "").await;
        assert_eq!(headers["location"], "/?login=failed");

        let (_, headers, _) = send(&app, "GET", &format!("/auth?{}", query(ADMIN)), &[("cookie", cookie)], "").await;
        assert_eq!(headers["location"], "/");
        let session = headers
            .get_all("set-cookie")
            .iter()
            .map(|c| c.to_str().unwrap())
            .find(|c| c.starts_with("__Host-session="))
            .unwrap();
        let session = session.split(';').next().unwrap();
        let (code, _, body) = send(&app, "GET", "/api/status", &[("cookie", session)], "").await;
        assert_eq!(code, StatusCode::OK, "{body}");
        send(&app, "POST", "/api/logout", &[("cookie", session), ("x-astro", "1")], "").await;
        let (code, ..) = send(&app, "GET", "/api/status", &[("cookie", session)], "").await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    });
}

#[test]
fn files_and_secrets_stay_inside() {
    run(async {
        let app = test_app("files");
        let cookie = format!("__Host-session={}", app.sessions.create(ADMIN).unwrap());
        let auth = [("cookie", cookie.as_str()), ("x-astro", "1")];
        let (code, _, body) = send(&app, "GET", "/files/saves/A$1.savegame", &auth, "").await;
        assert_eq!((code, body.as_str()), (StatusCode::OK, "world"));
        for path in [
            "/files/saves/..%2Fconfig%2FAstroServerSettings.ini",
            "/files/..%2Fconfig/AstroServerSettings.ini",
            "/files/config/AstroServerSettings.ini",
        ] {
            assert_eq!(send(&app, "GET", path, &auth, "").await.0, StatusCode::NOT_FOUND, "{path}");
        }
        for path in ["/api/settings", "/api/status", "/api/log"] {
            assert!(!send(&app, "GET", path, &auth, "").await.2.contains("topsecret"), "{path}");
        }
        app.control.set_state(State::Running);
        for (path, body) in [
            ("/api/command", r#"{"command":"DSSaveGame\nDSServerShutdown"}"#),
            ("/api/command", r#"{"command":"quit"}"#),
            ("/api/category", r#"{"name":"a\" Admin","category":"Admin"}"#),
            ("/api/category", r#"{"name":"a","category":"Owner"}"#),
            ("/api/action", r#"{"action":"restore"}"#),
        ] {
            assert_eq!(send(&app, "POST", path, &auth, body).await.0, StatusCode::BAD_REQUEST, "{path} {body}");
        }
        let outside = r#"{"name":"../config/AstroServerSettings.ini"}"#;
        assert_eq!(send(&app, "POST", "/api/delete-backup", &auth, outside).await.0, StatusCode::NOT_FOUND);
        assert!(app.paths.settings_ini().exists());
        let (_, headers, _) = send(&app, "GET", "/", &[], "").await;
        assert!(headers["content-security-policy"].to_str().unwrap().contains("default-src 'none'"));
    });
}
