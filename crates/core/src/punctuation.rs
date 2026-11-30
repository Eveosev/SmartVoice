//! Insert marks at offsets in the original text. Never reconstruct words from model tokens.
use ort::{session::Session, value::Tensor};
use std::{collections::HashMap, path::Path};

pub(crate) struct Model {
    session: Session,
    vocab: HashMap<String, i32>,
    unknown: i32,
}

impl Model {
    pub(crate) fn load(path: &Path) -> ort::Result<Self> {
        let session = Session::builder()?
            .with_intra_threads(2)?
            .commit_from_file(path)?;
        let metadata = session.metadata()?;
        let tokens = metadata
            .custom("tokens")?
            .ok_or_else(|| ort::Error::new("missing punctuation vocabulary"))?;
        if metadata.custom("punctuations")?.as_deref() != Some("<unk>|_|，|。|？|、") {
            return Err(ort::Error::new("unexpected punctuation labels"));
        }
        let vocab: HashMap<_, _> = tokens
            .split('|')
            .enumerate()
            .map(|(i, t)| (t.to_owned(), i as i32))
            .collect();
        let unknown = *vocab
            .get("<unk>")
            .ok_or_else(|| ort::Error::new("missing unknown token"))?;
        drop(metadata);
        Ok(Self {
            session,
            vocab,
            unknown,
        })
    }

    fn predict(&mut self, words: &[Word<'_>]) -> ort::Result<Vec<Option<char>>> {
        let ids: Vec<_> = words
            .iter()
            .map(|word| {
                let key = word
                    .text
                    .trim_matches(|c: char| c.is_ascii_punctuation())
                    .to_ascii_lowercase();
                *self.vocab.get(&key).unwrap_or(&self.unknown)
            })
            .collect();
        // Bound attention cost; discard the context margins rather than treating each window as a sentence.
        let mut marks = Vec::with_capacity(ids.len());
        const WINDOW: usize = 96;
        for first in (0..ids.len()).step_by(WINDOW) {
            let last = (first + WINDOW).min(ids.len());
            let start = first.saturating_sub(16);
            let end = (last + 16).min(ids.len());
            let n = end - start;
            let input = Tensor::from_array(([1, n], ids[start..end].to_vec()))?;
            let length = Tensor::from_array(([1], vec![n as i32]))?;
            let out = self.session.run(ort::inputs![input, length])?;
            let (shape, logits) = out[0].try_extract_tensor::<f32>()?;
            if **shape != [1, n as i64, 6] {
                return Err(ort::Error::new("unexpected punctuation output shape"));
            }
            for position in first..last {
                let offset = (position - start) * 6;
                let label = logits[offset..offset + 6]
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|(i, _)| i);
                marks.push(match label {
                    Some(2) => Some('，'),
                    Some(3) => Some('。'),
                    Some(4) => Some('？'),
                    Some(5) => Some('、'),
                    _ => None,
                });
            }
        }
        Ok(marks)
    }
}

fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

struct Word<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

fn words(line: &str) -> Vec<Word<'_>> {
    let mut result = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let end = if han(c) {
            start + c.len_utf8()
        } else if c.is_ascii_graphic() || c.is_alphabetic() {
            // Treat an email, URL, version, path or contraction as a single unit.
            while chars
                .next_if(|(_, x)| !han(*x) && (x.is_ascii_graphic() || x.is_alphabetic()))
                .is_some()
            {}
            chars.peek().map_or(line.len(), |(i, _)| *i)
        } else {
            continue;
        };
        let text = &line[start..end];
        if text.chars().any(char::is_alphanumeric) {
            result.push(Word { text, start, end });
        }
    }
    result
}

fn supported(line: &str, language: Option<&str>) -> bool {
    let language = language.unwrap_or("auto").to_ascii_lowercase();
    let language = language.split(['-', '_']).next().unwrap_or("");
    if !matches!(
        language,
        "" | "auto" | "zh" | "cmn" | "yue" | "en" | "chinese" | "english" | "cantonese"
    ) {
        return false;
    }
    !line.chars().any(|c| {
        matches!(c, '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}')
            || (c.is_alphabetic() && !han(c) && !c.is_ascii() && !(c as u32 <= 0x024f))
    })
}

fn question_tail(text: &str) -> bool {
    [
        "吗",
        "嗎",
        "咩",
        "係咪",
        "系咪",
        "得唔得",
        "好唔好",
        "可唔可以",
        "係唔係",
        "系唔系",
        "得未",
        "係咪呀",
        "得唔得呀",
        "係咪啊",
        "好不好",
        "行不行",
        "对不对",
        "對不對",
        "是不是",
    ]
    .iter()
    .any(|tail| text.ends_with(tail))
}

