//! 書庫的唯讀存取：把網址裡的相對路徑對應到檔案、列出資料夾、整理成書。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use shosai_core::export::html::{doc_to_html_with, escape, HtmlOptions};
use shosai_core::export::novel::blocks_to_html;
use shosai_core::library::{CustomOrder, SortKey, SortOptions, IGNORED_DIRS};
use shosai_core::novel::{self, NBlock, NovelBook, NovelChapter, TitleCache};
use shosai_core::{Book, Entry, EntryKind, Library};

/// 掃描結果可以沿用多久：連續點幾個資料夾時不必每次都重掃整個書庫。
const SCAN_TTL: Duration = Duration::from_secs(3);

pub struct Store {
    root: PathBuf,
    /// 解開符號連結後的根目錄，用來確認檔案真的在書庫裡
    canonical: PathBuf,
    scanned: Mutex<Option<(Instant, Arc<Library>)>>,
    titles: Mutex<TitleCache>,
    words: Mutex<HashMap<PathBuf, (Option<SystemTime>, usize)>>,
}

#[derive(Debug)]
pub enum Fail {
    NotFound,
    Other(String),
}

impl From<shosai_core::Error> for Fail {
    fn from(e: shosai_core::Error) -> Self {
        Fail::Other(e.to_string())
    }
}

#[derive(Serialize)]
pub struct Item {
    pub path: String,
    pub name: String,
    /// `dir`（再往裡面找）、`book`（點了就讀）、`note`、`pdf`
    pub kind: &'static str,
    /// 裡面有幾篇
    pub count: usize,
    pub cover: Option<String>,
}

#[derive(Serialize)]
pub struct Listing {
    pub path: String,
    pub name: String,
    /// 這個資料夾裡（含子資料夾）有文章，可以整個當成一本書讀
    pub readable: bool,
    pub items: Vec<Item>,
}

#[derive(Serialize)]
pub struct ChapterInfo {
    pub path: String,
    pub title: String,
    pub volume: Option<String>,
    pub words: usize,
}

