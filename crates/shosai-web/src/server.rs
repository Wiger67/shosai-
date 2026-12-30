//! 網址與權限。書庫只讀不寫，唯一會寫入的是閱讀進度。

use std::net::IpAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use tower::ServiceExt as _;
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeFile;

use crate::library::{Fail, Store};
use crate::progress::{Position, Progress, Saved};

pub struct App {
    pub store: Store,
    pub progress: Progress,
    /// 設定了就要登入（帳號固定為 `shosai`）
    pub password: Option<String>,
    /// 額外允許的主機名稱（自己的網域）
    pub hosts: Vec<String>,
}

type Shared = State<Arc<App>>;

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Fail::NotFound => (StatusCode::NOT_FOUND, "找不到這個檔案".to_string()),
            Fail::Other(e) => (StatusCode::INTERNAL_SERVER_ERROR, e),
        }
        .into_response()
    }
}

pub fn router(app: Arc<App>) -> Router {
    let html = "text/html; charset=utf-8";
    let js = "text/javascript; charset=utf-8";
    let css = "text/css; charset=utf-8";
    let asset = |mime: &'static str, body: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], body) })
    };
    Router::new()
        .route("/", asset(html, include_str!("../assets/index.html")))
        .route("/app.js", asset(js, include_str!("../assets/app.js")))
        .route("/pager.js", asset(js, include_str!("../assets/pager.js")))
        .route("/app.css", asset(css, include_str!("../assets/app.css")))
        .route("/icon.svg", asset("image/svg+xml", include_str!("../../shosai/assets/shosai.svg")))
        .route("/api/list", get(list))
        .route("/api/book", get(book))
        .route("/api/chapter", get(chapter))
        .route("/api/progress", get(progress).put(save_progress))
        .layer(CompressionLayer::new())
        // 圖片與 PDF 不壓縮：本來就壓縮過，PDF 還要能只讀一段
        .route("/api/file", get(file))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// 每個請求都先過這裡：檢查主機名稱與密碼，並加上安全性標頭。
async fn guard(State(app): Shared, req: Request, next: Next) -> Response {
    let mut resp = if !host_allowed(req.headers(), &app.hosts) {
        (StatusCode::MISDIRECTED_REQUEST, "不允許的主機名稱；用自己的網域時請加上 --host-name").into_response()
    } else if !authorized(req.headers(), app.password.as_deref()) {
        let ask = HeaderValue::from_static("Basic realm=\"shosai\", charset=\"UTF-8\"");
        (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, ask)], "需要密碼").into_response()
    } else {
        next.run(req).await
    };
    let h = resp.headers_mut();
    // 文章可能夾帶 HTML（尤其是網路上抓來的）：一律不執行裡面的程式碼
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; \
             connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

/// 只回應自己認得的主機名稱：IP、`localhost`、區域網路名稱與 Tailscale（`*.ts.net`）。
///
/// 防止 DNS rebinding：外面的網頁把自己的網域指到這台機器，藉你的瀏覽器讀走書庫。
fn host_allowed(headers: &HeaderMap, extra: &[String]) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else { return false };
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    !name.is_empty()
        && (name.parse::<IpAddr>().is_ok()
            || !name.contains('.')
            || [".localhost", ".local", ".lan", ".home.arpa", ".ts.net"].iter().any(|s| name.ends_with(s))
            || extra.iter().any(|h| h.eq_ignore_ascii_case(&name)))
}

fn authorized(headers: &HeaderMap, password: Option<&str>) -> bool {
    let Some(password) = password else { return true };
    let want = format!("Basic {}", shosai_core::export::html::base64(format!("shosai:{password}").as_bytes()));
    let got = headers.get(header::AUTHORIZATION).map(|v| v.as_bytes()).unwrap_or_default();
    // 比對時間不隨「前面對了幾個字」改變
    got.len() == want.len() && got.iter().zip(want.as_bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    p: String,
    /// `novel` 或 `rich`
    #[serde(default)]
    view: String,
}

/// 讀檔、排數學式都會卡住執行緒，放到背景去做。
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, Fail> + Send + 'static) -> Result<T, Fail> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(Fail::Other(e.to_string())))
}

async fn list(State(app): Shared, Query(q): Query<PathQuery>) -> Result<Response, Fail> {
    blocking(move || app.store.list(&q.p)).await.map(|l| Json(l).into_response())
}

