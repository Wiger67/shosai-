//! 閱讀進度：全部裝置共用，存成一個 JSON 檔（放在書庫外面，書庫維持唯讀）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    /// 讀到哪一章（相對於書庫的路徑）
    pub chapter: String,
    /// 在這一章的第幾個字，以及當時這一章共幾個字（內容改過、換了模式時用比例換算）
    pub offset: u32,
    pub total: u32,
    /// 全書進度（0–1）
    pub percent: f32,
    /// 顯示用：書名與章名
    pub book_title: String,
    pub chapter_title: String,
    /// 哪一台裝置存的
    pub device: String,
    /// 伺服器收到的時間（毫秒）。各裝置的時鐘不一定準，所以不採用裝置送來的時間
    #[serde(default)]
    pub updated: u64,
}

pub type All = BTreeMap<String, Position>;

pub struct Progress {
    file: PathBuf,
    all: Mutex<All>,
}

pub enum Saved {
    Ok(u64),
    /// 別的裝置在這之後讀過：不覆蓋，回傳那邊的位置
    Conflict(Position),
}

impl Progress {
    pub fn open(dir: &Path) -> std::io::Result<Progress> {
        std::fs::create_dir_all(dir)?;
        let file = dir.join("progress.json");
        let all = match std::fs::read(&file) {
            // 壞掉的檔案不能默默當成空的：下一次存檔就會把全部進度蓋掉
            Ok(b) => serde_json::from_slice(&b).map_err(std::io::Error::other)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => All::new(),
            Err(e) => return Err(e),
        };
        // 啟動時就確認寫得進去（容器的帳號常常設錯），不要等讀到一半才發現進度沒存
        let probe = dir.join(".write-test");
        std::fs::write(&probe, b"")?;
        std::fs::remove_file(&probe)?;
        Ok(Progress { file, all: Mutex::new(all) })
    }

    pub fn all(&self) -> All {
        self.all.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `base`：這台裝置最後一次看到的進度時間。
    pub fn save(&self, book: &str, mut pos: Position, base: u64) -> std::io::Result<Saved> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        let old = all.get(book);
        if let Some(old) = old.filter(|o| o.device != pos.device && o.updated > base) {
            return Ok(Saved::Conflict(old.clone()));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        pos.updated = now.max(old.map_or(0, |o| o.updated + 1));
        let updated = pos.updated;
        let mut next = all.clone();
        next.insert(book.to_string(), pos);
        // 先寫暫存檔再改名：寫到一半斷電也不會弄壞原本的檔案
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
        std::fs::rename(&tmp, &self.file)?;
        *all = next;
        Ok(Saved::Ok(updated))
    }
}
