//! Compare equivalent written and numeric forms without changing the model
//! input, user terminology or protected placeholders.
use super::{kana, values};
use regex::{Captures, Regex};
use std::sync::LazyLock;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// The first comparison has already failed. Only explicit day-first dates
/// qualify here. Never turn "May I" or an arbitrary name into a month.
fn day_first(s: &str) -> std::borrow::Cow<'_, str> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(0?[1-9]|[12][0-9]|3[01])(?:st|nd|rd|th)? (?:of )?",
            r"(january|february|march|april|may|june|july|august|september|october|november|december)",
            r"(?:,? ([0-9]{4}))?\b"
        )).unwrap()
    });
    DATE.replace_all(s, |c: &Captures| {
        let month = MONTHS.iter().position(|&v| v == &c[2]).unwrap() + 1;
        let year = c
            .get(3)
            .map(|y| format!("{}年", y.as_str()))
            .unwrap_or_default();
        format!("{year}{month}月{}日", c[1].trim_start_matches('0'))
    })
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 8] = [
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn small(s: &str) -> Option<usize> {
    ONES.iter().position(|&v| v == s)
}

fn written(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut words = s
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '%' | '/'))
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('.'))
        .peekable();
    while let Some(word) = words.next() {
        let mut n = if let Some(i) = TENS.iter().position(|&v| v == word) {
            let tens = 10 * (i + 2);
            if let Some(units @ 1..=9) = words.peek().and_then(|w| small(w)) {
                words.next();
                tens + units
            } else {
                tens
            }
        } else if word == "a" && words.peek() == Some(&"hundred") {
            1
        } else if let Some(n) = small(word) {
            n
        } else {
            continue;
        };
        if words.peek() == Some(&"hundred") && (1..=9).contains(&n) {
            words.next();
            n *= 100;
            if words.peek() == Some(&"and")
                || words
                    .peek()
                    .is_some_and(|w| small(w).is_some() || TENS.contains(w))
            {
                // Mixed hundreds are not two independent amounts.
                return vec![];
            }
        }
        match words.peek().copied() {
            Some("thousand" | "million" | "billion" | "trillion" | "hundred") => return vec![],
            Some("point") => {
                words.next();
                if words.peek().is_some_and(|w| {
                    small(w).is_some() || w.starts_with(|c: char| c.is_ascii_digit())
                }) {
                    return vec![];
                }
                out.push(n.to_string());
            }
            Some("percent") => {
                words.next();
                out.push(format!("{n}%"));
            }
            Some("can" | "of" | "must" | "may" | "should" | "would" | "another")
                if word == "one" => {}
            _ => out.push(n.to_string()),
        }
    }
    out
}

fn months(s: &str, target: &str, extra: &mut Vec<String>) {
    if !target.contains('月') {
        return;
    }
    static MONTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:early|mid|late|until|through|before|after|from|to|by|beginning of|start of|end of|as of)[ -]",
            r"(january|february|march|april|may|june|july|august|september|october|november|december)\b"
        )).unwrap()
    });
    for c in MONTH.captures_iter(s) {
        let month = MONTHS.iter().position(|&v| v == &c[1]).unwrap() + 1;
        let mark = format!("{month}月");
        if target
            .match_indices(&mark)
            .any(|(i, _)| !target[..i].ends_with(|c: char| c.is_ascii_digit()))
        {
            extra.push(month.to_string());
        }
    }
}

fn counters(source: &str, target: &str, src: &[String], dst: &[String]) -> bool {
    if src.len() <= dst.len() {
        return false;
    }
    // Each Japanese counter must have a corresponding, non-overlapping
    // Chinese expression. Never waive a naked digit or a missing unit.
    static COUNTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"([0-9]+)(つ|人|番目|シード)").unwrap());
    const HAN: [&str; 11] = [
        "零", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十",
    ];
    let mut text = target.to_string();
    let mut counts = dst.to_vec();
    for c in COUNTER.captures_iter(source) {
        let Ok(n @ 1..=10) = c[1].parse::<usize>() else {
            continue;
        };
        if c[1].starts_with('0') {
            continue;
        }
        let digit = HAN[n];
        let mut names = match &c[2] {
            "つ" => vec![format!("{digit}个")],
            "人" => vec![format!("{digit}人"), format!("{digit}名")],
            _ => vec![format!("第{digit}")],
        };
        match (&c[2], n) {
            ("つ", 1) if source.contains("の1つ") => names.insert(0, "之一".into()),
            ("人", 1) if source.contains("1人で") => {
                names.extend(["独自".into(), "单独".into(), "一个人".into()])
            }
            ("人", 2) => {
                names.extend(["两个人".into(), "两名".into(), "两位".into(), "两人".into()])
            }
            ("つ", 2) => names.push("两个".into()),
            _ => {}
        }
        for name in names {
            let mut found = false;
            for (i, _) in text.match_indices(&name) {
                let end = i + name.len();
                let numeral =
                    |c: char| "零一二两三四五六七八九十百千万亿".contains(c) || c.is_ascii_digit();
                if (name.starts_with('第') && text[end..].starts_with(numeral))
                    || (!name.starts_with(['第', '之']) && text[..i].ends_with(numeral))
                {
                    continue;
                }
                text.replace_range(i..end, " ");
                counts.push(n.to_string());
                found = true;
                break;
            }
            if found {
                break;
            }
        }
    }
    counts.sort();
    counts == src
}

