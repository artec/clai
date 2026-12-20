//! 纯 Rust 行对齐分块、双语/代码标识符分词与内存 BM25 整块选择引擎。

use crate::CancelToken;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
const MAX_INTENT_BYTES: usize = 512;
const MAX_INTENT_FIELD_BYTES: usize = 160;
/// 允许进入全量内存 BM25 建索引的输入字节与分块上限，防止超大输出引发高延迟或 OOM。
pub(super) const MAX_BM25_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_BM25_CHUNKS: usize = 2048;

const GENERIC_TOOL_NAMES: &[&str] = &["run_command", "exec_command", "web_fetch", "shell", "bash"];

const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "are", "was", "were", "have", "has",
    "had", "not", "but", "you", "your", "can", "will", "into", "out", "all", "any", "true",
    "false", "null", "none", "的", "了", "在", "是", "和", "有", "我", "你", "他", "这", "那",
    "请", "帮", "把", "看", "下",
];

const ERROR_PRIOR_TERMS: &[&str] = &[
    "error",
    "failed",
    "failure",
    "panic",
    "exception",
    "traceback",
    "fatal",
    "cannot",
    "denied",
    "timeout",
    "assert",
    "mismatch",
];

const INTENT_KEYS: &[&str] = &[
    "command",
    "cmd",
    "description",
    "path",
    "file",
    "query",
    "pattern",
    "url",
    "target",
    "filter",
    "symbol",
    "name",
];

/// 按行对齐且保留 1-based 原始行号范围的文本块。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TextChunk {
    pub index: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
}

/// 将原始工具文本或单行紧凑 JSON 展开为真正按行可读的检索文本（护盾与回查工具共用，保证行号与分块完全同构）。
pub(super) fn extract_searchable_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return raw.to_owned();
    }
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return raw.to_owned();
    };
    render_json_searchable(&parsed)
}

pub(super) fn render_json_searchable(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            let mut head = Vec::new();
            let mut sections = Vec::new();
            for (key, val) in map {
                match val {
                    Value::String(s) if s.contains('\n') || s.len() > 256 => {
                        sections.push(format!("--- {key} ---\n{s}"));
                    }
                    Value::String(s) => head.push(format!("{key}: {s}")),
                    Value::Null | Value::Bool(_) | Value::Number(_) => {
                        head.push(format!("{key}: {val}"));
                    }
                    other => {
                        let pretty = serde_json::to_string_pretty(other).unwrap_or_default();
                        if !pretty.contains('\n') && pretty.len() <= 256 {
                            head.push(format!("{key}: {pretty}"));
                        } else {
                            sections.push(format!("--- {key} ---\n{pretty}"));
                        }
                    }
                }
            }
            let mut out = head.join("\n");
            for section in sections {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&section);
            }
            out
        }
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

/// 将完整文本按行边界聚合为不超过 `max_bytes` 的整行块；超长单行按合法 UTF-8 字符边界切片。
pub(super) fn chunk_lines(text: &str, max_bytes: usize) -> Vec<TextChunk> {
    let cap = max_bytes.max(128);
    let mut chunks = Vec::new();
    let mut buf = String::new();
    let mut start_line = 1usize;
    let mut end_line = 0usize;

    for (idx, line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if line.len() > cap {
            flush_chunk(&mut chunks, &mut buf, start_line, end_line);
            push_long_line(&mut chunks, line, line_no, cap);
            start_line = line_no + 1;
            end_line = line_no;
            continue;
        }
        let extra = usize::from(!buf.is_empty()) + line.len();
        if !buf.is_empty() && buf.len() + extra > cap {
            flush_chunk(&mut chunks, &mut buf, start_line, end_line);
            start_line = line_no;
        }
        if buf.is_empty() {
            start_line = line_no;
        } else {
            buf.push('\n');
        }
        buf.push_str(line);
        end_line = line_no;
    }
    flush_chunk(&mut chunks, &mut buf, start_line, end_line);
    chunks
}

fn flush_chunk(chunks: &mut Vec<TextChunk>, buf: &mut String, start_line: usize, end_line: usize) {
    if buf.is_empty() {
        return;
    }
    let index = chunks.len();
    chunks.push(TextChunk {
        index,
        start_line,
        end_line: end_line.max(start_line),
        text: std::mem::take(buf),
    });
}

