//! One pool of found pages: merged by address, ranked by how many searches
//! found them and by what their passages say.
use super::dedupe::{self, sha256_hex};
use super::providers::Hit;
use super::Relevance;
use std::collections::{HashMap, HashSet};

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was",
    "one", "our", "out", "day", "get", "has", "him", "his", "how", "its", "may", "new", "now",
    "old", "see", "two", "who", "boy", "did", "man", "men", "put", "say", "she", "too", "use",
    "that", "with", "have", "this", "will", "your", "from", "they", "know", "want", "been",
    "good", "much", "some", "time", "very", "when", "come", "here", "just", "like", "long",
    "make", "many", "more", "only", "over", "such", "take", "than", "them", "well", "were",
    "what", "work", "about", "into", "than", "then", "these", "could", "would", "should",
];

const REPUTABLE: [&str; 18] = [
    "wikipedia.org",
    "arxiv.org",
    "nature.com",
    "science.org",
    "sciencedirect.com",
    "springer.com",
    "nih.gov",
    "who.int",
    "nasa.gov",
    "noaa.gov",
    "acm.org",
    "ieee.org",
    "rust-lang.org",
    "developer.mozilla.org",
    "python.org",
    "mit.edu",
    "stanford.edu",
    "harvard.edu",
];

const MAX_EXCERPTS: usize = 6;
pub(crate) const MAX_PASSAGE_CHARS: usize = 500;
/// Below this much passage text a page is worth downloading.
const THIN_CHARS: usize = 600;
const TOP: usize = 20;
const PER_SITE: usize = 3;

pub(crate) fn term_list(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.chars().count() < 3 || STOPWORDS.contains(&word.as_str()) {
            continue;
        }
        if seen.insert(word.clone()) {
            out.push(word);
        }
    }
    out
}

/// The key of a web page that is known by its address, not by its text.
pub(crate) fn url_key(url: &str) -> String {
    let address = dedupe::normalize_url(url).unwrap_or_else(|| url.to_string());
    super::store::web_key(&sha256_hex(&format!("url:{address}")))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub key: String,
    pub title: String,
    pub url: String,
    pub domain: String,
    pub published: Option<String>,
    /// As the services sent them, or cut from the page itself.
    pub excerpts: Vec<String>,
    /// The page's text, once it was read (or for a notebook source).
    pub full: Option<String>,
    /// Notebook source, not a web page.
    pub notebook: bool,
    pub n: Option<u32>,
    pub reused: bool,
    pub duplicate_of: Option<String>,
    pub relevance: Relevance,
    pub fusion: f64,
}

impl Entry {
    pub fn passage_chars(&self) -> usize {
        self.excerpts.iter().map(|excerpt| excerpt.chars().count()).sum()
    }

    /// Comes with the run, whatever the searches find.
    pub fn carried(&self) -> bool {
        self.reused || self.notebook
    }

    /// A web page whose passages say too little and that was not read.
    pub fn thin(&self) -> bool {
        !self.notebook && self.full.is_none() && self.passage_chars() < THIN_CHARS
    }

    pub fn passages(&self, terms: &[String]) -> Vec<String> {
        self.passages_up_to(terms, 3)
    }

    pub fn passages_up_to(&self, terms: &[String], count: usize) -> Vec<String> {
        match &self.full {
            Some(text) => best_passages(std::slice::from_ref(text), terms, count),
            None => best_passages(&self.excerpts, terms, count),
        }
    }
}

/// Cuts a text into pieces of at most `MAX_PASSAGE_CHARS`, each an exact part
/// of it, ending at a line or sentence where possible.
fn pieces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let end = match rest.char_indices().nth(MAX_PASSAGE_CHARS) {
            None => rest.len(),
            Some((limit, _)) => {
                let head = &rest[..limit];
                ["\n\n", "\n", ". ", "? ", "! ", " "]
                    .iter()
                    .find_map(|stop| {
                        head.rfind(stop)
                            .map(|at| at + stop.len())
                            .filter(|&at| at > limit / 3)
                    })
                    .unwrap_or(limit)
            }
        };
        let piece = rest[..end].trim();
        if !piece.is_empty() {
            out.push(piece);
        }
        rest = rest[end..].trim_start();
    }
    out
}

