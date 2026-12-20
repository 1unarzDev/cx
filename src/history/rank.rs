//! Ranking (docs/design/history.md): field-weighted BM25 over a session's signals,
//! then multipliers for what makes a session the one you remember: recent, you took
//! part in it, it is not one of a hundred cron runs, its question and artifact were
//! moments apart and both match, it lives in the repo you named. Repeats of one
//! automated prompt collapse into one row; handoff chains into one thread.
use super::{Record, DAY};
use std::collections::{HashMap, HashSet};

/// Fields in weight order. A term's hits are weighted per field (BM25F), so a word
/// in a title counts for more than the same word in a written file's path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Field {
    Title,
    Summary,
    Question,
    Artifact,
    Ask,
    Action,
    File,
    Folder,
}
const FIELDS: [Field; 8] = [
    Field::Title,
    Field::Summary,
    Field::Question,
    Field::Artifact,
    Field::Ask,
    Field::Action,
    Field::File,
    Field::Folder,
];
fn weight(f: Field) -> f64 {
    match f {
        Field::Title => 3.0,
        Field::Summary => 2.5,
        Field::Question | Field::Artifact => 2.0,
        Field::Ask => 1.5,
        Field::Action => 1.5,
        Field::File => 0.8,
        Field::Folder => 1.0,
    }
}
const K1: f64 = 1.2;
const B: f64 = 0.75;

const STOP: &[&str] = &[
    "a", "an", "the", "of", "for", "to", "in", "on", "and", "or", "was", "is", "be", "it", "its",
    "that", "where", "which", "with", "me", "my", "i", "this", "what", "about", "at", "from", "by",
    "session", "sessions", "agent", "were", "had", "has", "have", "did", "do", "when", "last",
    "one", "there", "then", "he", "she", "they", "we", "you", "your", "find", "while", "how",
    "who", "why", "our", "us", "can", "could", "would", "should", "will", "just", "also", "some",
    "any", "into", "onto", "are", "been", "these", "those", "here", "but", "not",
];
/// Past-tense verbs of doing or seeing ("the session that put…", "I viewed…", "it
/// showed me…"): they say that the remembered moment happened, which is true of every
/// session, not what it was about. Dropped as typed, before stemming, so "view" or
/// "open" as a word of content still counts.
const MEMORY_VERBS: &[&str] = &[
    "put",
    "developed",
    "built",
    "made",
    "worked",
    "showed",
    "shown",
    "viewed",
    "saw",
    "seen",
    "opened",
    "got",
    "gave",
    "wanted",
    "used",
    "looked",
    "happened",
];
/// Words that describe the moment rather than its content: they select sessions with
/// that kind of signal instead of matching text.
fn intent(t: &str) -> Option<Intent> {
    Some(match t {
        "question" | "ask" | "asked" | "asking" | "answer" | "answered" => Intent::Question,
        // A page a session showed is its artifact ("while I had its plan page open").
        "artifact" | "publish" | "published" | "web" | "page" | "webpage" => Intent::Artifact,
        "deploy" | "deployed" | "deployment" | "hosted" => Intent::Deploy,
        _ => return None,
    })
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Intent {
    Question,
    Artifact,
    Deploy,
}

/// A light English stemmer: enough that "questions" finds "question" and "deployed"
/// finds "deploy", never so much that two different words collide often.
pub(super) fn stem(w: &str) -> String {
    let n = w.len();
    if !w.is_ascii() || n <= 3 {
        return w.to_owned();
    }
    if n > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..n - 3]);
    }
    if n > 5 && w.ends_with("ing") {
        return w[..n - 3].to_owned();
    }
    if n > 4 && w.ends_with("ed") && !w.ends_with("eed") {
        return w[..n - 2].to_owned();
    }
    if w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        return w[..n - 1].to_owned();
    }
    w.to_owned()
}
/// Words of a text, lowercased and stemmed, plus each dotted, dashed or underscored
/// compound whole (`look.example.dev`, `orca-program`), so an exact host or folder
/// name matches as one token as well as by its parts.
pub(super) fn tokens(text: &str, out: &mut Vec<String>) {
    for raw in text.split(|c: char| c.is_whitespace() || "/\\,;:()[]{}<>\"`|=*!?#".contains(c)) {
        let raw = raw.trim_matches(|c: char| !c.is_alphanumeric());
        // A possessive is its word (`orca's` is `orca`, not a compound with `s`).
        let raw = ["'s", "’s"]
            .iter()
            .find_map(|p| raw.strip_suffix(p))
            .unwrap_or(raw);
        if raw.is_empty() || raw.len() > 80 {
            continue;
        }
        let lower = raw.to_lowercase();
        let mut parts = 0;
        for p in lower.split(|c: char| !c.is_alphanumeric()) {
            // One letter says nothing (`don't`'s `t`); a number may (`round 3`).
            let word = p.len() >= 2 || p.bytes().all(|b| b.is_ascii_digit());
            if !p.is_empty() && word && p.len() <= 40 {
                parts += 1;
                out.push(stem(p));
            }
        }
        if parts > 1 {
            out.push(lower);
        }
    }
}