fn push_long_line(chunks: &mut Vec<TextChunk>, line: &str, line_no: usize, cap: usize) {
    let mut start = 0usize;
    while start < line.len() {
        let mut end = (start + cap).min(line.len());
        while end > start && !line.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = line[start..]
                .char_indices()
                .nth(1)
                .map_or(line.len(), |(offset, _)| start + offset);
        }
        let index = chunks.len();
        chunks.push(TextChunk {
            index,
            start_line: line_no,
            end_line: line_no,
            text: line[start..end].to_owned(),
        });
        start = end;
    }
}

/// 面向代码日志与中英文混合场景的分词器：拆分 `camelCase`、`snake_case`、路径词元及 CJK 二元组。
pub(super) fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut ascii_word = String::new();
    let mut cjk_run = Vec::<char>::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk_run, &mut out);
            ascii_word.push(ch);
        } else if is_cjk(ch) {
            flush_ascii(&mut ascii_word, &mut out);
            cjk_run.push(ch);
        } else {
            flush_ascii(&mut ascii_word, &mut out);
            flush_cjk(&mut cjk_run, &mut out);
        }
    }
    flush_ascii(&mut ascii_word, &mut out);
    flush_cjk(&mut cjk_run, &mut out);
    out
}

fn flush_ascii(word: &mut String, out: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let raw = std::mem::take(word);
    let lower = raw.to_ascii_lowercase();
    if lower.len() >= 2 && !is_stop_word(&lower) {
        out.push(lower.clone());
    }
    // 拆分 camelCase 与连续大写缩写边界（如 FailoverController / HTTPServerError / JSONParser）。
    let chars: Vec<char> = raw.chars().collect();
    let mut part = String::new();
    for (idx, &ch) in chars.iter().enumerate() {
        let prev = idx.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(idx + 1).copied();
        let camel_split = prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
            && ch.is_ascii_uppercase();
        let acronym_split = prev.is_some_and(|p| p.is_ascii_uppercase())
            && ch.is_ascii_uppercase()
            && next.is_some_and(|n| n.is_ascii_lowercase());
        if (camel_split || acronym_split) && !part.is_empty() {
            push_subtoken(&part, &lower, out);
            part.clear();
        }
        part.push(ch.to_ascii_lowercase());
    }
    push_subtoken(&part, &lower, out);
}

fn push_subtoken(part: &str, full: &str, out: &mut Vec<String>) {
    if part.len() >= 2 && part != full && !is_stop_word(part) {
        out.push(part.to_owned());
    }
}

