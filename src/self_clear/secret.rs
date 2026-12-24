//! Whether a text may hold a password, key or token, asked before cx writes someone's
//! words into a handoff (a file that can land in git). The answer only decides whether the
//! text is left out and pointed to, so it leans towards yes: a false alarm costs the reader
//! one command, a miss can't be taken back. By context and structure, not a list of
//! vendors: a name that says it holds a secret with a value by it, or a long token that
//! reads as random. A heuristic: a short secret with no such word near it is not seen.

/// Words that say a value by them is a secret, wherever they stand in a name
/// (`PGPASSWORD`, `client_secret`).
const STRONG: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "passwort",
    "secret",
    "credential",
    "apikey",
    "api_key",
    "api-key",
    "accesskey",
    "access_key",
    "privatekey",
    "private_key",
    "mnemonic",
    "authorization",
];
/// The same as a whole name.
const STRONG_ALONE: &[&str] = &["pw", "pwd", "psk", "totp", "2fa"];
/// The same as the last part of a name in code (`SMTP_PASS`, `API_TOKEN`).
const STRONG_LAST: &[&str] = &["pw", "pwd", "pass", "psk", "key", "token"];
/// Two words that name one.
const STRONG_TWO: &[(&str, &str)] = &[
    ("api", "key"),
    ("access", "key"),
    ("private", "key"),
    ("secret", "key"),
    ("auth", "key"),
    ("license", "key"),
    ("access", "token"),
    ("api", "token"),
    ("auth", "token"),
    ("bot", "token"),
    ("recovery", "code"),
    ("recovery", "codes"),
    ("recovery", "key"),
    ("backup", "code"),
    ("backup", "codes"),
    ("verification", "code"),
    ("security", "code"),
    ("recovery", "phrase"),
    ("seed", "phrase"),
];
/// Everyday words that name one only when the value by them looks made up.
const WEAK: &[&str] = &[
    "key", "token", "auth", "bearer", "cookie", "code", "signing", "wifi", "wi-fi", "pass", "login",
];
/// Those whose value is a few digits.
const NUMBER: &[&str] = &["pin", "code", "otp", "passcode"];
/// Where a known kind of key begins; what follows must not read as words.
const PREFIXES: &[&str] = &[
    "AKIA",
    "ASIA",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "hf_",
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "whsec_",
    "tskey-",
    "AIza",
    "npm_",
    "sbp_",
    "re_",
    "dop_v1_",
    "key-",
];
/// What may follow "the password is" (or stand after "password:") without being it.
const PROSE: &[&str] = &[
    "a",
    "about",
    "after",
    "again",
    "all",
    "already",
    "always",
    "an",
    "and",
    "any",
    "are",
    "as",
    "ask",
    "at",
    "available",
    "be",
    "because",
    "before",
    "but",
    "by",
    "can",
    "check",
    "correct",
    "didn't",
    "different",
    "do",
    "does",
    "doesn't",
    "empty",
    "every",
    "file",
    "for",
    "from",
    "gone",
    "handled",
    "have",
    "help",
    "here",
    "how",
    "i",
    "if",
    "in",
    "into",
    "invalid",
    "is",
    "isn't",
    "it",
    "its",
    "just",
    "kept",
    "known",
    "left",
    "manager",
    "missing",
    "my",
    "needed",
    "never",
    "new",
    "no",
    "none",
    "not",
    "now",
    "null",
    "of",
    "off",
    "ok",
    "okay",
    "on",
    "one",
    "only",
    "optional",
    "or",
    "our",
    "out",
    "plain",
    "please",
    "prompt",
    "protected",
    "read",
    "required",
    "right",
    "safe",
    "same",
    "saved",
    "see",
    "set",
    "shown",
    "so",
    "somewhere",
    "still",
    "stored",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "they",
    "this",
    "to",
    "too",
    "true",
    "false",
    "under",
    "unknown",
    "until",
    "up",
    "use",
    "used",
    "using",
    "valid",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
    "will",
    "with",
    "without",
    "wrong",
    "yes",
    "you",
    "your",
];