/// The same words, whole or nearly whole: services often send one passage
/// twice, cut a little differently.
pub(crate) fn same_passage(a: &str, b: &str) -> bool {
    let (a, b): (Vec<String>, Vec<String>) = (words(a).collect(), words(b).collect());
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    if short.is_empty() {
        return long.is_empty();
    }
    let joined = |words: &[String]| format!(" {} ", words.join(" "));
    if short.len() * 10 >= long.len() * 6 && joined(long).contains(&joined(short)) {
        return true;
    }
    let short: HashSet<&String> = short.iter().collect();
    let long: HashSet<&String> = long.iter().collect();
    short.intersection(&long).count() * 10 >= short.union(&long).count() * 9
}

/// A passage as a person reads it. Only what is clearly Markdown goes: a sign,
/// a comparison or a pipe in a sentence changes a fact if it is taken for one.
/// A follow-up gives these passages to the model and the number check.
pub(crate) fn plain_text(text: &str) -> String {
    fn pattern(cell: &'static std::sync::OnceLock<regex::Regex>, source: &str) -> &'static regex::Regex {
        cell.get_or_init(|| regex::Regex::new(source).expect("valid pattern"))
    }
    macro_rules! re {
        ($source:expr) => {{
            static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            pattern(&CELL, $source)
        }};
    }
    // Only a target that looks like an address: "items[0](value)" is code.
    let link = re!(r#"!?\[((?:[^\[\]]|\[[^\[\]]*\])*)\]\((?:https?:|mailto:|www\.|[/#.])(?:[^()\s]|\([^()\s]*\))*(?:[ \t]+"[^"]*")?\)"#);
    // A link whose address was cut off with the end of the passage.
    let cut_link = re!(r"!?\[([^\[\]]*)\]\((?:https?://)?[^()\s]*$");
    // Paired emphasis. "__init__" and "2 ** 8" are not.
    let stars = re!(r"(^|[^\w*])\*\*([^*\s](?:[^*\n]*[^*\s])?)\*\*($|[^\w*])");
    let underscores = re!(r"(^|[^\w])__([^_\s][^_\n]*\s[^_\n]*[^_\s])__($|[^\w])");
    let rule = re!(r"\|(?:[ \t]*(?::-+:?|-+:|-{3,})[ \t]*\|)+(?:[ \t]*(?::-+:?|-+:|-{3,}))?|(?:[ \t]*(?::-+:?|-+:|-{3,})[ \t]*\|)+(?:[ \t]*(?::-+:?|-+:|-{3,}))?");
    let rule_line = re!(r"^[ \t]*\|?(?:[ \t]*(?::-+:?|-+:|-{3,})[ \t]*\|)+(?:[ \t]*(?::-+:?|-+:|-{3,}))?[ \t]*$");
    let divider = re!(r"^(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$");
    let bullet = re!(r"^([-*+\x{2022}\x{2192}])\s+(?:\[[ xX]\]\s+)?");
    let heading = re!(r"^#{1,6}\s+");
    // Passages run together on one line keep their later heading marks.
    let later_heading = re!(r"(\s)#{2,6}\s+");
    let quote = re!(r"^>\s+([^\d\s])");

    let mut text = link.replace_all(text, "$1").into_owned();
    text = cut_link.replace(&text, "$1").into_owned();
    for emphasis in [stars, underscores] {
        // Twice: neighbours share the character between them.
        for _ in 0..2 {
            text = emphasis.replace_all(&text, "${1}${2}${3}").into_owned();
        }
    }
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut table = vec![false; lines.len()];
    for at in 0..lines.len() {
        if !rule_line.is_match(lines[at]) {
            continue;
        }
        table[at] = true;
        if at > 0 && lines[at - 1].contains('|') {
            table[at - 1] = true;
        }
        for (below, line) in lines.iter().enumerate().skip(at + 1) {
            if !line.contains('|') {
                break;
            }
            table[below] = true;
        }
    }
    let listed = |at: usize| {
        let beside = |line: Option<&&str>| line.is_some_and(|line| bullet.is_match(line));
        beside(at.checked_sub(1).and_then(|before| lines.get(before))) || beside(lines.get(at + 1))
    };
    let mut out: Vec<String> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let mut line = line.to_string();
        if table[at] || line.starts_with("| ") || line.ends_with(" |") || rule.is_match(&line) {
            line = rule
                .replace_all(&line, "|")
                .split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
        }
        if divider.is_match(&line) {
            continue;
        }
        line = quote.replace(&line, "$1").into_owned();
        while let Some(found) = bullet.captures(&line) {
            let rest = &line[found[0].len()..];
            // "- 5" alone may be minus five.
            let signed = matches!(&found[1], "-" | "+") && rest.starts_with(|c: char| c.is_ascii_digit());
            if signed && !listed(at) {
                break;
            }
            line = rest.to_string();
        }
        line = heading.replace(&line, "").into_owned();
        line = later_heading.replace_all(&line, "$1").into_owned();
        let words: Vec<String> = line.replace("[...]", " ").replace('`', "").split_whitespace().map(unescaped).collect();
        let line = words.join(" ");
        if !line.is_empty() && line != "..." {
            out.push(line);
        }
    }
    out.join(" ")
}

/// Drops the backslash before Markdown punctuation, except in a Windows path.
fn unescaped(word: &str) -> String {
    if word.contains(":\\") || word.starts_with("\\\\") {
        return word.to_string();
    }
    let mut out = String::with_capacity(word.len());
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|next| "\\*_[](){}#+-.!|>`~".contains(*next)) {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out
}

/// The `count` pieces that mention the most terms and figures, in text order.
pub(crate) fn best_passages(texts: &[String], terms: &[String], count: usize) -> Vec<String> {
    let mut scored: Vec<(usize, usize, &str)> = texts
        .iter()
        .flat_map(|text| pieces(text))
        .enumerate()
        .map(|(at, piece)| {
            let lower = piece.to_lowercase();
            let found = terms.iter().filter(|term| lower.contains(term.as_str())).count();
            let figures = usize::from(piece.bytes().any(|byte| byte.is_ascii_digit()));
            let substance = usize::from(piece.chars().count() >= 120);
            (found * 4 + figures + substance * 2, at, piece)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut chosen: Vec<(usize, usize, &str)> = Vec::new();
    // A page that repeats itself is not compared piece by piece to its end.
    for candidate in scored.into_iter().take(count * 8) {
        if chosen.len() == count {
            break;
        }
        if !chosen.iter().any(|(_, _, piece)| same_passage(piece, candidate.2)) {
            chosen.push(candidate);
        }
    }
    let mut scored = chosen;
    scored.sort_by_key(|(_, at, _)| *at);
    scored.into_iter().map(|(_, _, piece)| piece.to_string()).collect()
}

#[derive(Default)]
pub(crate) struct Pool {
    pub entries: Vec<Entry>,
    by_key: HashMap<String, usize>,
}

impl Pool {
    pub fn insert(&mut self, entry: Entry) -> usize {
        match self.by_key.get(&entry.key) {
            Some(&at) => at,
            None => {
                let at = self.entries.len();
                self.by_key.insert(entry.key.clone(), at);
                self.entries.push(entry);
                at
            }
        }
    }

    /// Adds one search's results. Reciprocal-rank fusion: a page found by more
    /// searches, and higher up, counts for more.
    pub fn add(&mut self, hits: Vec<Hit>, weight: f64) -> usize {
        let before = self.entries.len();
        for (place, hit) in hits.into_iter().enumerate() {
            let at = self.insert(Entry {
                key: url_key(&hit.url),
                domain: dedupe::domain(&hit.url),
                title: hit.title,
                url: hit.url,
                ..Entry::default()
            });
            let entry = &mut self.entries[at];
            entry.fusion += weight / (60.0 + place as f64);
            if entry.published.is_none() {
                entry.published = hit.published;
            }
            for passage in hit.passages {
                match entry.excerpts.iter().position(|kept| same_passage(kept, &passage)) {
                    // The longer of two near copies says more.
                    Some(at) if passage.len() > entry.excerpts[at].len() => entry.excerpts[at] = passage,
                    Some(_) => {}
                    None if entry.excerpts.len() < MAX_EXCERPTS => entry.excerpts.push(passage),
                    None => {}
                }
            }
        }
        self.entries.len() - before
    }

    pub fn sites(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| entry.domain.as_str())
            .collect::<HashSet<_>>()
            .len()
    }
}

fn domain_score(domain: &str) -> f64 {
    if REPUTABLE.iter().any(|known| {
        domain == *known || domain.ends_with(&format!(".{known}"))
    }) {
        return 1.0;
    }
    if domain.ends_with(".gov") || domain.ends_with(".edu") || domain.ends_with(".int") || domain.contains(".gov.") || domain.contains(".ac.") {
        return 0.85;
    }
    if domain.starts_with("docs.") || domain.ends_with(".org") {
        return 0.55;
    }
    0.1
}

fn newest_year(text: &str, now: i64) -> Option<i64> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|token| token.len() == 4)
        .filter_map(|token| token.parse::<i64>().ok())
        .filter(|year| (1990..=now + 1).contains(year))
        .max()
}

