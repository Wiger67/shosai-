//! 書本模式的閱讀進度和書齋網站版（`shosai-web`）同步。
//!
//! 網站上每本書只有一份進度。這裡記住「最後一次看到的進度時間」（`base`），送出時一起附上：
//! 別的裝置在那之後讀過，網站就不收，改成問使用者要不要跳過去，不會互相蓋掉。
//! 連不到網站時，沒送出去的進度留在設定檔裡，之後再送。
//!
//! 網路都在背景執行緒，畫面不會等它。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// 翻頁停下來這麼久才送出（連續翻頁時只送最後的位置）
const DEBOUNCE: Duration = Duration::from_millis(700);
/// 連不到網站時，隔多久再試
const RETRY: Duration = Duration::from_secs(30);
/// 關閉程式時，最多等這麼久把進度送完
const QUIT_WAIT: Duration = Duration::from_secs(2);

/// 一個閱讀位置，欄位和網站版的 `progress.rs` 相同。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Position {
    /// 章節檔案，相對於書庫、用 `/` 分隔
    pub chapter: String,
    /// 這一章的第幾個字
    pub offset: u32,
    /// 那一台裝置算出來的整章字數（桌面版不提供，填 0）
    pub total: u32,
    pub percent: f32,
    pub book_title: String,
    pub chapter_title: String,
    pub device: String,
    /// 網站收到的時間
    #[serde(default)]
    pub updated: u64,
}

/// 存在設定檔裡的部分。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSettings {
    /// 網站的網址；空的就是不同步
    pub url: String,
    /// 網站有設密碼時才需要
    pub password: String,
    device: String,
    /// 書（相對於書庫的路徑）→ 同步狀態
    books: HashMap<String, BookState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct BookState {
    /// 最後一次看到的進度時間
    base: u64,
    /// 還沒送出去的進度
    pending: Option<Position>,
    /// 網站上有別台裝置更新的進度，等使用者決定之後才能送
    blocked: bool,
}

impl WebSettings {
    pub fn enabled(&self) -> bool {
        !self.url.is_empty()
    }

    /// 還有沒送出去的進度嗎？
    #[cfg(test)]
    pub fn waiting(&self) -> bool {
        self.books.values().any(|s| s.pending.is_some())
    }

    /// 改用另一個網址（或停用）。之前的同步狀態是舊網站的，不能沿用。
    pub fn set_url(&mut self, url: &str) {
        let mut url = url.trim().trim_end_matches('/').to_string();
        if !url.is_empty() && !url.contains("://") {
            url = format!("https://{url}");
        }
        if url != self.url {
            self.url = url;
            self.books.clear();
        }
    }

    /// 這台電腦的代號：網站用來分辨進度是哪一台裝置送的。
    fn device(&mut self) -> &str {
        if self.device.is_empty() {
            use std::hash::{BuildHasher, Hasher};
            let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
            self.device = format!("desktop-{random:016x}");
        }
        &self.device
    }
}