/// Whether `text` may hold a secret. In a person's own words (`person`) a plain word after
/// "the password is" counts too; agents write about secrets all day and quote them as code.
pub(super) fn may_hold(text: &str, person: bool) -> bool {
    if text.contains("PRIVATE KEY-----") {
        return true;
    }
    if text.split_whitespace().any(url_password) {
        return true;
    }
    // Quotes, brackets and separators stand between a name and its value in code, JSON, XML
    // and tables; blank lines may too.
    let plain: String = text
        .chars()
        .map(|c| {
            if "\"'`{}<>(),;&|[]".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let lines: Vec<Vec<&str>> = plain
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|l| !l.is_empty())
        .collect();
    lines.iter().enumerate().any(|(i, line)| {
        let keys = speaks_of_keys(line);
        if line
            .iter()
            .any(|w| known_key(w) || long_random(w, keys, person))
        {
            return true;
        }
        // (A value may stand under its name, in a table a row further.)
        let next: Vec<&str> = lines[i + 1..].iter().take(2).flatten().copied().collect();
        named_value(line, &next, person) || on_a_command_line(line) || seed_phrase(line, &next)
    })
}

/// A password given to a program that takes one: `sshpass -p x`, `mysql -px`, `curl -u a:x`.
fn on_a_command_line(line: &[&str]) -> bool {
    const TAKES: &[&str] = &[
        "sshpass",
        "mysql",
        "mysqldump",
        "mysqladmin",
        "mariadb",
        "mongo",
        "mongosh",
        "mongodump",
        "redis-cli",
        "docker",
        "podman",
        "helm",
        "7z",
        "7za",
        "zip",
        "unzip",
        "rar",
        "unrar",
        "sqlcmd",
        "htpasswd",
        "smbclient",
        "curl",
        "openssl",
    ];
    let Some(at) = line.iter().position(|w| TAKES.contains(w)) else {
        return false;
    };
    let value = |v: &str| {
        v.chars().any(|c| c.is_ascii_alphabetic()) && !v.starts_with(['$', '-', '/', '~', '.']) && {
            let b = bare(v).to_lowercase();
            b.len() > 3 && !["pass", "password", "passwd", "secret", "stdin"].contains(&b.as_str())
        }
    };
    let rest = &line[at + 1..];
    rest.iter().enumerate().any(|(i, w)| {
        let next = rest.get(i + 1).copied().unwrap_or("");
        match *w {
            // (`docker run -p 80:80` and `-p name` of other commands: a value of words.)
            "-p" | "-P" | "-a" => value(next) && (line[at] == "sshpass" || unlike_words(next)),
            "-u" | "-U" | "--user" => next
                .split_once([':', '%'])
                .is_some_and(|(_, v)| value(v) || digits(v)),
            w => {
                let glued = w.strip_prefix("-p").or_else(|| w.strip_prefix("pass:"));
                glued.is_some_and(|v| value(v) && unlike_words(v))
                    || (line[at] == "htpasswd" && unlike_words(w) && !w.contains(['/', '.']))
            }
        }
    })
}

/// Twelve or more plain words after a wallet's or a recovery phrase's name.
fn seed_phrase(line: &[&str], next: &[&str]) -> bool {
    let named = |w: &&str| {
        let w = bare(w).to_lowercase();
        ["seed", "mnemonic", "recovery", "phrase"].contains(&w.as_str())
    };
    let Some(at) = line.iter().position(named) else {
        return false;
    };
    let mut run = 0;
    let mut said = 0;
    for w in line[at + 1..].iter().chain(next) {
        if (2..=12).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase()) {
            run += 1;
            said += usize::from(PROSE.contains(w));
            if run >= 12 && said * 3 <= run {
                return true;
            }
        } else {
            (run, said) = (0, 0);
        }
    }
    false
}

/// Whether a short `text` may be the secret `asked` for ("what is the Wi-Fi password?").
pub(super) fn may_answer(asked: &str, text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let asks = asked.lines().any(|l| {
        let l: Vec<&str> = l.split_whitespace().collect();
        l.iter()
            .enumerate()
            .any(|(i, w)| kind(i.checked_sub(1).map(|p| l[p]), w) == Some(true))
    });
    asks && words.len() <= 6 && words.iter().any(|w| unlike_words(w) || digits(bare(w)))
}