fn freshness_score(year: Option<i64>, now: i64) -> f64 {
    let Some(year) = year else { return 0.0 };
    match now - year {
        ..=0 => 1.0,
        1 => 0.85,
        2 => 0.65,
        3..=5 => 0.4,
        6..=10 => 0.2,
        _ => 0.0,
    }
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

/// BM25 of each document against the terms, scaled to 0..1.
fn bm25(documents: &[String], terms: &[String]) -> Vec<f64> {
    let wanted: HashMap<&str, usize> = terms.iter().enumerate().map(|(i, t)| (t.as_str(), i)).collect();
    let mut lengths = Vec::with_capacity(documents.len());
    let counts: Vec<Vec<u32>> = documents
        .iter()
        .map(|document| {
            let mut found = vec![0u32; terms.len()];
            let mut length = 0usize;
            for word in words(document) {
                length += 1;
                // A plural or longer form of a term counts.
                let at = wanted.get(word.as_str()).or_else(|| {
                    word.strip_suffix('s').and_then(|stem| wanted.get(stem))
                });
                if let Some(&at) = at {
                    found[at] += 1;
                }
            }
            lengths.push(length as f64);
            found
        })
        .collect();
    let total = documents.len() as f64;
    let average = (lengths.iter().sum::<f64>() / total.max(1.0)).max(1.0);
    let rarity: Vec<f64> = (0..terms.len())
        .map(|term| {
            let with = counts.iter().filter(|found| found[term] > 0).count() as f64;
            (1.0 + (total - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    let scores: Vec<f64> = counts
        .iter()
        .zip(&lengths)
        .map(|(found, length)| {
            found
                .iter()
                .zip(&rarity)
                .map(|(&count, rarity)| {
                    let count = f64::from(count);
                    rarity * count * 2.2 / (count + 1.2 * (0.25 + 0.75 * length / average))
                })
                .sum()
        })
        .collect();
    let best = scores.iter().copied().fold(0.0, f64::max);
    scores.into_iter().map(|score| if best > 0.0 { score / best } else { 0.0 }).collect()
}

/// Names and numbers of the question that must be matched exactly.
fn exact_terms(question: &str) -> Vec<String> {
    question
        .split_whitespace()
        .enumerate()
        .filter_map(|(at, word)| {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            let number = word.chars().any(|c| c.is_ascii_digit());
            // A capital after the first word, or capitals inside a word.
            let name = (at > 0 && word.chars().next().is_some_and(char::is_uppercase))
                || word.chars().skip(1).any(char::is_uppercase);
            (word.len() > 1 && (number || name)).then(|| word.to_lowercase())
        })
        .collect()
}

/// A sample of five-word runs, to see the same text on two sites.
fn shingles(excerpts: &[String]) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    let words: Vec<String> = excerpts.iter().flat_map(|text| words(text)).take(600).collect();
    let mut out: Vec<u64> = words
        .windows(5)
        .map(|run| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            run.hash(&mut hasher);
            hasher.finish()
        })
        .filter(|hash| hash % 3 == 0)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn overlap(a: &[u64], b: &[u64]) -> f64 {
    let (mut i, mut j, mut same) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                same += 1;
                i += 1;
                j += 1;
            }
        }
    }
    same as f64 / a.len().min(b.len()).max(1) as f64
}

pub(crate) struct Question<'a> {
    pub text: &'a str,
    /// Words of the notebook's sources; they only rank, and are never sent.
    pub context: &'a [String],
    pub year: i64,
    /// 0..1 by key, from the local embedding model when it is loaded.
    pub meaning: Option<&'a HashMap<String, f64>>,
}