/// 路徑 → 網站用的路徑（相對於書庫、`/` 分隔）。不在書庫裡就沒有。
pub fn web_path(library: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(library).ok()?;
    Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

pub type All = BTreeMap<String, Position>;

enum Job {
    Get,
    Put { book: String, base: u64, position: Position },
}

enum Reply {
    All(Result<All, String>),
    Put { book: String, sent: Box<Position>, result: Result<Put, String> },
}

#[derive(Debug, PartialEq)]
enum Put {
    Saved(u64),
    Conflict(Position),
    /// 網站的書庫裡沒有這本書（或這一章）
    Unknown,
}

struct Worker {
    /// 用哪個網址與密碼開的
    login: (String, String),
    tx: Sender<Job>,
    rx: Receiver<Reply>,
}

impl Worker {
    fn start(login: (String, String), wake: impl Fn() + Send + 'static) -> Worker {
        let (tx, jobs) = channel::<Job>();
        let (done, rx) = channel();
        let (url, password) = login.clone();
        // 開不了執行緒時 jobs 會被丟掉，之後送工作就會失敗，當成連不到
        let _ = std::thread::Builder::new().name("web-sync".into()).spawn(move || {
            let http = Http::new(url, &password);
            for job in jobs {
                let reply = match job {
                    Job::Get => Reply::All(http.all()),
                    Job::Put { book, base, position } => {
                        let result = http.put(&book, base, &position);
                        Reply::Put { book, sent: Box::new(position), result }
                    }
                };
                if done.send(reply).is_err() {
                    return;
                }
                wake();
            }
        });
        Worker { login, tx, rx }
    }
}

/// 正在讀的書。
struct Open {
    book: String,
    /// 上一次確定的位置（章節檔案、第幾個字）
    mark: Option<(PathBuf, usize)>,
    /// 開書後還沒翻過頁，而且這台沒有自己的新進度：網站上有更新的位置就直接接著讀，不用問
    follow: bool,
    /// 最後一次翻頁的時間
    changed: Option<Instant>,
}

/// 網站回覆後，畫面要做的事。
#[derive(Debug, PartialEq)]
pub enum Event {
    /// 別的裝置讀到這裡。畫面判斷之後呼叫 `adopt`（同一個地方，或已經跳過去）或 `ask`
    Newer(Position),
    /// 網站上還沒有這本書的進度
    Missing,
}

#[derive(Default)]
pub struct WebSync {
    worker: Option<Worker>,
    open: Option<Open>,
    /// 正在等網站回覆
    busy: bool,
    /// 要向網站查最新進度
    want_get: bool,
    retry_at: Option<Instant>,
    /// 等使用者決定要不要跳過去的位置
    offer: Option<Position>,
    /// 上一次連線的結果（顯示用）
    last: Option<Result<(), String>>,
}

impl WebSync {
    /// 開了一本書。`at` 是上次讀到的地方；`chosen` 表示使用者自己指定了要看哪一章。
    pub fn opened(&mut self, st: &WebSettings, book: String, at: Option<(PathBuf, usize)>, chosen: bool) {
        let state = st.books.get(&book);
        let clean = state.is_some_and(|s| s.base > 0 && s.pending.is_none());
        let follow = !chosen && (clean || at.is_none());
        self.open = Some(Open { book, mark: at, follow, changed: None });
        self.offer = None;
        self.refresh();
    }

    pub fn closed(&mut self) {
        self.open = None;
        self.offer = None;
    }

    /// 向網站查最新進度（開書、回到視窗、改了設定）。
    pub fn refresh(&mut self) {
        self.want_get = true;
        self.retry_at = None;
    }

    /// 離開視窗：不等了，馬上送。
    pub fn flush(&mut self) {
        if let Some(o) = &mut self.open {
            o.changed = None;
        }
        self.retry_at = None;
    }

    pub fn mark(&self) -> Option<&(PathBuf, usize)> {
        self.open.as_ref().and_then(|o| o.mark.as_ref())
    }

    pub fn follows(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.follow)
    }

    pub fn offer(&self) -> Option<&Position> {
        self.offer.as_ref()
    }

    /// 使用者讀到新的地方。
    pub fn moved(&mut self, st: &mut WebSettings, at: (PathBuf, usize), mut position: Position) {
        let Some(o) = &mut self.open else { return };
        o.mark = Some(at);
        o.follow = false;
        o.changed = Some(Instant::now());
        position.device = st.device().to_string();
        let state = st.books.entry(o.book.clone()).or_default();
        // 看到提示了還繼續讀：以這台為準（提示留著，仍然可以跳過去）
        if let Some(offer) = &self.offer {
            state.base = state.base.max(offer.updated);
        }
        state.pending = Some(position);
        state.blocked = false;
    }

    /// 網站的位置和這裡一樣，或已經跳過去了。
    pub fn adopt(&mut self, st: &mut WebSettings, at: (PathBuf, usize), remote: &Position) {
        let Some(o) = &mut self.open else { return };
        o.mark = Some(at);
        let state = st.books.entry(o.book.clone()).or_default();
        *state = BookState { base: state.base.max(remote.updated), ..Default::default() };
        self.offer = None;
    }

    /// 問使用者要不要跳過去。
    pub fn ask(&mut self, st: &mut WebSettings, remote: Position) {
        let Some(o) = &mut self.open else { return };
        o.follow = false;
        st.books.entry(o.book.clone()).or_default().blocked = true;
        self.offer = Some(remote);
    }

    /// 使用者選擇留在這裡。
    pub fn stay(&mut self, st: &mut WebSettings) {
        let (Some(o), Some(offer)) = (&self.open, self.offer.take()) else { return };
        let state = st.books.entry(o.book.clone()).or_default();
        state.base = state.base.max(offer.updated);
        state.blocked = false;
    }

    /// 每一幀呼叫：收網站的回覆、送出該送的。
    pub fn poll(&mut self, st: &mut WebSettings, ctx: &eframe::egui::Context) -> Option<Event> {
        if !st.enabled() {
            *self = WebSync { open: self.open.take(), ..Default::default() };
            return None;
        }
        let login = (st.url.clone(), st.password.clone());
        if self.worker.as_ref().is_none_or(|w| w.login != login) {
            let wake = ctx.clone();
            self.worker = Some(Worker::start(login, move || wake.request_repaint()));
            self.busy = false;
            self.last = None;
            self.refresh();
        }
        let reply = self.worker.as_ref().and_then(|w| w.rx.try_recv().ok());
        let event = reply.and_then(|r| self.receive(st, r));
        // 有事情要問畫面時先不送：畫面的決定會影響該不該送
        if event.is_some() {
            ctx.request_repaint();
        } else if let Some(wait) = self.send(st) {
            ctx.request_repaint_after(wait);
        }
        event
    }

    fn receive(&mut self, st: &mut WebSettings, reply: Reply) -> Option<Event> {
        self.busy = false;
        let open = self.open.as_ref().map(|o| o.book.clone());
        let failed = match &reply {
            Reply::All(r) => r.as_ref().err(),
            Reply::Put { result, .. } => result.as_ref().err(),
        };
        self.last = Some(failed.map_or(Ok(()), |e| Err(e.clone())));
        self.retry_at = failed.map(|_| Instant::now() + RETRY);
        match reply {
            Reply::All(Err(_)) => {
                self.want_get = true;
                None
            }
            Reply::All(Ok(mut all)) => {
                let book = open?;
                let Some(remote) = all.remove(&book) else { return Some(Event::Missing) };
                self.compare(st, &book, remote)
            }
            Reply::Put { result: Err(_), .. } => None,
            Reply::Put { book, sent, result: Ok(result) } => {
                let state = st.books.entry(book.clone()).or_default();
                match result {
                    Put::Saved(updated) => {
                        state.base = state.base.max(updated);
                        // 等回覆的時候又翻了頁的話，新的位置還要再送
                        if state.pending.as_ref() == Some(&*sent) {
                            state.pending = None;
                        }
                        None
                    }
                    Put::Unknown => {
                        if state.pending.as_ref() == Some(&*sent) {
                            state.pending = None;
                        }
                        None
                    }
                    Put::Conflict(remote) if open.as_ref() == Some(&book) => self.compare(st, &book, remote),
                    // 書已經關上：留著，下次打開這本書時再問
                    Put::Conflict(_) => {
                        state.blocked = true;
                        None
                    }
                }
            }
        }
    }

    /// 正在讀的書在網站上的進度，是不是別台裝置後來才讀的。
    fn compare(&mut self, st: &mut WebSettings, book: &str, remote: Position) -> Option<Event> {
        let mine = remote.device == st.device();
        let state = st.books.entry(book.to_string()).or_default();
        if mine {
            state.base = state.base.max(remote.updated);
            state.blocked = false;
        }
        (!mine && remote.updated > state.base).then_some(Event::Newer(remote))
    }

    /// 送出下一件工作。回傳多久之後要再來看一次（沒有事要等就是 `None`）。
    fn send(&mut self, st: &WebSettings) -> Option<Duration> {
        if self.busy {
            return None;
        }
        let now = Instant::now();
        let mut wait: Option<Duration> = None;
        let mut job = self.want_get.then_some(Job::Get);
        if job.is_none() {
            for (book, state) in st.books.iter().filter(|(_, s)| !s.blocked) {
                let Some(position) = &state.pending else { continue };
                let changed = self.open.as_ref().filter(|o| o.book == *book).and_then(|o| o.changed);
                let left = changed.map_or(Duration::ZERO, |t| (t + DEBOUNCE).saturating_duration_since(now));
                if left.is_zero() {
                    job = Some(Job::Put { book: book.clone(), base: state.base, position: position.clone() });
                    break;
                }
                wait = Some(left);
            }
        }
        let Some(job) = job else { return wait };
        if let Some(left) = self.retry_at.map(|t| t.saturating_duration_since(now)).filter(|d| !d.is_zero()) {
            return Some(left);
        }
        let get = matches!(job, Job::Get);
        if self.worker.as_ref().is_some_and(|w| w.tx.send(job).is_ok()) {
            self.busy = true;
            self.want_get &= !get;
        }
        None
    }

    /// 要關閉程式了：把正在讀的進度送完，連不到就算了（下次開啟再送）。
    pub fn quit(&mut self, st: &mut WebSettings) {
        if self.worker.is_none() || !st.enabled() {
            return;
        }
        self.flush();
        self.want_get = false;
        let end = Instant::now() + QUIT_WAIT;
        loop {
            self.send(st);
            let left = end.saturating_duration_since(Instant::now());
            if !self.busy || left.is_zero() {
                return;
            }
            let Some(Ok(reply)) = self.worker.as_ref().map(|w| w.rx.recv_timeout(left)) else { return };
            if let Some(Event::Newer(remote)) = self.receive(st, reply) {
                // 來不及問了，下次打開這本書時再問
                self.ask(st, remote);
            }
            self.want_get = false;
            if self.retry_at.is_some() {
                return;
            }
        }
    }

    /// 連線狀態：（文字, 是不是出錯）。
    pub fn status(&self, st: &WebSettings) -> Option<(String, bool)> {
        if !st.enabled() {
            return None;
        }
        Some(match &self.last {
            None => ("連線中…".into(), false),
            Some(Ok(())) => ("進度已同步".into(), false),
            Some(Err(e)) => (e.clone(), true),
        })
    }
}