fn line_with_marks(line: &str, language: Option<&str>, model: Option<&mut Model>) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || !supported(line, language)
        || line.contains('`')
        || ["$ ", "#!", "git ", "cargo ", "npm "]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return line.to_owned();
    }
    let words = words(line);
    let chinese = line.chars().any(han);
    if words.is_empty() {
        return line.to_owned();
    }
    if !chinese && words.len() == 1 {
        // A lone identifier, filename or URL is common in a text field.
        if !matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "hello" | "hi" | "yes" | "no" | "okay" | "thanks" | "why"
        ) {
            return line.to_owned();
        }
    }
    let marks = model.and_then(|m| {
        m.predict(&words)
            .map_err(|err| eprintln!("smartvoice: punctuation inference: {err}"))
            .ok()
    });
    let mut result = String::with_capacity(line.len() + words.len());
    let mut copied = 0;
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1);
        let gap = &line[word.end..next.map_or(line.len(), |w| w.start)];
        if !gap.chars().all(char::is_whitespace)
            || word
                .text
                .ends_with(['.', ',', '?', '!', ':', ';', '…', '"', ')', ']'])
            || next.is_some_and(|w| w.text.starts_with([',', '.', '!', '?', ':', ';']))
        {
            continue;
        }
        let prediction = marks.as_ref().and_then(|m| m[i]);
        let mark = if next.is_none() {
            if question_tail(trimmed)
                || trimmed.eq_ignore_ascii_case("why")
                || prediction == Some('？')
            {
                Some('？')
            } else {
                Some('。')
            }
        } else {
            prediction
        };
        if let Some(mark) = mark {
            result.push_str(&line[copied..word.end]);
            result.push(if chinese {
                mark
            } else {
                match mark {
                    '。' => '.',
                    '？' => '?',
                    _ => ',',
                }
            });
            copied = word.end;
        }
    }
    result.push_str(&line[copied..]);
    result
}

pub(crate) fn restore(text: &str, language: Option<&str>, mut model: Option<&mut Model>) -> String {
    // Code fences can span several lines, including lines with plain English words.
    if text.contains("```") {
        return text.to_owned();
    }
    text.split('\n')
        .map(|line| line_with_marks(line, language, model.as_deref_mut()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_existing_marks_technical_literals_and_line_layout() {
        for text in [
            "你好，世界！",
            "你好？\r\n\n再见。",
            "https://example.com/v1.2?x=1",
            "git commit -m 'first release'",
            "v1.2.3",
            "someone@example.com",
            "凍檸茶，唔該！",
            "A sentence, already complete.",
            "```\nexample text\n```",
        ] {
            assert_eq!(restore(text, None, None), text);
        }
        assert_eq!(
            restore("版本 v1.2.3 可以发布吗", Some("zh"), None),
            "版本 v1.2.3 可以发布吗？"
        );
        assert_eq!(
            restore("  今日得唔得  \r\n冇問題", Some("yue-HK"), None),
            "  今日得唔得？  \r\n冇問題。"
        );
        assert_eq!(restore("这是一个标题", Some("ja"), None), "这是一个标题");
        assert_eq!(restore("今日は晴れ", None, None), "今日は晴れ");
    }

    #[test]
    #[ignore = "requires the bundled CT-Transformer; run the desktop model preparation first"]
    fn bundled_model_restores_internal_marks_and_keeps_every_word() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources/punctuation/model.int8.onnx");
        let before = std::time::Instant::now();
        let mut model = Model::load(&path).unwrap();
        eprintln!("model initialization {:?}", before.elapsed());
        for (text, lang) in [
            (
                "我今天早上去了一趟公司但是发现大家都在家办公所以我又回来了你明天还会去吗",
                "zh",
            ),
            ("今日落雨我哋改聽日出發好唔好", "yue"),
            ("昨天开了会，今天还要开会吗", "zh"),
            (
                "请打开 https://example.com/api/v1.2 再用 SmartVoice 0.1.0 试一次可以吗",
                "zh",
            ),
            ("we finished the first test do you want to try again", "en"),
        ] {
            let started = std::time::Instant::now();
            let actual = restore(text, Some(lang), Some(&mut model));
            eprintln!("{lang} {:?} {actual}", started.elapsed());
            let content = |s: &str| {
                s.chars()
                    .filter(|c| !"，。？、,?.".contains(*c))
                    .collect::<String>()
            };
            assert_eq!(content(&actual), content(text));
            assert_eq!(restore(&actual, Some(lang), Some(&mut model)), actual);
            if text.starts_with("我今天") {
                assert!(actual[..actual.len() - 3].contains(['，', '。']));
                assert!(actual.ends_with('？'));
            } else if lang == "yue" {
                assert!(actual.ends_with('？'));
            } else if lang == "en" {
                assert!(actual.ends_with('?') && actual.contains(". "));
            } else if text.starts_with("请打开") {
                assert!(
                    actual.contains("https://example.com/api/v1.2") && actual.contains("0.1.0")
                );
            }
        }
        let long = "我们今天完成了第一轮测试接下来需要整理结果".repeat(18);
        let result = restore(&long, Some("zh"), Some(&mut model));
        assert_eq!(result.chars().filter(|c| han(*c)).collect::<String>(), long);
    }
}