#[derive(Serialize)]
pub struct BookInfo {
    pub path: String,
    pub title: String,
    pub author: String,
    pub cover: Option<String>,
    pub chapters: Vec<ChapterInfo>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    pub fn new(root: &Path) -> std::io::Result<Store> {
        let root = std::path::absolute(root)?;
        let canonical = root.canonicalize()?;
        if !canonical.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotADirectory, "書庫必須是資料夾"));
        }
        Ok(Store { root, canonical, scanned: Mutex::default(), titles: Mutex::default(), words: Mutex::default() })
    }

    /// 網址裡的相對路徑 → 書庫裡的檔案。
    ///
    /// 不接受 `..`、絕對路徑、隱藏檔（`.shosai` 裡有 Nextcloud 密碼），也不跟著符號連結離開書庫。
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, Fail> {
        if rel.is_empty() {
            return Ok(self.root.clone());
        }
        let bad = |c: &str| {
            c.is_empty()
                || c.starts_with('.')
                || c.contains(['\\', '\0'])
                || (cfg!(windows) && c.contains(':'))
                || IGNORED_DIRS.contains(&c)
        };
        if rel.split('/').any(bad) {
            return Err(Fail::NotFound);
        }
        let path = self.root.join(rel.split('/').collect::<PathBuf>());
        match path.canonicalize() {
            Ok(real) if real.starts_with(&self.canonical) => Ok(path),
            _ => Err(Fail::NotFound),
        }
    }

    /// 圖片或 PDF（網站只送出這兩種原始檔）。
    pub fn asset(&self, rel: &str) -> Result<PathBuf, Fail> {
        let path = self.resolve(rel)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let ok = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "pdf");
        if ok && path.is_file() {
            Ok(path)
        } else {
            Err(Fail::NotFound)
        }
    }

    fn rel(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
    }

    fn scan(&self) -> Result<Arc<Library>, Fail> {
        let mut cached = lock(&self.scanned);
        if let Some((at, lib)) = &*cached {
            if at.elapsed() < SCAN_TTL {
                return Ok(lib.clone());
            }
        }
        let mut lib = Library::open(&self.root)?;
        // 桌面版拖曳排出來的順序存在書庫裡；沒有排過的照名稱
        let opts = SortOptions { key: SortKey::Custom, ..Default::default() };
        lib.sort(&opts, &CustomOrder::load(&self.root));
        let lib = Arc::new(lib);
        *cached = Some((Instant::now(), lib.clone()));
        Ok(lib)
    }

    pub fn list(&self, rel: &str) -> Result<Listing, Fail> {
        let dir = self.resolve(rel)?;
        let lib = self.scan()?;
        let entries = lib.children_of(&dir).ok_or(Fail::NotFound)?;
        let items = entries.iter().filter_map(|e| self.item(e)).collect();
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Listing { path: rel.to_string(), name, readable: count(entries) > 0, items })
    }

    fn item(&self, e: &Entry) -> Option<Item> {
        let mut name = e.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| e.name.clone());
        let mut cover = None;
        let n = count(&e.children);
        let kind = match e.kind {
            EntryKind::Markdown => "note",
            EntryKind::Pdf => "pdf",
            EntryKind::Book | EntryKind::Dir => {
                name = e.name.clone();
                cover = novel::find_cover(&e.path).and_then(|p| self.rel(&p));
                if e.kind == EntryKind::Book {
                    if let Ok(b) = Book::open(&e.path) {
                        name = b.meta.title;
                    }
                }
                if e.children.is_empty() {
                    return None;
                }
                if n > 0 && (e.kind == EntryKind::Book || cover.is_some() || looks_like_book(&e.children)) {
                    "book"
                } else {
                    "dir"
                }
            }
        };
        Some(Item { path: self.rel(&e.path)?, name, kind, count: n, cover })
    }

    pub fn book(&self, rel: &str) -> Result<BookInfo, Fail> {
        let path = self.resolve(rel)?;
        let nb = if path.is_dir() {
            let lib = self.scan()?;
            let children = lib.children_of(&path).ok_or(Fail::NotFound)?;
            let book = shosai_core::book::is_book(&path).then(|| Book::open(&path)).transpose()?;
            NovelBook::with_cache(&path, children, book.as_ref(), &mut lock(&self.titles))
        } else if shosai_core::is_markdown(&path) {
            let title = shosai_core::book::chapter_title(&path);
            let chapters = vec![NovelChapter { path: path.clone(), title: title.clone(), volume: None }];
            NovelBook { root: path, title, author: String::new(), cover: None, chapters }
        } else {
            return Err(Fail::NotFound);
        };
        let words = self.count_words(&nb.chapters);
        let chapters = nb
            .chapters
            .into_iter()
            .zip(words)
            .filter_map(|(c, words)| {
                Some(ChapterInfo { path: self.rel(&c.path)?, title: c.title, volume: c.volume, words })
            })
            .collect();
        let cover = nb.cover.and_then(|p| self.rel(&p));
        Ok(BookInfo { path: rel.to_string(), title: nb.title, author: nb.author, cover, chapters })
    }

    /// 各章字數。改過的檔案才重讀，分給幾個執行緒同時讀。
    fn count_words(&self, chapters: &[NovelChapter]) -> Vec<usize> {
        let count_one = |c: &NovelChapter| {
            let stamp = std::fs::metadata(&c.path).and_then(|m| m.modified()).ok();
            if let Some((s, n)) = lock(&self.words).get(&c.path) {
                if stamp.is_some() && *s == stamp {
                    return *n;
                }
            }
            let n = std::fs::read_to_string(&c.path).map_or(0, |t| novel::word_count(&t));
            lock(&self.words).insert(c.path.clone(), (stamp, n));
            n
        };
        let size = chapters.len().div_ceil(8).max(16);
        std::thread::scope(|s| {
            let jobs: Vec<_> = chapters
                .chunks(size)
                .map(|part| s.spawn(move || part.iter().map(count_one).collect::<Vec<_>>()))
                .collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
        })
    }

    /// 一章的 HTML。`novel`：書本模式（簡化過的結構）；否則保留表格、數學式等完整格式。
    pub fn chapter(&self, rel: &str, novel: bool) -> Result<String, Fail> {
        let path = self.resolve(rel)?;
        if !shosai_core::is_markdown(&path) || !path.is_file() {
            return Err(Fail::NotFound);
        }
        let bytes = std::fs::read(&path).map_err(|e| Fail::Other(e.to_string()))?;
        let text = String::from_utf8_lossy(&bytes);
        let base = path.parent().unwrap_or(&self.root);
        let image = |url: &str| self.image_url(base, url);
        let title = || format!("<h1>{}</h1>\n", escape(&shosai_core::book::chapter_title(&path)));
        if novel {
            let blocks = novel::blocks(&text);
            let has_title = matches!(blocks.first(), Some(NBlock::Heading { level: 1, .. }));
            let html = blocks_to_html(&blocks, &image);
            Ok(if has_title { html } else { title() + &html })
        } else {
            let doc = shosai_core::hmd::parse(&text);
            // 前綴讓文章裡的標題 id 不會和網頁本身的元件撞名
            let html = doc_to_html_with(&doc, &HtmlOptions { prefix: "c-", font_pt: 12.0, ruby: true, image: &image });
            Ok(if doc.starts_with_h1() { html } else { title() + &html })
        }
    }

    fn image_url(&self, base: &Path, url: &str) -> String {
        if url.contains("://") || url.starts_with("data:") || url.starts_with("//") {
            return url.to_string();
        }
        let decoded = shosai_core::export::percent_decode_pub(url.split(['?', '#']).next().unwrap_or(url));
        let mut path = PathBuf::new();
        for c in base.join(&decoded).components() {
            match c {
                Component::ParentDir => {
                    path.pop();
                }
                Component::CurDir => {}
                c => path.push(c),
            }
        }
        self.rel(&path).map(|r| format!("/api/file?p={}", encode(&r))).unwrap_or_default()
    }
}

