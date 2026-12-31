"""把桌面版書齋的書本模式進度搬到網站版（一次性）。

  python import-desktop.py https://機器名稱.xxx.ts.net          只列出會搬什麼
  python import-desktop.py https://機器名稱.xxx.ts.net --send   真的送出

用書的資料夾名稱對應網站書庫最上層的書。同一本書在幾個書庫都有紀錄時，取讀得比較後面的。
網站上已經有進度的書一律跳過。網站有設密碼時，用環境變數 SHOSAI_WEB_PASSWORD 提供。
桌面版的設定檔只讀不寫；不在預設位置時用 SHOSAI_DATA 指定。
"""

import base64
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

STR = r'"((?:[^"\\]|\\.)*)"'
ESC = {"n": "\n", "r": "\r", "t": "\t", "0": "\0"}


def unescape(s):
    """RON 字串裡的跳脫字元。"""
    def one(m):
        return chr(int(m[1], 16)) if m[1] else ESC.get(m[2], m[2])
    return re.sub(r"\\(?:u\{([0-9a-fA-F]+)\}|(.))", one, s, flags=re.S)


def desktop_positions(file):
    """[(書的資料夾, 章節的相對路徑, 第幾個字)]，路徑都用 `/`。"""
    app = re.search(r'"app":\s*' + STR, file.read_text(encoding="utf-8"), re.S)
    if not app:
        sys.exit(f"{file} 不是桌面版的設定檔")
    settings = unescape(app[1])
    start = settings.find("novel_pos:{")
    out, at = [], start + len("novel_pos:{")
    entry = re.compile(STR + r":\(" + STR + r",(\d+)\),?", re.S)
    while start >= 0 and (m := entry.match(settings, at)):
        at = m.end()
        root, chapter = (unescape(m[i]).replace("\\", "/") for i in (1, 2))
        if chapter.startswith(root + "/"):
            out.append((root, chapter[len(root) + 1:], int(m[3])))
    return out


def main():
    args = [a for a in sys.argv[1:] if a != "--send"]
    send = "--send" in sys.argv
    if len(args) != 1 or args[0].startswith("-"):
        sys.exit(__doc__)
    base = args[0].rstrip("/")
    file = os.environ.get("SHOSAI_DATA") or Path(os.environ.get("APPDATA", "")) / "Shosai/data/app.ron"
    positions = desktop_positions(Path(file))

    def call(path, body=None):
        req = urllib.request.Request(base + path, method="PUT" if body else "GET")
        if password := os.environ.get("SHOSAI_WEB_PASSWORD"):
            req.add_header("Authorization", "Basic " + base64.b64encode(f"shosai:{password}".encode()).decode())
        if body:
            req.add_header("Content-Type", "application/json")
            req.data = json.dumps(body).encode()
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.load(r)

    done = call("/api/progress")
    for item in call("/api/list")["items"]:
        book = item["path"]
        mine = [(c, n) for root, c, n in positions if root.rsplit("/", 1)[-1] == book]
        if item["kind"] != "book" or not mine:
            continue
        if book in done:
            print(f"跳過　{book}：網站上已經有進度")
            continue
        info = call("/api/book?p=" + urllib.parse.quote(book))
        chapters = info["chapters"]
        index = {c["path"]: i for i, c in enumerate(chapters)}
        found = [(index[f"{book}/{c}"], n) for c, n in mine if f"{book}/{c}" in index]
        if not found:
            print(f"跳過　{book}：網站上找不到那一章")
            continue
        i, offset = max(found)
        words = [c["words"] for c in chapters]
        percent = (sum(words[:i]) + min(offset, words[i])) / max(1, sum(words))
        chapter = chapters[i]
        where = f"{chapter['volume'] or ''}／{chapter['title']}，第 {offset} 字（全書 {percent:.1%}）"
        if send:
            position = {
                "chapter": chapter["path"], "offset": offset, "total": 0, "percent": percent,
                "book_title": info["title"], "chapter_title": chapter["title"], "device": "desktop-import",
            }
            try:
                # base 0：剛好有別的裝置先存了，伺服器會擋下來，不會蓋掉
                call("/api/progress", {"book": book, "base": 0, "position": position})
            except urllib.error.HTTPError as e:
                print(f"失敗　{book}：" + ("網站上剛有新的進度" if e.code == 409 else f"HTTP {e.code}"))
                continue
        print(f"{'已送出' if send else '會搬　'}　{book}：{where}")
    if not send:
        print("\n以上只是預覽，加上 --send 才會送出。")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