/// Best first: scores every entry, marks copies, and lets at most three pages
/// of one site into the first twenty.
pub(crate) fn rank(entries: &mut [Entry], question: &Question) -> Vec<usize> {
    let terms = term_list(question.text);
    let exact = exact_terms(question.text);
    let now = question.year;
    let asked_year = newest_year(question.text, now);
    let recent = asked_year.is_some_and(|year| year >= now - 1)
        || words(question.text).any(|word| {
            matches!(word.as_str(), "latest" | "recent" | "current" | "currently" | "today" | "now" | "best" | "newest")
        });
    let documents: Vec<String> = entries
        .iter()
        .map(|entry| {
            let body = match &entry.full {
                Some(text) => best_passages(std::slice::from_ref(text), &terms, 4).join("\n"),
                None => entry.excerpts.join("\n"),
            };
            format!("{0}\n{0}\n{body}", entry.title)
        })
        .collect();
    let passage = bm25(&documents, &terms);
    let fusion = entries.iter().map(|entry| entry.fusion).fold(0.0, f64::max).max(f64::EPSILON);
    for (index, entry) in entries.iter_mut().enumerate() {
        let lower = documents[index].to_lowercase();
        let year = entry
            .published
            .as_deref()
            .and_then(|date| date.get(..4)?.parse().ok())
            .or_else(|| newest_year(&lower, now));
        let domain = domain_score(&entry.domain);
        let freshness = freshness_score(year, now);
        let graph = if question.context.is_empty() {
            0.0
        } else {
            question.context.iter().filter(|term| lower.contains(term.as_str())).count() as f64
                / question.context.len() as f64
        };
        let exactness = if exact.is_empty() {
            0.0
        } else {
            exact.iter().filter(|term| lower.contains(term.as_str())).count() as f64 / exact.len() as f64
        };
        let mut total = 0.30 * (entry.fusion / fusion)
            + 0.35 * passage[index]
            + 0.12 * domain
            + if recent { 0.14 } else { 0.06 } * freshness
            + 0.07 * exactness
            + 0.15 * graph;
        total += 0.12 * question.meaning.and_then(|scores| scores.get(&entry.key)).copied().unwrap_or(0.0);
        if asked_year.is_some() && year != asked_year {
            total -= 0.04;
        }
        if !entry.notebook && entry.full.is_none() && entry.passage_chars() < 200 {
            total -= 0.12;
        }
        entry.duplicate_of = None;
        entry.relevance = Relevance {
            lexical: passage[index],
            domain,
            freshness,
            graph_proximity: graph.clamp(0.0, 1.0),
            final_score: total.clamp(0.0, 1.0),
        };
    }
    let mut order: Vec<usize> = (0..entries.len()).collect();
    let by_score = |entries: &[Entry], order: &mut Vec<usize>| {
        order.sort_by(|&a, &b| {
            entries[b]
                .relevance
                .final_score
                .total_cmp(&entries[a].relevance.final_score)
                .then_with(|| entries[a].key.cmp(&entries[b].key))
        });
    };
    by_score(entries, &mut order);

    let prints: Vec<Vec<u64>> = entries.iter().map(|entry| shingles(&entry.excerpts)).collect();
    let mut kept: Vec<usize> = Vec::new();
    let mut copies = Vec::new();
    for &at in &order {
        let original = (prints[at].len() >= 8)
            .then(|| {
                kept.iter().copied().find(|&other| {
                    prints[other].len() >= 8
                        && entries[other].domain != entries[at].domain
                        && overlap(&prints[at], &prints[other]) > 0.8
                })
            })
            .flatten();
        match original {
            Some(other) if !entries[at].notebook => copies.push((at, entries[other].key.clone())),
            _ => kept.push(at),
        }
    }
    for (at, original) in copies {
        entries[at].duplicate_of = Some(original);
        entries[at].relevance.final_score = (entries[at].relevance.final_score - 0.25).max(0.0);
    }
    by_score(entries, &mut order);

    let mut sites: HashMap<&str, usize> = HashMap::new();
    let mut head = Vec::new();
    let mut tail = Vec::new();
    for &at in &order {
        let site = entries[at].domain.as_str();
        let used = sites.entry(site).or_default();
        if head.len() < TOP && (entries[at].notebook || *used < PER_SITE) {
            *used += 1;
            head.push(at);
        } else {
            tail.push(at);
        }
    }
    head.extend(tail);
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(url: &str, title: &str, passage: &str) -> Hit {
        Hit {
            title: title.into(),
            url: url.into(),
            published: None,
            passages: vec![passage.into()],
        }
    }

    fn question(text: &str) -> Question<'_> {
        Question { text, context: &[], year: 2026, meaning: None }
    }

    #[test]
    fn relevance_ranks_strong_reputable_recent_matches_first() {
        let mut pool = Pool::default();
        pool.add(
            vec![
                found("https://example.com/unrelated", "Gardening basics", "Soil and sunlight in 2012."),
                found(
                    "https://doc.rust-lang.org/book/async.html",
                    "Rust async runtime and concurrency",
                    "The Rust async runtime and concurrency model with tokio in 2026.",
                ),
            ],
            1.0,
        );
        let context = vec!["tokio".to_string(), "concurrency".to_string()];
        let order = rank(
            &mut pool.entries,
            &Question { text: "rust async runtime", context: &context, year: 2026, meaning: None },
        );
        assert_eq!(order, vec![1, 0]);
        assert_eq!(pool.entries[0].relevance.graph_proximity, 0.0);
    }

    #[test]
    fn the_same_address_from_two_searches_is_one_page() {
        let mut pool = Pool::default();
        pool.add(vec![found("https://Example.com/a/?utm_source=x", "A", "first passage")], 1.0);
        pool.add(
            vec![
                found("https://example.org/b", "B", "other"),
                found("https://example.com/a", "A", "second passage"),
            ],
            1.0,
        );
        assert_eq!(pool.entries.len(), 2);
        assert_eq!(pool.entries[0].excerpts, vec!["first passage", "second passage"]);
        assert_eq!(pool.sites(), 2);
    }

    #[test]
    fn one_site_gets_at_most_three_places_among_the_first_twenty() {
        let mut pool = Pool::default();
        let mut hits: Vec<Hit> = (0..10)
            .map(|i| found(&format!("https://big.example/{i}"), "coral reef", &format!("coral reef restoration {i}")))
            .collect();
        hits.extend((0..25).map(|i| found(&format!("https://site{i}.example/"), "coral", &format!("coral note {i}"))));
        pool.add(hits, 1.0);
        let order = rank(&mut pool.entries, &question("coral reef restoration"));
        let big = order[..20].iter().filter(|&&i| pool.entries[i].domain == "big.example").count();
        assert_eq!(big, 3);
        assert_eq!(order.len(), 35);
    }

    #[test]
    fn the_same_text_on_another_site_is_marked_as_a_copy() {
        let text = "Larval seeding raised settlement on degraded reefs by a wide margin in the two year trial that the team ran off the northern coast with many partners and volunteers helping";
        let mut pool = Pool::default();
        pool.add(
            vec![
                found("https://noaa.gov/x", "Study", text),
                found("https://copycat.example/x", "Study copy", text),
            ],
            1.0,
        );
        rank(&mut pool.entries, &question("larval seeding reefs"));
        assert_eq!(pool.entries[0].duplicate_of, None);
        assert_eq!(pool.entries[1].duplicate_of.as_deref(), Some(pool.entries[0].key.as_str()));
    }

    #[test]
    fn passages_are_short_exact_parts_that_match_the_question() {
        let text = format!(
            "{}\n\nCoral survival was 66% after outplanting.\n\n{}",
            "Unrelated filler sentence about nothing. ".repeat(30),
            "Other words follow here. ".repeat(40),
        );
        let passages = best_passages(std::slice::from_ref(&text), &term_list("coral survival"), 3);
        assert_eq!(passages.len(), 3);
        assert!(passages.iter().all(|p| p.chars().count() <= 500 && text.contains(p.as_str())));
        assert!(passages.iter().any(|p| p.contains("66%")));
    }

    #[test]
    fn near_identical_passages_of_one_page_are_given_once() {
        let passage = "Home batteries store solar power for the evening and cover short outages in most homes.";
        let mut pool = Pool::default();
        for text in [passage.to_string(), format!("## {passage}"), passage.replace("most homes.", "most homes today.")] {
            pool.add(vec![found("https://a.example/x", "Batteries", &text)], 1.0);
        }
        assert_eq!(pool.entries[0].excerpts.len(), 1);
        let copies = vec![passage.to_string(), passage.to_uppercase(), passage.to_string()];
        assert_eq!(best_passages(&copies, &term_list("home batteries"), 3).len(), 1);
        assert!(!same_passage(passage, "A different sentence about pumps and their yearly service."));
    }

    #[test]
    fn a_shown_passage_has_no_markdown_left() {
        let raw = "## 2. Powerwall\n| Pick | Battery |\n| --- | :--: |\n| Best | [Powerwall 3](https://t.example) |\n- \u{2192} **13.5 kWh** usable\n![x](https://i.example/a.png)";
        assert_eq!(
            plain_text(raw),
            "2. Powerwall Pick \u{b7} Battery Best \u{b7} Powerwall 3 13.5 kWh usable x"
        );
        assert_eq!(plain_text("| Pick | Battery | --- |"), "Pick \u{b7} Battery");
    }

    #[test]
    fn signs_comparisons_code_and_paths_are_not_taken_for_markdown() {
        for text in [
            "-5 \u{b0}C overnight",
            "+3% growth",
            "> 50 mg a day",
            ">50 mg",
            "#1 pick",
            "- 5 \u{b0}C",
            "C# and F# are .NET languages.",
            "The shell pipes a | b into the next command.",
            "-5 \u{b0}C overnight, then 3 - 4 degrees.",
            "Issue # 12 is still open.",
            "|x| is the absolute value of x.",
            "Call items[0](value) to run it.",
            "2 ** 8 is 256 and a ** b too.",
            "Citations [1][2] stay.",
            "Define __init__ in the class.",
            r"Saved to C:\Users\me\.cache\_x by default, not \n.",
        ] {
            assert_eq!(plain_text(text), text);
        }
        assert_eq!(plain_text("| Pick | Battery |\n| --- | :---: |\n| A1 | 10 h |"), "Pick \u{b7} Battery A1 \u{b7} 10 h");
        assert_eq!(
            plain_text("Pick | Battery\n--- | ---\nA1 | 10 h\nB2 | -4 h"),
            "Pick \u{b7} Battery A1 \u{b7} 10 h B2 \u{b7} -4 h"
        );
        assert_eq!(plain_text("## 2. Best budget pick"), "2. Best budget pick");
        assert_eq!(plain_text("Intro text. ## 2. Best pick"), "Intro text. 2. Best pick");
        assert_eq!(plain_text("- one\n* two\n---\n+ three"), "one two three");
        assert_eq!(plain_text("- 5 kWh\n- 10 kWh"), "5 kWh 10 kWh");
        assert_eq!(plain_text("> As the maker says"), "As the maker says");
        assert_eq!(
            plain_text("See [the guide](https://example.com/a_(b)) and ![a chart](/c.png)."),
            "See the guide and a chart."
        );
        assert_eq!(plain_text("Read [more](https://example.com/very-long"), "Read more");
        assert_eq!(plain_text("The **best** one, __by a margin__."), "The best one, by a margin.");
        assert_eq!(plain_text(r"1\. Use a\*b \[sic\]"), "1. Use a*b [sic]");
    }

    /// `cargo test --lib ranking_120 -- --ignored --nocapture`
    #[test]
    #[ignore = "timing; run in a quiet moment"]
    fn ranking_120_results_takes_under_50_ms() {
        let mut pool = Pool::default();
        let hits = (0..120)
            .map(|i| Hit {
                title: format!("Coral reef restoration report {i}"),
                url: format!("https://site{}.example/{i}", i % 50),
                published: Some("2026-01-01".into()),
                passages: vec![format!("Restoration of coral reefs, finding {i}. ").repeat(60); 3],
            })
            .collect();
        pool.add(hits, 1.0);
        let started = std::time::Instant::now();
        let order = rank(&mut pool.entries, &question("What restores coral reefs in 2026?"));
        let terms = term_list("What restores coral reefs in 2026?");
        let passages: usize = order.iter().map(|&i| pool.entries[i].passages(&terms).len()).sum();
        println!("rank + passages of {} results: {:?} ({passages})", order.len(), started.elapsed());
        assert!(started.elapsed() < std::time::Duration::from_millis(50) || cfg!(debug_assertions));
    }
}