/// 裡面（含子資料夾）有幾篇 Markdown。
fn count(entries: &[Entry]) -> usize {
    entries.iter().map(|e| usize::from(e.kind == EntryKind::Markdown) + count(&e.children)).sum()
}

/// 資料夾要當成一本書還是一層分類：直接放著文章，或子資料夾叫「第○卷」「01 第1卷」「Vol.1」的是書。
fn looks_like_book(children: &[Entry]) -> bool {
    let volume = |name: &str| {
        // 前面的排序編號不算：「01 第1卷」「02_第二部」
        let name = name.to_lowercase();
        let n = name.trim_start_matches(|c: char| c.is_numeric() || c.is_whitespace() || "-_.、．".contains(c));
        n.is_empty()
            || n.starts_with("vol")
            || (n.starts_with('第') && n.contains(['卷', '部', '冊', '集', '章', '巻', '篇']))
    };
    children.iter().any(|e| e.kind == EntryKind::Markdown)
        || children.iter().any(|e| e.kind == EntryKind::Dir && volume(&e.name))
}

/// 網址參數編碼（`/` 保留，看起來比較清楚）。
pub fn encode(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_folders_make_a_book() {
        let dir = |name: &str| Entry {
            path: name.into(),
            name: name.into(),
            kind: EntryKind::Dir,
            children: Vec::new(),
            modified: None,
            created: None,
        };
        for names in [["01 第1卷", "02 第2卷"], ["第一部", "番外"], ["Vol.1", "Vol.2"], ["01", "02"]] {
            assert!(looks_like_book(&names.map(dir)), "{names:?}");
        }
        assert!(!looks_like_book(&["義妹生活", "86"].map(dir)[..1]));
        assert!(!looks_like_book(&["義妹生活", "無職轉生"].map(dir)));
    }
}