/// A word without the quotes, brackets and punctuation around it.
fn bare(w: &str) -> &str {
    w.trim_matches(|c: char| "\"'`*()[]{}<>|,;".contains(c))
        .trim_end_matches(['.', ':', '?', ',', '='])
}
fn digits(w: &str) -> bool {
    (4..=12).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Whether a word (after `before`) names a secret: Some(true) surely, Some(false) an
/// everyday word that may.
fn kind(before: Option<&str>, w: &str) -> Option<bool> {
    let w = bare(w).trim_start_matches('-').to_lowercase();
    if w.len() > 60 || w.contains('/') || w == "1password" {
        return None;
    }
    if let Some(at) = STRONG.iter().find_map(|s| w.find(s).map(|i| i + s.len())) {
        // `password-file`, `secret_name`, `secretary`: about one, or something else.
        let rest = &w[at..];
        return matches!(rest, "" | "s" | "'s").then_some(true);
    }
    let last = w.rsplit('_').next().unwrap_or(&w);
    if STRONG_ALONE.contains(&w.as_str()) || (last != w && STRONG_LAST.contains(&last)) {
        return Some(true);
    }
    let before = before.map(|b| bare(b).to_lowercase());
    if before.is_some_and(|b| STRONG_TWO.contains(&(b.as_str(), w.as_str()))) {
        return Some(true);
    }
    (WEAK.contains(&w.as_str()) || NUMBER.contains(&w.as_str())).then_some(false)
}

/// Whether a line names a secret with a value by it.
fn named_value(line: &[&str], next: &[&str], person: bool) -> bool {
    for (i, w) in line.iter().enumerate() {
        let before = i.checked_sub(1).map(|p| line[p]);
        // `NAME=value`, `name:value`.
        let split = w
            .find(['=', ':'])
            .filter(|at| !w[*at..].starts_with("://"))
            .map(|at| (&w[..at], &w[at + 1..]));
        if let Some((name, value)) = split.filter(|(_, v)| !bare(v).is_empty()) {
            match kind(before, name) {
                Some(true) if !benign(value, &[], person) => return true,
                Some(false) if weak_value(name, value) => return true,
                _ => {}
            }
            continue;
        }
        let Some(strong) = kind(before, w) else {
            continue;
        };
        let rest = &line[i + 1..];
        let link = |w: &str| matches!(w, "is" | "was" | "=" | ":" | "->" | "=>" | "is:");
        // The value right after it: `password: x`, `the password is x`.
        let direct = if split.is_some() || w.ends_with([':', '=']) {
            Some(if rest.is_empty() { next } else { rest })
        } else {
            rest.iter()
                .take(3)
                .position(|r| link(r))
                .map(|at| &rest[at + 1..])
        };
        // (`Authorization: Basic x`.)
        let scheme = |w: &str| ["basic", "bearer", "digest"].contains(&w.to_lowercase().as_str());
        let direct = direct.map(|d| match d {
            [s, rest @ ..] if scheme(s) && !rest.is_empty() => rest,
            d => d,
        });
        let value = direct.and_then(|d| d.first().map(|v| (*v, &d[1..])));
        if let Some((v, after)) = value {
            if (strong && !benign(v, after, person)) || weak_value(w, v) {
                return true;
            }
        }
        // `password hunter2`.
        if strong && rest.first().is_some_and(|v| mixed(v)) {
            return true;
        }
        // Or anywhere near it: `log in as bob with x`.
        let near = || {
            line[i.saturating_sub(8)..i]
                .iter()
                .chain(rest.iter().take(12))
                .chain(next.iter().take(if strong && (person || line.len() < 8) {
                    12
                } else {
                    0
                }))
        };
        if strong && near().any(|v| unlike_words(v)) {
            return true;
        }
        let name = bare(w).to_lowercase();
        if (NUMBER.contains(&name.as_str())
            && rest.iter().any(|w| link(w))
            && near().any(|v| digits(bare(v)) && v.len() >= 4))
            || ((name.ends_with(".login") || w.starts_with("auth=") || (person && name == "login"))
                && near().any(|v| unlike_words(v)))
            || (name == "pass" && rest.first().is_some_and(|v| made_up(v)))
        {
            return true;
        }
    }
    false
}

/// Whether `v` is the value of an everyday word that may name a secret: it looks made up,
/// or it is a PIN's or a code's digits.
fn weak_value(name: &str, v: &str) -> bool {
    let name = bare(name).to_lowercase();
    made_up(v) || mixed(v) || (NUMBER.contains(&name.as_str()) && digits(bare(v)))
}
/// What stands near a secret's name and was not written as words.
fn unlike_words(v: &str) -> bool {
    made_up(v) || word_number(v)
}
/// A word, one sign and a number, as people make passwords: `Copper#104`, `Harbor/5759`.
fn word_number(v: &str) -> bool {
    let b = bare(v);
    let Some(at) = b.find(|c: char| !c.is_ascii_alphabetic()) else {
        return false;
    };
    let (w, rest) = b.split_at(at);
    let n = rest.trim_start_matches(|c: char| "#!@$%^&*:/-_".contains(c));
    let sign = rest.len() - n.len();
    let sure = rest.starts_with(['#', '!', '@', '$', '%', '^', '&', '*']);
    w.len() >= 4
        && w.as_bytes()[0].is_ascii_uppercase()
        && sign <= 1
        && (if sure { 2 } else { 3 }..=6).contains(&n.len())
        && n.bytes().all(|b| b.is_ascii_digit())
}
/// Letters with digits in one run, as `hunter2`: no version, unit, path or slug.
fn mixed(v: &str) -> bool {
    let b = bare(v);
    let letters = b.bytes().filter(u8::is_ascii_alphabetic).count();
    (6..=64).contains(&b.len())
        && letters >= 4
        && letters < b.len()
        && b.bytes().all(|c| c.is_ascii_alphanumeric())
        && !hex(b)
}

/// Whether what stands where a secret's value would is plainly not one: a stand-in, a
/// variable, a path, or prose (`after`: the words after it).
fn benign(v: &str, after: &[&str], person: bool) -> bool {
    let b = bare(v);
    let low = b.to_lowercase();
    if b.len() < 3 || v.starts_with(['$', '<', '{']) || low.contains("redacted") {
        return true;
    }
    if b.contains('/') && b.starts_with(['~', '/', '.']) {
        return true;
    }
    let upper = |c: char| c.is_ascii_uppercase() || c == '_';
    if b.chars().all(upper) && b.contains('_') {
        return true;
    }
    if b.chars().all(|c| matches!(c, 'x' | 'X' | '.' | '*' | '…')) {
        return true;
    }
    if !low
        .chars()
        .all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '-'))
    {
        return false;
    }
    let prose = |w: &str| PROSE.contains(&w);
    !person
        || prose(&low)
        || ["ed", "ing", "ly", "able", "ible"].iter().any(|e| low.ends_with(e))
        // A sentence goes on ("the password is wifi related, as far as I know").
        || after.first().is_some_and(|w| {
            let w = bare(w).to_lowercase();
            !v.ends_with([',', '.', ';'])
                && !matches!(w.as_str(), "and" | "but" | "for" | "so" | "on" | "if")
                && prose(&w)
        })
}