// One explicitly qualified price. A bare dollar sign is ambiguous. Compare
// integer amounts in the same currency without rounding or inferring an
// exchange rate. Leave compound amounts and other numbers to the strict path.
pub(super) fn scaled_price(
    source: &str,
    target: &str,
    src: &[String],
    dst: &[String],
) -> Option<bool> {
    if !source.contains('$') || src.len() != 1 || dst.len() != 1 {
        return None;
    }
    static PRICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(AUD|CAD|NZD|USD|US)\$[ \t]*([1-9][0-9]{0,8})[ \t]+(thousand|million|billion)\b",
        )
        .unwrap()
    });
    let p = PRICE.captures(source)?;
    let prefix = &source[..p.get(0)?.start()];
    if prefix.trim_end().ends_with(['+', '-', '−']) || src[0] != format!("${}", &p[2]) {
        return None;
    }
    if target.contains(&p[0]) && src == dst {
        return None;
    }
    let currency = match &p[1] {
        "AUD" => &["澳元", "澳币"][..],
        "CAD" => &["加元", "加拿大元"][..],
        "NZD" => &["新西兰元", "纽元"][..],
        _ => &["美元", "美金"][..],
    };
    let units = match &p[3] {
        "thousand" => 1_000,
        "million" => 1_000_000,
        _ => 1_000_000_000,
    };
    let amount = p[2].parse::<u64>().ok()? * units;
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"([1-9][0-9]{0,17})[ \t]*(万|亿)?[ \t]*(澳元|澳币|加元|加拿大元|新西兰元|纽元|美元|美金)"
    ).unwrap()
    });
    let normalized = super::strip_thousands_commas(target);
    let Some(a) = AMOUNT.captures(&normalized) else {
        return Some(false);
    };
    let n = a[1].parse::<u64>().ok()?;
    let factor = match a.get(2).map(|v| v.as_str()) {
        Some("万") => 10_000,
        Some("亿") => 100_000_000,
        _ => 1,
    };
    let key = if currency[0] == "美元" && factor == 1 {
        format!("${}", &a[1])
    } else {
        a[1].to_string()
    };
    Some(currency.contains(&&a[3]) && dst[0] == key && n.checked_mul(factor) == Some(amount))
}

fn history(source: &str, target: &str, dst: &[String]) -> bool {
    static DECADE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([12][0-9]{2}0)s\b").unwrap());
    static CENTURY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth) century\b",
        )
        .unwrap()
    });
    static WAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bworld war ([12])\b").unwrap());
    if source.contains(" century") {
        if let Some(c) = CENTURY.captures(source) {
            let n = [
                "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth",
                "ninth", "tenth",
            ]
            .iter()
            .position(|q| *q == &c[1])
            .unwrap()
                + 1;
            let marker = format!("{n}世纪");
            if target.contains(&marker) && values(&source.replacen(&c[0], &marker, 1)) == dst {
                return true;
            }
        }
    }
    if source.contains("world war ") {
        if let Some(c) = WAR.captures(source) {
            let zh = if &c[1] == "1" {
                "第一次世界大战"
            } else {
                "第二次世界大战"
            };
            if target.contains(zh) && values(&source.replacen(&c[0], zh, 1)) == dst {
                return true;
            }
        }
    }
    if target.contains("年代") {
        let normalized = DECADE.replace_all(source, |c: &Captures| {
            let year = format!("{}年代", &c[1]);
            if target.contains(&year) {
                year
            } else {
                c[0].to_string()
            }
        });
        return normalized != source && values(&normalized) == dst;
    }
    false
}

/// Literal values must all be present. Only remaining occurrences may be
/// matched against spelled-out quantities. Do not cancel repeated values
/// with a single source occurrence.
pub(super) fn equivalent(source: &str, target: &str, src: &[String], dst: &[String]) -> bool {
    if source.chars().any(kana) {
        return counters(source, target, src, dst)
            || super::japanese::numeric_alias(source, target, src, dst);
    }
    let s = source.to_ascii_lowercase();
    if (s.contains(" century") || s.contains("world war ") || target.contains("年代"))
        && values(&s) == src
        && history(&s, target, dst)
    {
        return true;
    }
    let dates = day_first(&s);
    let converted;
    let required = if dates != s {
        // Keep original case outside the dates, especially in units,
        // filenames and shortcuts. Do not normalize an unrelated value.
        if values(&s) != src {
            return false;
        }
        converted = values(&dates);
        &converted[..]
    } else {
        src
    };
    if required.len() > dst.len() {
        return false;
    }
    let mut literals = required.iter().peekable();
    let mut extra = Vec::new();
    for v in dst {
        if literals.peek().is_some_and(|&a| a == v) {
            literals.next();
        } else {
            extra.push(v);
        }
    }
    if literals.next().is_some() {
        return false;
    }
    if extra.is_empty() {
        return true;
    }
    let mut allowed = written(&s);
    months(&s, target, &mut allowed);
    if s.contains("until noon") {
        if let Some(&clock) = extra
            .iter()
            .find(|v| matches!(v.as_str(), "12" | "中午12点" | "中午12:00"))
        {
            allowed.push(clock.clone());
        }
    }
    for value in extra {
        let Some(i) = allowed.iter().position(|v| v == value) else {
            return false;
        };
        allowed.swap_remove(i);
    }
    true
}