fn flush_cjk(run: &mut Vec<char>, out: &mut Vec<String>) {
    if run.is_empty() {
        return;
    }
    if run.len() == 1 {
        let single: String = run.iter().collect();
        if !is_stop_word(&single) {
            out.push(single);
        }
    } else {
        for pair in run.windows(2) {
            out.push(pair.iter().collect());
        }
    }
    run.clear();
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn is_stop_word(token: &str) -> bool {
    STOP_WORDS.contains(&token)
}

/// 从工具名、参数意图字段与最近用户提问提取去重查询词；单字段限宽防止长命令饿死其余意图字段。
pub(super) fn extract_intent_terms(
    tool_name: &str,
    call_arguments: Option<&Value>,
    recent_user_text: &str,
) -> Vec<String> {
    let mut buf = String::new();
    if !tool_name.is_empty() && !GENERIC_TOOL_NAMES.contains(&tool_name) {
        append_bounded(&mut buf, tool_name, 64);
    }
    if let Some(obj) = call_arguments.and_then(Value::as_object) {
        for key in INTENT_KEYS {
            if let Some(text) = obj.get(*key).and_then(Value::as_str) {
                let bounded = utf8_prefix(text, MAX_INTENT_FIELD_BYTES);
                append_bounded(&mut buf, bounded, MAX_INTENT_BYTES);
            }
        }
    }
    append_bounded(&mut buf, recent_user_text, MAX_INTENT_BYTES * 2);
    let mut seen = HashSet::new();
    tokenize(&buf)
        .into_iter()
        .filter(|term| seen.insert(term.clone()))
        .collect()
}

fn append_bounded(buf: &mut String, text: &str, max_total: usize) {
    if buf.len() >= max_total || text.is_empty() {
        return;
    }
    buf.push(' ');
    let remain = max_total.saturating_sub(buf.len());
    let mut end = remain.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    buf.push_str(&text[..end]);
}

/// 内存 BM25 对分块打分并降序排列（同分时靠后块优先）；超过规模上限或收到取消信号时快速返回空。
pub(super) fn rank_chunks(
    chunks: &[TextChunk],
    query_terms: &[String],
    prefer_error: bool,
    cancel: &CancelToken,
) -> Vec<(usize, f64)> {
    if chunks.is_empty() || chunks.len() > MAX_BM25_CHUNKS || cancel.is_cancelled() {
        return Vec::new();
    }
    let mut docs = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.iter().enumerate() {
        if idx % 64 == 0 && cancel.is_cancelled() {
            return Vec::new();
        }
        docs.push(term_freq(&chunk.text));
    }
    let lengths: Vec<usize> = docs.iter().map(|tf| tf.values().sum()).collect();
    let total_len: usize = lengths.iter().sum();
    let avgdl = (total_len as f64 / chunks.len() as f64).max(1.0);
    let mut df: HashMap<&str, usize> = HashMap::new();
    for doc in &docs {
        for term in doc.keys() {
            *df.entry(term.as_str()).or_insert(0) += 1;
        }
    }
    let n = chunks.len() as f64;
    let mut scored = Vec::new();
    for (idx, doc) in docs.iter().enumerate() {
        if idx % 64 == 0 && cancel.is_cancelled() {
            return Vec::new();
        }
        let dl = lengths[idx] as f64;
        let mut score = bm25_sum(doc, dl, avgdl, n, &df, query_terms, 1.0);
        if prefer_error {
            score += bm25_sum(doc, dl, avgdl, n, &df, ERROR_PRIOR_TERMS, 0.35);
        }
        if score > 0.0 {
            scored.push((idx, score));
        }
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    scored
}

/// 超大输出超出 BM25 上限时使用的低内存线性关键词匹配（不建词频倒排表）。
pub(super) fn linear_keyword_match(
    chunks: &[TextChunk],
    query_terms: &[String],
    cancel: &CancelToken,
) -> Vec<usize> {
    if query_terms.is_empty() || cancel.is_cancelled() {
        return Vec::new();
    }
    let mut scored = Vec::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        if idx % 64 == 0 && cancel.is_cancelled() {
            return Vec::new();
        }
        let lower = chunk.text.to_ascii_lowercase();
        let hits = query_terms
            .iter()
            .filter(|term| lower.contains(term.as_str()) || chunk.text.contains(term.as_str()))
            .count();
        if hits > 0 {
            scored.push((idx, hits));
        }
    }
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    scored.into_iter().map(|(idx, _)| idx).collect()
}

fn bm25_sum<T: AsRef<str>>(
    doc: &HashMap<String, usize>,
    dl: f64,
    avgdl: f64,
    n: f64,
    df: &HashMap<&str, usize>,
    terms: &[T],
    weight: f64,
) -> f64 {
    let mut sum = 0.0;
    for term in terms {
        let key = term.as_ref();
        let Some(&tf) = doc.get(key) else {
            continue;
        };
        let doc_freq = *df.get(key).unwrap_or(&1) as f64;
        let idf = ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
        let tf_f = tf as f64;
        let norm = tf_f * (BM25_K1 + 1.0) / (tf_f + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avgdl));
        sum += weight * idf * norm;
    }
    sum
}

fn term_freq(text: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for token in tokenize(text) {
        *map.entry(token).or_insert(0) += 1;
    }
    map
}