/// Whether a word looks made up rather than written: letters with digits or symbols
/// among them, and no version, unit, date, file, path, address or slug.
fn made_up(v: &str) -> bool {
    let b = v
        .trim_matches(|c: char| "\"'`()[]{}<>|,;".contains(c))
        .trim_end_matches(['.', ':', '?', ',']);
    let n = b.chars().count();
    if !(6..=200).contains(&n)
        || !b.is_ascii()
        || b.starts_with(['$', '-', '~', '/', '.', '@', '#'])
    {
        return false;
    }
    let letters = b.bytes().filter(u8::is_ascii_alphabetic).count();
    let numbers = b.bytes().filter(u8::is_ascii_digit).count();
    let symbols = b.bytes().filter(|c| b"!@#$%^&*+=~?".contains(c)).count();
    if letters == 0 || numbers + symbols == 0 || b.contains("://") || b.contains('(') {
        return false;
    }
    // `bob@host`, `x=1`, `50%`, `C++`: written, not made up.
    if numbers == 0 && (symbols == 1 && !b.contains(['!', '$', '^', '&', '#', '%']) || letters < 3)
    {
        return false;
    }
    if b.contains('/') && !b.contains(['!', '$', '^', '&', '#', '%']) {
        let word_number = b
            .split_once('/')
            .is_some_and(|(a, c)| word(a) && a.len() > 2 && digits(c));
        return word_number;
    }
    let parts: Vec<&str> = b
        .split(['-', '_', '.', ':', '@', '='])
        .filter(|p| !p.is_empty())
        .collect();
    // Hyphenated or dotted, each part a word, a number or a short tag: a slug, a version,
    // a file, an address. One part of hex among them: an id (`cx-b4dab048`).
    if parts.len() > 1 {
        let odd = parts.iter().filter(|p| !plain(p)).count();
        let ids = parts.iter().filter(|p| !plain(p) && hex(p)).count();
        return odd > ids;
    }
    !(hex(b) || plain(b) && symbols == 0 && tag(b))
}
fn hex(p: &str) -> bool {
    p.len() >= 6
        && p.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `AKIA…`, `ghp_…`: a known key, its rest not words (`hf_hub_download`).
fn known_key(w: &str) -> bool {
    PREFIXES.iter().any(|p| {
        w.match_indices(p).any(|(at, _)| {
            let inside = w[..at].chars().next_back();
            let tail: String = w[at + p.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                .collect();
            !inside.is_some_and(|c| c.is_ascii_alphanumeric())
                && tail.len() >= 12
                && !tail
                    .split(['-', '_', '.'])
                    .filter(|p| !p.is_empty())
                    .all(plain)
        })
    })
}

/// `scheme://user:password@host`, or a webhook's address.
fn url_password(w: &str) -> bool {
    let Some((_, rest)) = w.split_once("://") else {
        return false;
    };
    if [
        "hooks.slack.com/",
        "discord.com/api/webhooks/",
        "discordapp.com/api/webhooks/",
    ]
    .iter()
    .any(|h| rest.starts_with(h))
    {
        return true;
    }
    rest.rsplit_once('@').is_some_and(|(cred, _)| {
        cred.split_once(':').is_some_and(|(user, pw)| {
            !user.contains('/') && !pw.is_empty() && !pw.starts_with(['$', '<', '{', '['])
        })
    })
}

/// A token of 20 or more characters with a part that reads as random text. `keys`: its line
/// speaks of keys, and of no commit; else long hex is taken for an id.
fn long_random(w: &str, keys: bool, person: bool) -> bool {
    w.split(|c: char| !(c.is_ascii_alphanumeric() || "_-+/=.~%".contains(c)))
        .filter(|t| t.len() >= 20)
        .any(|t| {
            // (A bare hex of a key's length: agents write digests, people paste keys.)
            if person && hex(t) && matches!(t.len(), 32 | 64) {
                return true;
            }
            let path = t.contains('/');
            t.split('/').any(|seg| {
                // A file's name, or a segment of a path: ids live there.
                let file = seg.rsplit_once('.').is_some_and(|(s, e)| {
                    !s.is_empty()
                        && (1..=8).contains(&e.len())
                        && e.bytes().all(|b| b.is_ascii_alphanumeric())
                });
                if file && path {
                    return false;
                }
                let parts: Vec<&str> = seg
                    .split(['-', '_', '.', '+', '=', '~', '%'])
                    .filter(|p| !p.is_empty())
                    .collect();
                // A UUID, and hex of a digest's or a commit's length, is an id unless the
                // text speaks of keys.
                let ids = parts.iter().all(|p| hex(p) || p.len() <= 5 || word(p));
                if ids && !(parts.iter().any(|p| p.len() >= 32) && keys) {
                    return false;
                }
                let least = if path { 24 } else { 16 };
                parts
                    .iter()
                    .any(|p| p.len() >= least && !plain(p) && (!hex(p) || keys))
            })
        })
}
fn speaks_of_keys(line: &[&str]) -> bool {
    let low = line.join(" ").to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| low.contains(w));
    says(&["key", "token", "secret", "passw", "credential"])
        && !says(&[
            "sha", "commit", "branch", "digest", "hash", "origin/", "checksum",
        ])
}

/// A part of a name that was written: a word, a number, a short tag, up to 3 characters.
fn plain(p: &str) -> bool {
    p.len() <= 3 || p.bytes().all(|b| b.is_ascii_digit()) || word(p) || tag(p)
}
/// A word or unit with a number: `seed7`, `16gb`, `M2`, `cu124`, `H264`.
fn tag(p: &str) -> bool {
    let runs = runs(p);
    match runs.as_slice() {
        [a, b] | [a, b, _] if runs.len() == 2 || runs[2].len() <= 3 => {
            let (l, n) = if a.as_bytes()[0].is_ascii_digit() {
                (b, a)
            } else {
                (a, b)
            };
            n.len() <= 8 && (l.len() <= 3 || (word(l) && n.len() <= 3))
        }
        _ => false,
    }
}
/// Runs of letters and of digits, in order.
fn runs(p: &str) -> Vec<&str> {
    let b = p.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    for i in 1..=b.len() {
        if i == b.len() || b[i].is_ascii_digit() != b[from].is_ascii_digit() {
            if p.is_char_boundary(from) && p.is_char_boundary(i) {
                out.push(&p[from..i]);
            }
            from = i;
        }
    }
    out
}
/// Letters that read as a word or a name: few case changes, and a vowel in every long
/// run of one case.
fn word(p: &str) -> bool {
    if p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let b = p.as_bytes();
    let mut pieces: Vec<usize> = vec![1];
    for i in 1..b.len() {
        if b[i].is_ascii_uppercase() && b[i - 1].is_ascii_lowercase() {
            pieces.push(0);
        }
        *pieces.last_mut().unwrap_or(&mut 0) += 1;
    }
    if pieces.len() > 1 && p.len() / pieces.len() < 4 {
        return false;
    }
    let low = p.to_lowercase();
    let vowels = low.bytes().filter(|c| b"aeiouy".contains(c)).count();
    let mut dry = 0;
    let mut driest = 0;
    for c in low.bytes() {
        dry = if b"aeiouy".contains(&c) { 0 } else { dry + 1 };
        driest = driest.max(dry);
    }
    p.len() <= 5 || (vowels * 6 >= p.len() && driest <= 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// None of these is anyone's; keys of a known kind are put together here, so no scanner
    /// takes this file for a leak.
    #[test]
    fn a_text_with_a_secret_is_seen() {
        let r = "9fKq2LxV7bTz4RmW8cYd3NhP";
        for text in [
            "the password is sunflower",
            "password: hunter2",
            "Password for the lab box is Copper#104, use it",
            "log in with bob / the pw is letmein",
            "user bob\npassword\ntr0ub4dor!",
            "export DB_PASSWORD='s3cr3tpw'",
            "{\"client_secret\": \"a81bc81b-dead-4e5d\"}",
            "my pin is 4821",
            "the code: 482913",
            "sshpass -p winter ssh bob@box",
            "curl -u bob:winter https://x.example",
            "postgres://bob:hunter2@db.example/x",
            "https://hooks.slack.com/services/T0/B0/x",
            &format!("here is the key {r}"),
            &format!("{r}{r}"),
            &format!("{}{r}", "ghp_"),
            &format!("{}{r}", "sk-"),
            &format!("{}IOSFODNN7EXAMPL2", "AKIA"),
            &format!("Authorization: Bearer {r}"),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc",
            "the seed phrase: army van defense carry jealous true garbage claim echo media make crunch",
        ] {
            assert!(may_hold(text, true), "{text}");
        }
    }

    /// Everyday talk, of keys and passwords too, is not withheld.
    #[test]
    fn a_text_without_one_is_not() {
        for text in [
            "use the blue one, not the red one",
            "the password is wrong, ask me again",
            "is the password in the manager?",
            "don't put passwords in the handoff",
            "the key idea is to cut the second token count",
            "press the space key 3 times, then tab",
            "see commit 8377e450 on feat/start-prompt in ~/cx/worktrees/start-prompt",
            "session 8139a123-f4f3-4260-8246-2df9320d19ef is done",
            "https://example.com/docs/api-keys/how-to-rotate",
            "set password: $DB_PASSWORD",
            "REPORT repo=/home/u/cx branch=feat/start-prompt sha=8377e450 gate=pass",
            "opens at 10:30, runs 1920x1080 on cuda:0 with torch 2.9.1",
        ] {
            assert!(!may_hold(text, true), "{text}");
            assert!(!may_hold(text, false), "as an agent's: {text}");
        }
        // An agent's own talk about passwords is no password.
        assert!(!may_hold("The check says the password is stale", false));
    }

    #[test]
    fn a_short_answer_to_a_question_for_a_secret_is_one() {
        assert!(may_answer("What is the Wi-Fi password?", "Harbor5759"));
        assert!(may_answer("I need the PIN.\nWhich password is it?", "4821"));
        assert!(!may_answer(
            "What is the Wi-Fi password?",
            "skip that for now"
        ));
        assert!(!may_answer("Which colour?", "Harbor5759"));
    }

    /// Odd text must not end the waiter.
    #[test]
    fn no_text_panics() {
        for text in [
            "",
            "=",
            ":",
            "é=ü",
            "password",
            "password:",
            "pässword: ß1é",
            "-p",
            "sshpass -p",
            "://@",
            "a://b:@",
            "key=é9ü8ö7",
        ] {
            for person in [true, false] {
                may_hold(text, person);
                may_hold(&format!("password {text} is {text}\n{text}"), person);
                may_answer(text, text);
            }
        }
    }
}
