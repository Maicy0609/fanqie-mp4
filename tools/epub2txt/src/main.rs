//! epub2txt: convert an EPUB into fanqie-mp4 device book files.
//!
//! Output mirrors the TF card: `<out>/books/<book_id>/<index>.txt`
//! (chapter format `title\n\nparagraph…`, same as the sync layer
//! writes) plus the book merged into `<out>/shelf/index.txt`
//! (`FQSHELF/1` via reader-core, so the format cannot drift).
//! `--single <file>` writes one plain-text file instead. Images,
//! styles, scripts and cover pages are discarded.
//!
//! EPUB parsing: `epub` crate (GPL-3.0-or-later,
//! https://crates.io/crates/epub), compatible with this repo's
//! GPL-3.0. HTML-to-text is hand-written here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use epub::doc::{EpubDoc, NavPoint};
use reader_core::shelf::{LocalBook, Shelf};

struct Args {
    input: PathBuf,
    out: PathBuf,
    single: Option<PathBuf>,
    book_id: Option<String>,
}

const USAGE: &str = "usage: epub2txt <book.epub> [--out DIR] [--single FILE] [--book-id ID]";

fn parse_args() -> Result<Args, String> {
    let mut input = None;
    let mut out = PathBuf::from("epub-out");
    let mut single = None;
    let mut book_id = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(it.next().ok_or("--out needs a directory")?),
            "--single" => single = Some(PathBuf::from(it.next().ok_or("--single needs a file")?)),
            "--book-id" => book_id = Some(it.next().ok_or("--book-id needs a value")?),
            "-h" | "--help" => return Err(USAGE.into()),
            other if !other.starts_with('-') && input.is_none() => {
                input = Some(PathBuf::from(other))
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        input: input.ok_or(USAGE)?,
        out,
        single,
        book_id,
    })
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let Some(end) = tail.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// XHTML → paragraphs; drops head/script/style/svg/title content.
fn html_to_paragraphs(html: &str) -> Vec<String> {
    let lower = html.to_lowercase();
    let mut text = String::new();
    let mut i = 0;
    while i < html.len() {
        if html[i..].starts_with('<') {
            let Some(close) = html[i..].find('>') else {
                break;
            };
            let tag = lower[i + 1..i + close].trim().to_string();
            let name = tag
                .trim_start_matches('/')
                .split([' ', '/', '\t'])
                .next()
                .unwrap_or("")
                .to_string();
            if matches!(name.as_str(), "head" | "script" | "style" | "svg" | "title")
                && !tag.starts_with('/')
            {
                let needle = format!("</{name}>");
                match lower[i + close..].find(&needle) {
                    Some(p) => i += close + p + needle.len(),
                    None => break,
                }
                continue;
            }
            if matches!(
                name.as_str(),
                "p" | "div"
                    | "br"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "li"
                    | "tr"
                    | "blockquote"
                    | "section"
                    | "article"
                    | "hr"
            ) {
                text.push('\n');
            }
            i += close + 1;
        } else {
            let next = html[i..].find('<').map(|p| i + p).unwrap_or(html.len());
            text.push_str(&decode_entities(&html[i..next]));
            i = next;
        }
    }
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect()
}

fn flatten_toc(points: &[NavPoint], map: &mut HashMap<PathBuf, String>) {
    for p in points {
        let label = p.label.split_whitespace().collect::<Vec<_>>().join(" ");
        if !label.is_empty() {
            let key = PathBuf::from(p.content.to_string_lossy().split('#').next().unwrap_or(""));
            map.entry(key).or_insert(label);
        }
        flatten_toc(&p.children, map);
    }
}