/// 按严格字节预算贪心挑选高分整块并按原始行号升序拼装；保证返回值精确满足 `rendered.len() <= budget_bytes`。
pub(super) fn select_and_render(
    chunks: &[TextChunk],
    ranked: &[(usize, f64)],
    budget_bytes: usize,
) -> (Vec<usize>, String) {
    if chunks.is_empty() || budget_bytes == 0 {
        return (Vec::new(), String::new());
    }
    let order: Vec<usize> = if ranked.is_empty() {
        fallback_order(chunks.len())
    } else {
        ranked.iter().map(|(idx, _)| *idx).collect()
    };
    let mut picked = BTreeSet::<usize>::new();
    let mut best_rendered = String::new();
    for idx in order {
        let mut candidate = picked.clone();
        if !candidate.insert(idx) {
            continue;
        }
        let indices: Vec<usize> = candidate.iter().copied().collect();
        let rendered = render_selected(chunks, &indices);
        if rendered.len() <= budget_bytes {
            picked = candidate;
            best_rendered = rendered;
            if best_rendered.len() + 64 >= budget_bytes {
                break;
            }
        }
    }
    if picked.is_empty() {
        let first = ranked.first().map_or(0, |(idx, _)| *idx);
        let rendered = render_truncated_single(chunks, first, budget_bytes);
        return (vec![first], rendered);
    }
    (picked.into_iter().collect(), best_rendered)
}

/// 单块本身加上省略标记超过预算时，严格扣减标记长度后截取 UTF-8 安全前缀并保留省略提示。
fn render_truncated_single(chunks: &[TextChunk], idx: usize, budget_bytes: usize) -> String {
    let chunk = &chunks[idx];
    let total_lines = chunks.last().map_or(chunk.end_line, |c| c.end_line);
    let prefix = if chunk.start_line > 1 {
        format!("[... lines 1-{} omitted ...]\n", chunk.start_line - 1)
    } else {
        String::new()
    };
    let suffix = if total_lines > chunk.end_line {
        format!(
            "\n[... lines {}-{} omitted ...]",
            chunk.end_line + 1,
            total_lines
        )
    } else {
        "\n[... chunk truncated ...]".to_owned()
    };
    let overhead = prefix.len() + suffix.len();
    if overhead >= budget_bytes {
        return utf8_prefix(&chunk.text, budget_bytes).to_owned();
    }
    let snippet = utf8_prefix(&chunk.text, budget_bytes - overhead);
    format!("{prefix}{snippet}{suffix}")
}

/// 超大输出（超过 `MAX_BM25_BYTES`）的 O(1) 内存首尾快切渲染，避免扫描和分词整段载荷。
pub(super) fn fast_head_tail_render(raw: &str, budget_bytes: usize) -> String {
    let marker = "\n[... middle omitted (oversized output; use tool_output_search to page) ...]\n";
    if budget_bytes <= marker.len() + 64 {
        return utf8_prefix(raw, budget_bytes).to_owned();
    }
    let avail = budget_bytes - marker.len();
    let head_cap = avail / 2;
    let tail_cap = avail - head_cap;
    let mut head = utf8_prefix(raw, head_cap);
    if let Some(pos) = head.rfind('\n')
        && pos > head_cap / 2
    {
        head = &head[..pos];
    }
    let tail_start = raw.len().saturating_sub(tail_cap);
    let mut start = tail_start;
    while start < raw.len() && !raw.is_char_boundary(start) {
        start += 1;
    }
    let mut tail = &raw[start..];
    if let Some(pos) = tail.find('\n')
        && pos + 1 < tail.len()
        && pos < tail_cap / 2
    {
        tail = &tail[pos + 1..];
    }
    format!("{head}{marker}{tail}")
}

fn fallback_order(len: usize) -> Vec<usize> {
    if len <= 2 {
        return (0..len).collect();
    }
    let mut order = vec![0, len - 1];
    for idx in 1..(len - 1) {
        order.push(idx);
    }
    order
}

fn render_selected(chunks: &[TextChunk], indices: &[usize]) -> String {
    let mut out = String::new();
    let mut prev_end_line = 0usize;
    for &idx in indices {
        let chunk = &chunks[idx];
        if chunk.start_line > prev_end_line + 1 {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!(
                "[... lines {}-{} omitted ...]",
                prev_end_line + 1,
                chunk.start_line - 1
            ));
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&chunk.text);
        prev_end_line = prev_end_line.max(chunk.end_line);
    }
    let total_lines = chunks.last().map_or(0, |c| c.end_line);
    if total_lines > prev_end_line {
        out.push_str(&format!(
            "\n[... lines {}-{} omitted ...]",
            prev_end_line + 1,
            total_lines
        ));
    }
    out
}

pub(super) fn utf8_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