async fn book(State(app): Shared, Query(q): Query<PathQuery>) -> Result<Response, Fail> {
    blocking(move || app.store.book(&q.p)).await.map(|b| Json(b).into_response())
}

async fn chapter(State(app): Shared, Query(q): Query<PathQuery>) -> Result<Response, Fail> {
    let html = blocking(move || app.store.chapter(&q.p, q.view == "novel")).await?;
    Ok(Json(serde_json::json!({ "html": html })).into_response())
}

async fn file(State(app): Shared, Query(q): Query<PathQuery>, req: Request<Body>) -> Result<Response, Fail> {
    let path = blocking(move || app.store.asset(&q.p)).await?;
    let mut resp = ServeFile::new(path).oneshot(req).await.unwrap_or_else(|e| match e {}).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    Ok(resp)
}

async fn progress(State(app): Shared) -> Response {
    Json(app.progress.all()).into_response()
}

#[derive(Deserialize)]
struct SaveBody {
    book: String,
    base: u64,
    position: Position,
}

async fn save_progress(State(app): Shared, Json(b): Json<SaveBody>) -> Result<Response, Fail> {
    blocking(move || {
        // 只記書庫裡真的有的東西
        app.store.resolve(&b.book)?;
        app.store.resolve(&b.position.chapter)?;
        match app.progress.save(&b.book, b.position, b.base).map_err(|e| Fail::Other(e.to_string()))? {
            Saved::Ok(updated) => Ok(Json(serde_json::json!({ "updated": updated })).into_response()),
            Saved::Conflict(p) => Ok((StatusCode::CONFLICT, Json(p)).into_response()),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup(name: &str, password: Option<&str>) -> (Tmp, Router) {
        let dir = std::env::temp_dir().join(format!("shosai-web-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("書庫");
        std::fs::create_dir_all(lib.join("小說/第一卷")).unwrap();
        std::fs::create_dir_all(lib.join(".shosai")).unwrap();
        std::fs::write(dir.join("秘密.md"), "秘密").unwrap();
        std::fs::write(lib.join(".shosai/nextcloud.md"), "密碼").unwrap();
        std::fs::create_dir_all(lib.join(".shosai-trash/刪掉的書")).unwrap();
        std::fs::write(lib.join(".shosai-trash/刪掉的書/01.md"), "刪掉的").unwrap();
        std::fs::write(lib.join(".shosai-trash/刪掉的書/01.png"), "刪掉的").unwrap();
        std::fs::write(lib.join("小說/第一卷/01.md"), "# 相遇\n\n她｜笑《わら》了。\n\n![](../圖%201.png)\n").unwrap();
        std::fs::write(lib.join("小說/第一卷/02.md"), "沒有標題 $x$").unwrap();
        std::fs::write(lib.join("小說/圖 1.png"), b"0123456789").unwrap();
        let app = App {
            store: Store::new(&lib).unwrap(),
            progress: Progress::open(&dir.join("data")).unwrap(),
            password: password.map(str::to_string),
            hosts: vec!["books.example.com".into()],
        };
        (Tmp(dir), router(Arc::new(app)))
    }

    fn request(uri: &str) -> axum::http::request::Builder {
        Request::builder().uri(uri).header("host", "localhost:8787")
    }

    async fn send(r: &Router, req: Request) -> (StatusCode, String) {
        let resp = r.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    async fn fetch(r: &Router, path: &str, p: &str) -> (StatusCode, String) {
        send(r, request(&format!("{path}?p={}", crate::library::encode(p))).body(Body::empty()).unwrap()).await
    }

    #[tokio::test]
    async fn reads_library() {
        let (_t, r) = setup("reads", None);
        let (s, b) = fetch(&r, "/api/list", "").await;
        assert!(s.is_success() && b.contains("\"kind\":\"book\"") && b.contains("\"count\":2"), "{b}");
        let (_, b) = fetch(&r, "/api/book", "小說").await;
        assert!(b.contains("相遇") && b.contains("第一卷"), "{b}");
        let q = |view: &str| format!("/api/chapter?view={view}&p={}", crate::library::encode("小說/第一卷/01.md"));
        for view in ["novel", "rich"] {
            let (_, b) = send(&r, request(&q(view)).body(Body::empty()).unwrap()).await;
            assert!(b.contains("<ruby>笑<rt>わら</rt></ruby>"), "{b}");
            let img = "/api/file?p=%E5%B0%8F%E8%AA%AA/%E5%9C%96%201.png";
            assert!(b.contains(img), "{b}");
            let (s, b) = send(&r, request(img).header("range", "bytes=2-4").body(Body::empty()).unwrap()).await;
            assert_eq!((s, b.as_str()), (StatusCode::PARTIAL_CONTENT, "234"));
        }
        // 沒有一級標題的章補上章名
        let (_, b) = fetch(&r, "/api/chapter", "小說/第一卷/02.md").await;
        assert!(b.contains("<h1>"), "{b}");
    }

    #[tokio::test]
    async fn stays_inside_library() {
        let (t, r) = setup("inside", None);
        let abs = t.0.join("秘密.md").to_string_lossy().into_owned();
        for p in [
            "../秘密.md",
            "小說/../../秘密.md",
            "..\\秘密.md",
            ".shosai/nextcloud.md",
            ".shosai-trash",
            ".shosai-trash/刪掉的書",
            ".shosai-trash/刪掉的書/01.md",
            ".shosai-trash/刪掉的書/01.png",
            "/etc/passwd",
            &abs,
            "小說//第一卷",
        ] {
            for api in ["/api/chapter", "/api/file", "/api/list", "/api/book"] {
                assert_eq!(fetch(&r, api, p).await.0, StatusCode::NOT_FOUND, "{api} {p}");
            }
        }
        for api in ["/api/list", "/api/book"] {
            let (_, b) = fetch(&r, api, "").await;
            assert!(!b.contains("刪掉的") && !b.contains("shosai-trash"), "{api} {b}");
        }
        // 原始檔只送圖片與 PDF
        assert_eq!(fetch(&r, "/api/file", "小說/第一卷/01.md").await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn host_and_password() {
        let (_t, r) = setup("auth", Some("密碼"));
        let get = |host: &str, auth: Option<&str>| {
            let mut b = Request::builder().uri("/").header("host", host);
            if let Some(a) = auth {
                b = b.header("authorization", a);
            }
            b.body(Body::empty()).unwrap()
        };
        let good = format!("Basic {}", shosai_core::export::html::base64("shosai:密碼".as_bytes()));
        assert_eq!(send(&r, get("localhost", None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(send(&r, get("localhost", Some("Basic abc"))).await.0, StatusCode::UNAUTHORIZED);
        for ok in ["localhost:8787", "192.168.1.2:8787", "[::1]:8787", "nas", "nas.tail1.ts.net", "books.example.com"] {
            assert_eq!(send(&r, get(ok, Some(&good))).await.0, StatusCode::OK, "{ok}");
        }
        for bad in ["evil.com", "ts.net.evil.com", "x.books.example.com"] {
            assert_eq!(send(&r, get(bad, Some(&good))).await.0, StatusCode::MISDIRECTED_REQUEST, "{bad}");
        }
    }

    #[tokio::test]
    async fn progress_conflict() {
        let (t, r) = setup("progress", None);
        let put = |device: &str, offset: u32, base: u64| {
            let body = serde_json::json!({ "book": "小說", "base": base, "position": {
                "chapter": "小說/第一卷/01.md", "offset": offset, "total": 100, "percent": 0.5,
                "book_title": "小說", "chapter_title": "相遇", "device": device } });
            request("/api/progress")
                .method("PUT")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let updated = |b: &str| serde_json::from_str::<serde_json::Value>(b).unwrap()["updated"].as_u64().unwrap();
        let (s, b) = send(&r, put("手機", 10, 0)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let first = updated(&b);
        // 同一台裝置連續存不算衝突；另一台沒看過最新進度就要存，擋下來
        assert_eq!(send(&r, put("手機", 20, 0)).await.0, StatusCode::OK);
        let (s, b) = send(&r, put("平板", 5, first)).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(b.contains("\"offset\":20"), "{b}");
        assert_eq!(send(&r, put("平板", 30, updated(&b))).await.0, StatusCode::OK);
        // 重新啟動後還在
        let again = Progress::open(&t.0.join("data")).unwrap().all();
        assert_eq!(again["小說"].offset, 30);
    }
}