/// Stable numeric id for a local book (FNV-1a over title+author).
fn derive_book_id(title: &str, author: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in title.bytes().chain(author.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{}", h % 9_000_000_000_000_000 + 1_000_000_000_000_000)
}

struct Chapter {
    title: String,
    paragraphs: Vec<String>,
}

/// Some EPUBs pack many chapters into one spine file; split on
/// standalone chapter-heading paragraphs (CHAPTER XIX. / 第X章…).
fn is_chapter_heading(p: &str) -> bool {
    let p = p.trim();
    if p.chars().count() > 40 {
        return false;
    }
    let upper = p.to_uppercase();
    if let Some(rest) = upper.strip_prefix("CHAPTER ") {
        let rest = rest.trim_end_matches('.');
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ');
    }
    if p.starts_with('第') {
        return p.contains('章') || p.contains('节') || p.contains('回');
    }
    false
}

fn split_chapters(chapters: Vec<Chapter>) -> Vec<Chapter> {
    let mut out: Vec<Chapter> = Vec::new();
    for c in chapters {
        let mut cur = Chapter {
            title: c.title,
            paragraphs: Vec::new(),
        };
        for p in c.paragraphs {
            if is_chapter_heading(&p) && !cur.paragraphs.is_empty() {
                out.push(cur);
                cur = Chapter {
                    title: p,
                    paragraphs: Vec::new(),
                };
            } else if is_chapter_heading(&p) {
                cur.title = p;
            } else {
                cur.paragraphs.push(p);
            }
        }
        if !cur.paragraphs.is_empty() {
            out.push(cur);
        }
    }
    out
}

fn run(args: Args) -> Result<(), String> {
    let mut doc = EpubDoc::new(&args.input).map_err(|e| format!("open epub: {e:?}"))?;
    let title = doc
        .get_title()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| {
            args.input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "未命名".into())
        });
    let author = doc.mdata("creator").map(|m| m.value.clone());
    let cover_id = doc.get_cover_id();
    let nav_id = doc.get_nav_id();
    let mut toc_titles = HashMap::new();
    flatten_toc(&doc.toc, &mut toc_titles);

    let mut chapters: Vec<Chapter> = Vec::new();
    for i in 0..doc.spine.len() {
        let item = &doc.spine[i];
        if !item.linear
            || Some(&item.idref) == cover_id.as_ref()
            || Some(&item.idref) == nav_id.as_ref()
        {
            continue;
        }
        if !doc.set_current_chapter(i) {
            continue;
        }
        let Some((html, _mime)) = doc.get_current_str() else {
            continue;
        };
        let path = doc.get_current_path().unwrap_or_default();
        let mut paragraphs = html_to_paragraphs(&html);
        if paragraphs.is_empty() {
            continue;
        }
        let toc_title = toc_titles
            .get(&path)
            .or_else(|| toc_titles.get(path.file_name().map(Path::new).unwrap_or(&path)));
        let chapter_title = match toc_title {
            Some(t) => {
                if paragraphs.first().map(String::as_str) == Some(t.as_str()) {
                    paragraphs.remove(0);
                }
                t.clone()
            }
            None if paragraphs.len() > 1 && paragraphs[0].chars().count() <= 60 => {
                paragraphs.remove(0)
            }
            None => format!("第{}章", chapters.len() + 1),
        };
        if paragraphs.is_empty() {
            continue;
        }
        chapters.push(Chapter {
            title: chapter_title,
            paragraphs,
        });
    }
    let chapters = split_chapters(chapters);
    if chapters.is_empty() {
        return Err("no text chapters found in epub".into());
    }
    let word_count: u64 = chapters
        .iter()
        .flat_map(|c| &c.paragraphs)
        .map(|p| p.chars().filter(|c| !c.is_whitespace()).count() as u64)
        .sum();
    let author_disp = author.as_deref().unwrap_or("-");

    if let Some(single) = &args.single {
        let mut out = format!("{title}\n");
        if let Some(a) = &author {
            out.push_str(&format!("{a}\n"));
        }
        for c in &chapters {
            out.push_str(&format!("\n{}\n\n{}\n", c.title, c.paragraphs.join("\n")));
        }
        if let Some(parent) = single.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(single, out).map_err(|e| e.to_string())?;
        println!(
            "{title} / {author_disp}: {} chapters, {word_count} chars -> {}",
            chapters.len(),
            single.display()
        );
        return Ok(());
    }

    let book_id = args
        .book_id
        .unwrap_or_else(|| derive_book_id(&title, author.as_deref().unwrap_or("")));
    let book_dir = args.out.join("books").join(&book_id);
    std::fs::create_dir_all(&book_dir).map_err(|e| e.to_string())?;
    for (idx, c) in chapters.iter().enumerate() {
        let body = format!("{}\n\n{}\n", c.title, c.paragraphs.join("\n"));
        std::fs::write(book_dir.join(format!("{idx}.txt")), body).map_err(|e| e.to_string())?;
    }

    let shelf_dir = args.out.join("shelf");
    std::fs::create_dir_all(&shelf_dir).map_err(|e| e.to_string())?;
    let index_path = shelf_dir.join("index.txt");
    let mut shelf = std::fs::read_to_string(&index_path)
        .map(|t| Shelf::parse_index(&t).shelf)
        .unwrap_or_else(|_| Shelf::new());
    shelf.remove(&book_id);
    let mut book = LocalBook::new(book_id.clone(), title.clone());
    book.author = author.clone();
    book.word_count = Some(word_count);
    book.chapter_count = Some(chapters.len() as u64);
    book.local_latest_chapter = chapters.len() as u32;
    book.remote_latest_chapter = Some(chapters.len() as u32);
    shelf.add(book);
    std::fs::write(&index_path, shelf.to_index_string()).map_err(|e| e.to_string())?;

    println!(
        "{title} / {author_disp}: {} chapters, {word_count} chars, book_id={book_id} -> {} (+ shelf/index.txt)",
        chapters.len(),
        book_dir.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse_args().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("epub2txt: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_non_text_and_keeps_paragraphs() {
        let html = "<html><head><title>T</title><style>p{}</style></head><body>\
            <h1>第一章 &amp; 开始</h1><p>他说&#8220;好&#8221;。</p>\
            <img src=\"x.jpg\"/><script>evil()</script><p>第二段&nbsp;完。</p></body></html>";
        assert_eq!(
            html_to_paragraphs(html),
            vec!["第一章 & 开始", "他说\u{201c}好\u{201d}。", "第二段 完。"]
        );
    }

    #[test]
    fn book_id_is_stable_numeric() {
        let id = derive_book_id("十日终焉", "杀虫队队员");
        assert_eq!(id, derive_book_id("十日终焉", "杀虫队队员"));
        assert!(id.chars().all(|c| c.is_ascii_digit()) && id.len() >= 16);
    }
}