/// One record's text, tokenized per field.
pub(super) struct Doc {
    fields: [HashMap<String, u16>; 8],
    lens: [u32; 8],
    /// Each question's and artifact's tokens (for the matched moment and co-occurrence).
    questions: Vec<HashSet<String>>,
    artifacts: Vec<HashSet<String>>,
    /// Each question's, artifact's and action's (or host's) token counts and length: a
    /// session is as close a match as its best moment, so thirteen questions never
    /// dilute the one that fits, nor eight deploys the one to the host you typed.
    items: [Vec<(HashMap<String, u16>, u32)>; 3],
}
fn field_text(r: &Record, f: Field) -> Vec<String> {
    let mut v = Vec::new();
    match f {
        Field::Title => {
            v.extend(r.custom_title.clone());
            v.extend(r.ai_title.clone());
            v.extend(r.agent_name.clone());
            v.extend(r.handoff_title.clone());
            if let Some(h) = &r.handoff {
                v.push(file_stem(h));
            }
        }
        Field::Summary => v.extend(r.summary.clone()),
        Field::Question => {
            for q in &r.questions {
                // The header is what the user saw as the question's tab: count it twice.
                v.push(q.header.clone());
                v.push(q.header.clone());
                v.push(q.text.clone());
                v.push(q.options.clone());
                v.push(q.answer.clone());
            }
        }
        Field::Artifact => {
            for a in &r.artifacts {
                v.push(a.title.clone());
                v.push(a.file.clone());
                v.extend(a.host.clone());
            }
        }
        Field::Ask => {
            v.push(r.first_ask.clone());
            v.extend(r.asks.iter().cloned());
        }
        Field::Action => {
            v.extend(r.domains.iter().cloned());
            v.extend(r.actions.iter().cloned());
        }
        Field::File => v.extend(r.files.iter().cloned()),
        Field::Folder => {
            v.push(r.folder.clone());
            v.extend(r.repo.clone());
            v.extend(r.branch.clone());
        }
    }
    v
}
pub(super) fn file_stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(s, _)| s).to_owned()
}
pub(super) fn doc(r: &Record) -> Doc {
    let mut fields: [HashMap<String, u16>; 8] = Default::default();
    let mut lens = [0u32; 8];
    let mut buf = Vec::new();
    for (i, f) in FIELDS.iter().enumerate() {
        buf.clear();
        for t in field_text(r, *f) {
            tokens(&t, &mut buf);
        }
        lens[i] = buf.len() as u32;
        for t in buf.drain(..) {
            *fields[i].entry(t).or_default() += 1;
        }
    }
    let set = |texts: Vec<&str>| {
        let mut b = Vec::new();
        for t in texts {
            tokens(t, &mut b);
        }
        b.into_iter().collect::<HashSet<_>>()
    };
    let counted = |texts: Vec<&str>| {
        let mut b = Vec::new();
        for t in texts {
            tokens(t, &mut b);
        }
        let len = b.len() as u32;
        let mut m: HashMap<String, u16> = HashMap::new();
        for t in b {
            *m.entry(t).or_default() += 1;
        }
        (m, len)
    };
    let items = [
        r.questions
            .iter()
            .map(|q| counted(vec![&q.header, &q.header, &q.text, &q.options, &q.answer]))
            .collect(),
        r.artifacts
            .iter()
            .map(|a| counted(vec![&a.title, &a.file, a.host.as_deref().unwrap_or("")]))
            .collect(),
        r.domains
            .iter()
            .chain(&r.actions)
            .map(|a| counted(vec![a]))
            .collect(),
    ];
    Doc {
        fields,
        lens,
        items,
        questions: r
            .questions
            .iter()
            .map(|q| set(vec![&q.header, &q.text, &q.answer]))
            .collect(),
        artifacts: r
            .artifacts
            .iter()
            .map(|a| set(vec![&a.title, &a.file]))
            .collect(),
    }
}

