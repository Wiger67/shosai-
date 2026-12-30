//! 書本模式的 HTML 片段（給網站版用）。
//!
//! 只輸出結構，直排、分頁、字級都交給瀏覽器與 CSS：
//! 注音是 `<ruby>`、著重號是 `<em>`、縱中橫是 `<span class="tcy">`、插圖是 `<figure class="plate">`。

use std::fmt::Write as _;

use super::html::escape;
use crate::novel::{ruby_spans, NBlock, Span};

/// `image`：圖片網址要換成什麼。
pub fn blocks_to_html(blocks: &[NBlock], image: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    for b in blocks {
        match b {
            NBlock::Heading { level, spans } => {
                let level = (*level).clamp(1, 6);
                let _ = writeln!(out, "<h{level}>{}</h{level}>", spans_to_html(spans));
            }
            NBlock::Para(spans) => lines(spans, "", &mut out),
            NBlock::Quote(spans) => lines(spans, " class=\"quote\"", &mut out),
            NBlock::Pre(text) => {
                let _ = writeln!(out, "<pre>{}</pre>", escape(text));
            }
            NBlock::Image { url, alt } => {
                let _ = writeln!(
                    out,
                    "<figure class=\"plate\"><img src=\"{}\" alt=\"{}\"></figure>",
                    escape(&image(url)),
                    escape(alt)
                );
            }
            NBlock::Scene => out.push_str("<p class=\"scene\">◇　◇　◇</p>\n"),
            NBlock::PageBreak => out.push_str("<div class=\"pagebreak\"></div>\n"),
        }
    }
    out
}

/// 段內換行另起一段（同樣首行縮排）；段首原有的空白去掉，縮排由 CSS 決定。
fn lines(spans: &[Span], attr: &str, out: &mut String) {
    let mut all: Vec<Vec<Span>> = vec![Vec::new()];
    for s in spans {
        for (i, part) in s.text.split('\n').enumerate() {
            if i > 0 {
                all.push(Vec::new());
            }
            let Some(line) = all.last_mut() else { continue };
            let text = if line.is_empty() { part.trim_start() } else { part };
            if !text.is_empty() {
                line.push(Span { text: text.to_string(), ..s.clone() });
            }
        }
    }
    for line in all.iter().filter(|l| !l.is_empty()) {
        let _ = writeln!(out, "<p{attr}>{}</p>", spans_to_html(line));
    }
}

fn spans_to_html(spans: &[Span]) -> String {
    let mut out = String::new();
    for s in spans {
        let (mut open, mut close) = (String::new(), String::new());
        for (on, tag) in [(s.strong, "strong"), (s.emph, "em"), (s.weak, "small")] {
            if on {
                let _ = write!(open, "<{tag}>");
                close.insert_str(0, &format!("</{tag}>"));
            }
        }
        out.push_str(&open);
        match &s.ruby {
            Some(r) => push_ruby(&s.text, r, &mut out),
            None => out.push_str(&tcy(&s.text)),
        }
        out.push_str(&close);
    }
    out
}

fn push_ruby(base: &str, ruby: &str, out: &mut String) {
    let _ = write!(out, "<ruby>{}<rt>{}</rt></ruby>", escape(base), escape(ruby));
}

/// 一段文字轉成 HTML，其中的 `｜漢字《かんじ》` 變成 `<ruby>`。
pub(super) fn ruby_text(t: &str) -> String {
    let mut out = String::new();
    for s in ruby_spans(t) {
        match &s.ruby {
            Some(r) => push_ruby(&s.text, r, &mut out),
            None => out.push_str(&escape(&s.text)),
        }
    }
    out
}

/// 縱中橫：兩位以內的數字、`!?` `!!` 這類成對的半形標點，直排時橫向並排在一格。
fn tcy(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    let mut prev_word = false;
    while let Some(c) = rest.chars().next() {
        let run = |f: fn(char) -> bool| rest.find(|c: char| !f(c)).unwrap_or(rest.len());
        let mark = |c: char| c == '!' || c == '?';
        if c.is_ascii_graphic() && !mark(c) {
            // 連續的西文整段看：整段剛好是一兩位數字才算
            let n = run(|c| c.is_ascii_graphic() && c != '!' && c != '?');
            let word = &rest[..n];
            if n <= 2 && !prev_word && word.bytes().all(|b| b.is_ascii_digit()) {
                let _ = write!(out, "<span class=\"tcy\">{word}</span>");
            } else {
                out.push_str(&escape(word));
            }
            prev_word = true;
            rest = &rest[n..];
        } else if mark(c) {
            let n = run(|c| c == '!' || c == '?');
            if n == 2 && !prev_word {
                let _ = write!(out, "<span class=\"tcy\">{}</span>", &rest[..n]);
            } else {
                out.push_str(&rest[..n]);
            }
            rest = &rest[n..];
        } else {
            let mut b = [0; 4];
            out.push_str(&escape(c.encode_utf8(&mut b)));
            // 「Room 12」的數字屬於前面的西文，不橫排
            prev_word = prev_word && c == ' ';
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(md: &str) -> String {
        blocks_to_html(&crate::novel::blocks(md), &|u| format!("/img/{u}"))
    }

    #[test]
    fn novel_markup() {
        assert_eq!(
            html("　　她看著｜魔導書《グリモワール》。\n　　走了。"),
            "<p>她看著<ruby>魔導書<rt>グリモワール</rt></ruby>。</p>\n<p>走了。</p>\n"
        );
        assert_eq!(html("*重要*的**事**"), "<p><em>重要</em>的<strong>事</strong></p>\n");
        assert_eq!(html("---"), "<p class=\"scene\">◇　◇　◇</p>\n");
        assert!(html("![圖](a.png)").contains("src=\"/img/a.png\""));
    }

    #[test]
    fn tate_chu_yoko() {
        assert_eq!(tcy("第12章"), "第<span class=\"tcy\">12</span>章");
        assert_eq!(tcy("2026年"), "2026年");
        assert_eq!(tcy("什麼!?"), "什麼<span class=\"tcy\">!?</span>");
        assert_eq!(tcy("A4紙 Room 12"), "A4紙 Room 12");
        assert_eq!(tcy("a<b"), "a&lt;b");
    }
}