// ---------------------------------------------------------------------------
// 連線

#[cfg(not(target_os = "android"))]
struct Http {
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
}

#[cfg(not(target_os = "android"))]
impl Http {
    fn new(url: String, password: &str) -> Http {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            // 轉址可能轉到別的地方去，密碼與進度不跟著送
            .max_redirects(0)
            .max_redirects_will_error(false)
            .build()
            .new_agent();
        let auth = (!password.is_empty())
            .then(|| format!("Basic {}", shosai_core::export::html::base64(format!("shosai:{password}").as_bytes())));
        Http { agent, url: format!("{url}/api/progress"), auth }
    }

    fn all(&self) -> Result<All, String> {
        let mut req = self.agent.get(&self.url);
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        match Self::read(req.call())? {
            (200, body) => serde_json::from_str(&body).map_err(|_| "這個網址不是書齋網站版".to_string()),
            (status, _) => Err(Self::explain(status)),
        }
    }

    fn put(&self, book: &str, base: u64, position: &Position) -> Result<Put, String> {
        #[derive(Deserialize)]
        struct Saved {
            updated: u64,
        }
        let body = serde_json::json!({ "book": book, "base": base, "position": position }).to_string();
        let mut req = self.agent.put(&self.url).header("Content-Type", "application/json");
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        let odd = |_| "網站的回覆看不懂，版本可能不同".to_string();
        match Self::read(req.send(body))? {
            (200, body) => serde_json::from_str::<Saved>(&body).map(|s| Put::Saved(s.updated)).map_err(odd),
            (409, body) => serde_json::from_str(&body).map(Put::Conflict).map_err(odd),
            (404, _) => Ok(Put::Unknown),
            (status, _) => Err(Self::explain(status)),
        }
    }