/// A parsed query: content terms, the compounds typed whole, intents and filters.
#[derive(Default, Debug)]
pub struct Query {
    pub(super) terms: Vec<String>,
    pub(super) compounds: Vec<String>,
    pub(super) intents: Vec<Intent>,
    pub(super) folder: Option<String>,
    pub(super) device: Option<String>,
    pub(super) has_question: bool,
    pub(super) has_artifact: bool,
    /// [start, end) in Unix seconds: sessions active that day.
    pub(super) day: Option<(i64, i64)>,
    /// The last term may be a prefix (typing in the panel).
    pub(super) prefix: bool,
}
/// `in:<folder>`, `has:question`, `has:artifact`, `dev:<device>`, `today`, `yesterday`,
/// `12-16` or `2026-12-16`; everything else is search text.
pub fn parse(q: &str, now: i64, tz: i64) -> Query {
    let mut out = Query {
        prefix: !q.ends_with(' ') && !q.is_empty(),
        ..Default::default()
    };
    let today = (now + tz).div_euclid(DAY) * DAY - tz;
    for w in q.split_whitespace() {
        let lower = w.to_lowercase();
        if let Some(f) = lower.strip_prefix("in:") {
            out.folder = Some(f.to_owned()).filter(|f| !f.is_empty());
        } else if let Some(d) = lower.strip_prefix("dev:") {
            out.device = Some(d.to_owned()).filter(|d| !d.is_empty());
        } else if lower == "has:question" || lower == "has:questions" {
            out.has_question = true;
        } else if lower == "has:artifact" || lower == "has:artifacts" {
            out.has_artifact = true;
        } else if lower == "today" {
            out.day = Some((today, today + DAY));
        } else if lower == "yesterday" {
            out.day = Some((today - DAY, today));
        } else if let Some(day) = date_word(&lower, now, tz) {
            out.day = Some((day, day + DAY));
        } else if MEMORY_VERBS.contains(&lower.trim_matches(|c: char| !c.is_alphanumeric())) {
            continue;
        } else {
            let mut t = Vec::new();
            tokens(&lower, &mut t);
            // A compound typed whole is one term (its parts only back it up in `score`).
            if let Some(c) = t
                .last()
                .filter(|c| c.contains(|c: char| !c.is_alphanumeric()))
            {
                if !out.compounds.contains(c) {
                    out.compounds.push(c.clone());
                }
                continue;
            }
            for t in t {
                if let Some(i) = intent(&t) {
                    if !out.intents.contains(&i) {
                        out.intents.push(i);
                    }
                } else if !STOP.contains(&t.as_str()) && !out.terms.contains(&t) {
                    out.terms.push(t);
                }
            }
        }
    }
    out
}
/// `MM-DD` (this year, or last year when that is still ahead) or `YYYY-MM-DD`, as the
/// local midnight.
fn date_word(w: &str, now: i64, tz: i64) -> Option<i64> {
    let parts: Vec<&str> = w.split('-').collect();
    let num = |s: &str| {
        s.parse::<i64>()
            .ok()
            .filter(|_| s.chars().all(|c| c.is_ascii_digit()))
    };
    let (y, m, d) = match parts.as_slice() {
        [m, d] if m.len() <= 2 && d.len() <= 2 => {
            let year = super::civil_year(now + tz);
            (year, num(m)?, num(d)?)
        }
        [y, m, d] if y.len() == 4 => (num(y)?, num(m)?, num(d)?),
        _ => return None,
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut day = super::extract::days_from_civil(y, m, d) * DAY - tz;
    if parts.len() == 2 && day > now {
        day = super::extract::days_from_civil(y - 1, m, d) * DAY - tz;
    }
    Some(day)
}

/// The corpus statistics BM25 needs: how many documents hold each token, and each
/// field's average length.
pub(super) struct Stats {
    n: f64,
    df: HashMap<String, u32>,
    avg: [f64; 8],
    /// A question's, an artifact's and an action's average length.
    avg_item: [f64; 3],
}
pub(super) fn stats(docs: &[&Doc]) -> Stats {
    let mut df: HashMap<String, u32> = HashMap::new();
    let mut tot = [0f64; 8];
    for d in docs {
        let mut seen: HashSet<&str> = HashSet::new();
        for (i, f) in d.fields.iter().enumerate() {
            tot[i] += f64::from(d.lens[i]);
            for t in f.keys() {
                if seen.insert(t) {
                    *df.entry(t.clone()).or_default() += 1;
                }
            }
        }
    }
    let n = docs.len().max(1) as f64;
    let mut item = [(0f64, 0f64); 3];
    for d in docs {
        for (k, list) in d.items.iter().enumerate() {
            for (_, len) in list {
                item[k].0 += f64::from(*len);
                item[k].1 += 1.0;
            }
        }
    }
    Stats {
        n,
        df,
        avg: tot.map(|t| (t / n).max(1.0)),
        avg_item: item.map(|(t, c)| (t / c.max(1.0)).max(1.0)),
    }
}

/// What made a record match: its score and the moment to show.
#[derive(Clone, Debug, Default)]
pub struct Scored {
    pub score: f64,
    pub moment: Option<Moment>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Moment {
    pub kind: String,
    pub text: String,
    pub at: i64,
}

/// How much of a term a document holds, per field: exact hits, and (for the last
/// term while typing) tokens it begins, at 0.7.
fn count(f: &HashMap<String, u16>, t: &str, prefix: bool) -> f64 {
    let exact = f.get(t).copied().unwrap_or(0) as f64;
    if !prefix || t.len() < 2 {
        return exact;
    }
    exact
        + 0.7
            * f.iter()
                .filter(|(k, _)| k.len() > t.len() && k.starts_with(t))
                .map(|(_, n)| f64::from(*n))
                .sum::<f64>()
}
fn term_score(s: &Stats, d: &Doc, t: &str, prefix: bool) -> f64 {
    let mut tf = 0.0;
    for (i, f) in FIELDS.iter().enumerate() {
        let item = match f {
            Field::Question => Some(0),
            Field::Artifact => Some(1),
            Field::Action => Some(2),
            _ => None,
        };
        let v = match item {
            // The best single question, artifact or action, normalized by an average one.
            Some(k) => d.items[k]
                .iter()
                .map(|(m, len)| {
                    count(m, t, prefix) / (1.0 - B + B * f64::from(*len) / s.avg_item[k])
                })
                .fold(0.0, f64::max),
            None => {
                let h = count(&d.fields[i], t, prefix);
                if h > 0.0 {
                    h / (1.0 - B + B * f64::from(d.lens[i]) / s.avg[i])
                } else {
                    0.0
                }
            }
        };
        tf += weight(*f) * v;
    }
    if tf == 0.0 {
        return 0.0;
    }
    let n = f64::from(s.df.get(t).copied().unwrap_or(0));
    let idf = (1.0 + (s.n - n + 0.5) / (n + 0.5)).ln().max(0.05);
    idf * tf / (K1 + tf)
}

/// The context a score is computed in.
pub(super) struct Ctx<'a> {
    pub now: i64,
    pub cwd_repo: Option<&'a str>,
    /// Every word of every session's repo and folder name.
    pub project_words: HashSet<String>,
}
/// Words that name a project: a word of a repo's or folder's name held by at least
/// three sessions, where at least half of all sessions with that word anywhere are in
/// such a place. `orca` qualifies (said mostly where it is worked on); `data`, `site`
/// or `design`, a scratch folder's name and said in sessions everywhere, do not.
pub(super) fn project_words(rs: &[&Record], s: &Stats) -> HashSet<String> {
    let mut at: HashMap<String, u32> = HashMap::new();
    for r in rs {
        let mut w = place_words(r);
        w.sort();
        w.dedup();
        for t in w {
            *at.entry(t).or_default() += 1;
        }
    }
    at.into_iter()
        .filter(|(t, n)| *n >= 3 && 2 * n >= s.df.get(t).copied().unwrap_or(0))
        .map(|(t, _)| t)
        .collect()
}
/// The words of a session's repo and folder name.
pub(super) fn place_words(r: &Record) -> Vec<String> {
    let mut t = Vec::new();
    for w in r
        .repo
        .iter()
        .chain(std::iter::once(&last_component(&r.folder)))
    {
        tokens(w, &mut t);
    }
    t
}

/// Score one record (None: it does not match the query).
pub(super) fn score(q: &Query, s: &Stats, r: &Record, d: &Doc, c: &Ctx) -> Option<Scored> {
    let n_terms = q.terms.len() + q.compounds.len() + q.intents.len();
    let mut lex = 0.0;
    let mut matched = 0usize;
    let mut hit_terms: Vec<&str> = Vec::new();
    for (i, t) in q.terms.iter().enumerate() {
        let last = i + 1 == q.terms.len() && q.compounds.is_empty();
        let v = term_score(s, d, t, q.prefix && last);
        if v > 0.0 {
            lex += v;
            matched += 1;
            hit_terms.push(t);
        }
    }
    // A compound typed whole (a host, a folder name) that matches whole is worth more
    // than its parts.
    for t in &q.compounds {
        let v = term_score(s, d, t, false);
        if v > 0.0 {
            lex += 1.5 * v;
            matched += 1;
            hit_terms.push(t);
        } else {
            let mut parts = Vec::new();
            tokens(t, &mut parts);
            parts.retain(|p| p != t);
            let got: Vec<f64> = parts.iter().map(|p| term_score(s, d, p, false)).collect();
            if !got.is_empty() && got.iter().all(|v| *v > 0.0) {
                lex += 0.6 * got.iter().sum::<f64>();
                matched += 1;
            }
        }
    }
    let want = |i: Intent| q.intents.contains(&i);
    let has = |i: Intent| match i {
        Intent::Question => !r.questions.is_empty(),
        Intent::Artifact => r.artifacts.iter().any(|a| a.ok),
        Intent::Deploy => !r.actions.is_empty(),
    };
    for i in &q.intents {
        if has(*i) {
            matched += 1;
        }
    }
    let content_terms = q.terms.len() + q.compounds.len();
    if content_terms > 0 && lex == 0.0 {
        return None;
    }
    let coverage = if n_terms == 0 {
        1.0
    } else {
        matched as f64 / n_terms as f64
    };
    let base = if content_terms == 0 { 1.0 } else { lex };
    let mut score = base * (0.25 + 0.75 * coverage * coverage);

    // Recency: a tie-breaker that fades over weeks, never a filter.
    let age = (c.now - r.end.max(r.start)).max(0) as f64 / DAY as f64;
    score *= 0.55 + 0.45 * (-age / 21.0).exp();
    // You took part: typed turns and answered questions.
    let answered = r.questions.iter().filter(|q| !q.answer.is_empty()).count();
    score *= 1.0 + 0.3 * ((r.human_turns as f64 + 2.0 * answered as f64) / 8.0).min(1.0);
    if r.automated {
        score *= 0.3;
    }
    for i in &q.intents {
        score *= if has(*i) { 1.3 } else { 0.8 };
    }
    // A question asked within minutes of an artifact publish, both matching the query:
    // "it showed me the page and asked me".
    let near = |qi: usize, ai: usize| (r.questions[qi].at - r.artifacts[ai].at).abs() <= 300;
    let mut pair = false;
    let mut pair_hit = false;
    for qi in 0..r.questions.len() {
        for ai in 0..r.artifacts.len() {
            if near(qi, ai) {
                pair = true;
                let qh = hit_terms.iter().any(|t| d.questions[qi].contains(*t));
                let ah = hit_terms.iter().any(|t| d.artifacts[ai].contains(*t));
                pair_hit |= qh && ah;
            }
        }
    }
    // Asking for both kinds of moment and having them back to back is the memory
    // itself ("it showed me the page and asked"); query words in both, more so.
    if pair && want(Intent::Question) && want(Intent::Artifact) {
        score *= 1.6;
    }
    if pair_hit {
        score *= 1.4;
    }
    // Words in the title say what the session was about; the same words elsewhere
    // may be a passing mention.
    if content_terms > 0 {
        let title = &d.fields[0];
        let in_title = hit_terms.iter().filter(|t| title.contains_key(**t)).count();
        score *= 1.0 + 0.3 * in_title as f64 / content_terms as f64;
    }
    // A host you typed that this session deployed or published to (its deploy actions
    // name it), not one it only mentions.
    if q.compounds.iter().any(|t| {
        hit_terms.contains(&t.as_str())
            && r.actions.iter().any(|a| {
                let mut toks = Vec::new();
                tokens(a, &mut toks);
                toks.contains(t)
            })
    }) {
        // Enough to outweigh the same host in a question (questions weigh more than
        // actions): typed alone, a host means where something went live.
        score *= 1.6;
    }
    // The project you named: a query word that is some session's repo or folder name
    // (`orca`, `harness`) says where to look. Sessions elsewhere, unless their title
    // names it too, fall well behind.
    let place = place_words(r);
    let named: Vec<&String> = q
        .terms
        .iter()
        .chain(&q.compounds)
        .filter(|t| c.project_words.contains(*t))
        .collect();
    if !named.is_empty() {
        let title = &d.fields[0];
        if named
            .iter()
            .any(|t| place.contains(*t) || title.contains_key(*t))
        {
            score *= 1.15;
        } else {
            score *= 0.5;
        }
    }
    if c.cwd_repo.is_some() && c.cwd_repo == r.repo.as_deref() {
        score *= 1.1;
    }
    Some(Scored {
        score,
        moment: moment(q, r, d, &hit_terms),
    })
}
fn last_component(p: &str) -> String {
    p.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_owned()
}

/// The moment to show: the question or artifact the query hit most (an asked
/// question, an artifact when the query asks for one), else the title, else the ask.
fn moment(q: &Query, r: &Record, d: &Doc, hit: &[&str]) -> Option<Moment> {
    let count = |set: &HashSet<String>| hit.iter().filter(|t| set.contains(**t)).count();
    let want_q = q.intents.contains(&Intent::Question) || q.has_question;
    let want_a = q.intents.contains(&Intent::Artifact) || q.has_artifact;
    // Both kinds asked for: the artifact and the question asked right after it.
    if want_q && want_a {
        let mut best: Option<(usize, usize, usize)> = None;
        for (ai, a) in r.artifacts.iter().enumerate() {
            for (qi, qu) in r.questions.iter().enumerate() {
                if (qu.at - a.at).abs() <= 300 {
                    let n = count(&d.artifacts[ai]) + count(&d.questions[qi]);
                    if best.is_none_or(|(b, _, _)| n >= b) {
                        best = Some((n, ai, qi));
                    }
                }
            }
        }
        if let Some((_, ai, qi)) = best {
            let (a, qu) = (&r.artifacts[ai], &r.questions[qi]);
            let title = if a.title.is_empty() {
                &a.file
            } else {
                &a.title
            };
            return Some(Moment {
                kind: "artifact+question".into(),
                text: format!("{title} → asked: {}", qu.header),
                at: a.at,
            });
        }
    }
    let mut best: Option<(usize, Moment)> = None;
    // Ties go to the later moment (where the session got to).
    let mut consider = |n: usize, m: Moment| {
        if n > 0 && best.as_ref().is_none_or(|(b, _)| n >= *b) {
            best = Some((n, m));
        }
    };
    for (i, qu) in r.questions.iter().enumerate() {
        let n = count(&d.questions[i]) + usize::from(want_q);
        let text = if qu.header.is_empty() {
            qu.text.clone()
        } else {
            format!("{} — {}", qu.header, qu.text)
        };
        consider(
            n,
            Moment {
                kind: "question".into(),
                text,
                at: qu.at,
            },
        );
    }
    for (i, a) in r.artifacts.iter().enumerate() {
        let n = count(&d.artifacts[i]) + usize::from(want_a);
        let text = if a.title.is_empty() {
            a.file.clone()
        } else {
            a.title.clone()
        };
        consider(
            n,
            Moment {
                kind: "artifact".into(),
                text,
                at: a.at,
            },
        );
    }
    if let Some((_, m)) = best {
        return Some(m);
    }
    if hit.is_empty() {
        return None;
    }
    // A compound (a host) counts double: the action that names it is the one.
    let in_text = |text: &str| {
        let mut t = Vec::new();
        tokens(text, &mut t);
        hit.iter()
            .filter(|h| t.iter().any(|x| x == **h))
            .map(|h| {
                if h.contains(|c: char| !c.is_alphanumeric()) {
                    2
                } else {
                    1
                }
            })
            .sum::<usize>()
    };
    let action = r
        .actions
        .iter()
        .map(|a| (in_text(a), a))
        .filter(|(n, _)| *n > 0)
        .max_by_key(|(n, _)| *n);
    let strong = action.is_some_and(|(n, _)| n >= 2);
    if strong {
        return action.map(|(_, a)| Moment {
            kind: "action".into(),
            text: a.clone(),
            at: 0,
        });
    }
    if let Some(s) = r.summary.as_deref().filter(|s| in_text(s) > 0) {
        return Some(Moment {
            kind: "summary".into(),
            text: s.to_owned(),
            at: 0,
        });
    }
    if let Some((_, a)) = action {
        return Some(Moment {
            kind: "action".into(),
            text: a.clone(),
            at: 0,
        });
    }
    if in_text(&r.first_ask) > 0 {
        return Some(Moment {
            kind: "ask".into(),
            text: r.first_ask.clone(),
            at: r.start,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_keep_compounds_whole_and_stem_words() {
        let mut t = Vec::new();
        tokens(
            "Deployed to look.example.dev from orca-program's questions",
            &mut t,
        );
        for want in [
            "deploy",
            "look",
            "example",
            "dev",
            "look.example.dev",
            "orca",
            "program",
            "question",
        ] {
            assert!(t.iter().any(|x| x == want), "{want} in {t:?}");
        }
    }

    #[test]
    fn query_words_split_into_terms_intents_and_filters() {
        let now = super::super::extract::iso_secs("2026-12-19T12:00:00Z").unwrap();
        let q = parse(
            "orca architecture next steps question artifact in:orca has:question 12-16",
            now,
            0,
        );
        assert_eq!(q.terms, vec!["orca", "architecture", "next", "step"]);
        assert_eq!(q.intents, vec![Intent::Question, Intent::Artifact]);
        assert_eq!(q.folder.as_deref(), Some("orca"));
        assert!(q.has_question);
        let day = super::super::extract::iso_secs("2026-12-16T00:00:00Z").unwrap();
        assert_eq!(q.day, Some((day, day + DAY)));
        let q = parse("look.example.dev preview", now, 0);
        assert_eq!(q.compounds, vec!["look.example.dev"]);
        assert_eq!(q.terms, vec!["preview"]);
        // A future MM-DD means last year's.
        let q = parse("12-25", now, 0);
        let day = super::super::extract::iso_secs("2025-12-25T00:00:00Z").unwrap();
        assert_eq!(q.day, Some((day, day + DAY)));
    }
}