    fn read(resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, String), String> {
        let mut resp = resp.map_err(|e| format!("連不到網站：{e}"))?;
        let body = resp.body_mut().read_to_string().map_err(|e| format!("連不到網站：{e}"))?;
        Ok((resp.status().as_u16(), body))
    }

    fn explain(status: u16) -> String {
        match status {
            401 => "網站需要密碼，或密碼不對".into(),
            404 => "這個網址不是書齋網站版".into(),
            421 => "網站不接受這個網址（伺服器要加上 --host-name）".into(),
            // Tailscale 連得到，但書齋沒在跑
            502..=504 => "連得到主機，但書齋網站沒有在執行".into(),
            _ => format!("網站回報錯誤（HTTP {status}）"),
        }
    }
}

/// 手機版沒有這個功能（用瀏覽器開網站就好）。
#[cfg(target_os = "android")]
struct Http;

#[cfg(target_os = "android")]
impl Http {
    fn new(_url: String, _password: &str) -> Http {
        Http
    }
    fn all(&self) -> Result<All, String> {
        Err("手機版不支援".into())
    }
    fn put(&self, _book: &str, _base: u64, _position: &Position) -> Result<Put, String> {
        Err("手機版不支援".into())
    }
}

/// 測試裡當成別的裝置，直接跟網站溝通。
#[cfg(test)]
pub fn fetch(url: &str) -> Result<All, String> {
    Http::new(url.into(), "").all()
}

#[cfg(test)]
pub fn push(url: &str, book: &str, base: u64, position: &Position) -> Result<(), String> {
    match Http::new(url.into(), "").put(book, base, position)? {
        Put::Saved(_) => Ok(()),
        other => Err(format!("{other:?}")),
    }
}
