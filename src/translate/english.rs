use super::word_at;
use regex::Regex;
use std::sync::LazyLock;

const SMALL_WORDS: [&str; 12] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve",
];
const SMALL_CN: [&str; 12] = [
    "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "十一", "十二",
];
// “以下” can include the boundary. Only disambiguate a single age
// already tied to an exclusive term. Leave other numbers and user
// translations untouched; the normal validator still checks the result.
pub(super) fn strict_age(mut answer: String, refs: &[(String, String)]) -> String {
    if !answer.contains("岁以下") || answer.contains(['含', '括']) {
        return answer;
    }
    for (key, term) in refs {
        let Some(n) = key.strip_prefix("under ") else {
            continue;
        };
        if n.is_empty()
            || n.len() > 2
            || !n.bytes().all(|b| b.is_ascii_digit())
            || term != &format!("未满{n}岁")
            || answer.contains(term)
        {
            continue;
        }
        let spelling = format!("{n}岁以下");
        let Some((prefix, _)) = answer.split_once(&spelling) else {
            continue;
        };
        if prefix.ends_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '至' | '-' | '–'))
            || answer.matches("岁以下").count() != 1
        {
            continue;
        }
        answer.replace_range(prefix.len()..prefix.len() + spelling.len(), term);
    }
    answer
}
fn number(s: &str) -> Option<&str> {
    if s.len() <= 2
        && s.as_bytes().first() != Some(&b'0')
        && s.bytes().all(|v| v.is_ascii_digit())
        && !s.is_empty()
    {
        return Some(s);
    }
    SMALL_WORDS
        .iter()
        .position(|&v| v == s)
        .map(|i| SMALL_CN[i])
}

// Restrict the exception to an unambiguous morning-to-noon range.
// Other quantities in the sentence still pass the regular value check.
pub(super) fn until_noon(source: &str, target: &str) -> Option<Result<String, ()>> {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bfrom (one|two|three|four|five|six|seven|eight|nine|ten|eleven) (?:until|to|till) noon\b").unwrap()
    });
    static CN_RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(上午|早上|早晨|清晨|凌晨|下午|晚上|夜间|中午)?[ \t]*",
            r"(1[01]|0?[1-9]|十一|[一二两三四五六七八九十])(?:点|时|:00)\s*",
            r"(?:至|到|[-—~～])\s*(?:中午|正午)(?:[ \t]*(?:12|十二)(?:点|时|:00))?"
        ))
        .unwrap()
    });
    let mut ranges = RANGE.captures_iter(source).peekable();
    ranges.peek()?;
    let mut rest = String::new();
    let mut end = 0;
    let mut spans = CN_RANGE.captures_iter(target);
    for range in ranges {
        let Some(found) = spans.next() else {
            return Some(Err(()));
        };
        let m = found.get(0).unwrap();
        let prefix = &target[..m.start()];
        let hour = &found[2];
        let actual = if hour == "两" {
            "二"
        } else {
            hour.parse::<usize>()
                .ok()
                .and_then(|h| SMALL_CN.get(h.saturating_sub(1)).copied())
                .unwrap_or(hour)
        };
        if Some(actual) != number(&range[1].to_ascii_lowercase())
            || found
                .get(1)
                .is_some_and(|v| matches!(v.as_str(), "下午" | "晚上" | "夜间" | "中午"))
            || prefix
                .trim_end()
                .ends_with(|c: char| c.is_ascii_digit() || matches!(c, '十' | '晚' | '午'))
            || target[m.end()..]
                .trim_start()
                .starts_with(|c: char| c.is_ascii_digit() || matches!(c, ':' | '半' | '十'))
        {
            return Some(Err(()));
        }
        rest.push_str(&target[end..m.start()]);
        end = m.end();
    }
    if spans.next().is_some() {
        return Some(Err(()));
    }
    rest.push_str(&target[end..]);
    Some(Ok(rest))
}

// "Two minutes too late to catch" means the passenger missed the service.
// Preserve both the duration and that negative outcome. Only accept a
// complete clause, with no unaccounted conditions, names or extra stops.
pub(super) fn missed_departure(s: &str) -> Option<String> {
    if !s.contains(" too late to ") && !s.contains(" missed ") {
        return None;
    }
    static TRIP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(i|we|you|he|she|they) (?:(?:was|were) (?:just |only )?([a-z]+|[0-9]{1,3}) (seconds?|minutes?|hours?) too late to (?:catch|board|make)|missed) ",
        r"the (first |last |next )?(bus|train|ferry|flight|subway|tram|shuttle|coach)",
        r"(?: by (?:just |only )?([a-z]+|[0-9]{1,3}) (seconds?|minutes?|hours?))?([.!]?)$"
    )).unwrap()
    });
    let c = TRIP.captures(s)?;
    let (n, u) = match (c.get(2), c.get(6)) {
        (Some(n), None) => (n.as_str(), &c[3]),
        (None, Some(n)) => (n.as_str(), &c[7]),
        _ => return None,
    };
    let duration = match n {
        "a" | "an" | "one" => "一",
        "two" => "两",
        _ if n.parse::<u16>().is_ok_and(|v| v > 0) => n,
        _ => number(n)?,
    };
    let unit = match u.trim_end_matches('s') {
        "second" => "秒",
        "minute" => "分钟",
        "hour" => "小时",
        _ => return None,
    };
    let subject = match &c[1] {
        "i" => "我",
        "we" => "我们",
        "you" => "你",
        "he" => "他",
        "she" => "她",
        "they" => "他们",
        _ => return None,
    };
    let service = match &c[5] {
        "bus" => "公交车",
        "train" => "火车",
        "ferry" => "渡轮",
        "flight" => "航班",
        "subway" => "地铁",
        "tram" => "有轨电车",
        "shuttle" => "接驳车",
        "coach" => "长途客车",
        _ => return None,
    };
    let which = match c.get(4).map(|v| v.as_str()) {
        Some("first ") => "首班",
        Some("last ") => "末班",
        Some("next ") => "下一班",
        _ => "",
    };
    let end = match &c[8] {
        "." => "。",
        "!" => "！",
        _ => "",
    };
    Some(format!(
        "{subject}晚了{duration}{unit}，没赶上{which}{service}{end}"
    ))
}
fn weekday(day: &str) -> Option<&'static str> {
    Some(match day {
        "monday" => "周一",
        "tuesday" => "周二",
        "wednesday" => "周三",
        "thursday" => "周四",
        "friday" => "周五",
        "saturday" => "周六",
        "sunday" => "周日",
        _ => return None,
    })
}

// A negated validity notice sets a start date. Do not apply this to
// expiry dates, exceptions, ranges or fragments of a longer sentence.
pub(super) fn valid_from(text: &str) -> Option<String> {
    if !text.contains(" valid until ") {
        return None;
    }
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(the|this|that|your) (ticket|pass|voucher|coupon|permit|card) ",
            r"(?:is not|isn['’]t|will not be|won['’]t be) valid until ([a-z]+)(\.?)$"
        ))
        .unwrap()
    });
    let c = START.captures(text)?;
    let prefix = match &c[1] {
        "this" => "这张",
        "that" => "那张",
        "your" => "你的",
        _ => "该",
    };
    let item = match &c[2] {
        "ticket" => "票",
        "pass" => "通行证",
        "voucher" => "代金券",
        "coupon" => "优惠券",
        "permit" => "许可证",
        "card" => "卡",
        _ => return None,
    };
    let time = match &c[3] {
        "tomorrow" => "明天",
        "noon" => "中午",
        "midnight" => "午夜",
        day => weekday(day)?,
    };
    let end = if c[4].is_empty() { "" } else { "。" };
    Some(format!("{prefix}{item}要到{time}才生效{end}"))
}

// "Up to 48 hours before arrival" is a cutoff, not a window in the
// final 48 hours. Only parse an explicit permission and its whole deadline.
pub(super) fn booking_deadline(text: &str) -> Option<String> {
    if !text.contains(" up to ") {
        return None;
    }
    static DEADLINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(?:you (?:can|may) (cancel|change|modify) (?:your |the )?(booking|reservation|appointment)|",
        r"(bookings?|reservations?|appointments?) (?:can|may) be (cancelled|canceled|changed|modified)) ",
        r"up to ([a-z]+|[1-9][0-9]{0,2}) (minutes?|hours?|days?|weeks?) ",
        r"(in advance|before (?:arrival|departure|hotel check-in|the appointment))(\.?)$"
    )).unwrap()
    });
    let c = DEADLINE.captures(text)?;
    let action = c.get(1).or_else(|| c.get(4))?.as_str();
    let subject = c.get(2).or_else(|| c.get(3))?.as_str();
    let action = if action.starts_with("cancel") {
        "取消"
    } else {
        "更改"
    };
    let subject = if subject.starts_with("appointment") {
        "预约"
    } else {
        "预订"
    };
    let n = match &c[5] {
        "a" | "an" => "一",
        "two" => "两",
        s if s.bytes().all(|b| b.is_ascii_digit()) => s,
        s => number(s)?,
    };
    let quantity = format!("{n}{}", super::time_unit(&c[6])?);
    let end = if c[8].is_empty() { "" } else { "。" };
    let event = match &c[7] {
        "before arrival" => "抵达",
        "before departure" => "出发",
        "before hotel check-in" => "办理入住",
        "before the appointment" => "预约时间",
        _ => {
            return Some(format!(
                "最迟可以在预定时间前{quantity}{action}{subject}{end}"
            ))
        }
    };
    Some(format!("最迟可在{event}前{quantity}{action}{subject}{end}"))
}

// Distinguish when the booking was made from when it can be changed.
fn booking_window(s: &str) -> Option<String> {
    if !s.contains(" made ") || !s.contains(" until ") {
        return None;
    }
    static WINDOW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(bookings?|reservations?|appointments?) made (after|before) ",
            r"((?:1[0-2]|0?[1-9])(?::[0-5][0-9])? ?[ap]m) (?:cannot|can't|can’t) be ",
            r"(changed|modified|cancell?ed) until ([a-z]+)$"
        ))
        .unwrap()
    });
    let c = WINDOW.captures(s)?;
    let kind = if c[1].starts_with("appointment") {
        "预约"
    } else {
        "预订"
    };
    let when = if &c[2] == "before" {
        "之前"
    } else {
        "之后"
    };
    let time = super::canonical(&c[3]);
    let action = if c[4].starts_with("cancel") {
        "取消"
    } else {
        "更改"
    };
    let limit = match &c[5] {
        "tomorrow" => "明天",
        "noon" => "中午",
        "midnight" => "午夜",
        day => weekday(day)?,
    };
    Some(format!("{time}{when}提交的{kind}要到{limit}才能{action}"))
}

// An initial wish ("if only we had ...") has no quantitative limit.
// Ordinary conditions such as "if only one item fits" still need one.
pub(super) fn wish(s: &str) -> bool {
    static WISH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^if only (?:i|we|you|he|she|they|it|(?:my|your|our|his|her|their) [a-z]+) ",
            r"(?:had|could|were|knew|would|hadn['’]t) [^,;.!?\r\n]+[.!]?$"
        ))
        .unwrap()
    });
    s.starts_with("if only ") && WISH.is_match(s)
}

pub(super) fn short_message(lower: &str) -> Option<String> {
    if lower.len() > 120 {
        return None;
    }
    let (s, stop) = lower
        .strip_suffix('.')
        .map(|s| (s, "。"))
        .or_else(|| lower.strip_suffix('!').map(|s| (s, "！")))
        .unwrap_or((lower, ""));
    if let Some(deal) = s.strip_prefix("buy ") {
        let (paid, free) = deal.strip_suffix(" free")?.split_once(" get ")?;
        let paid = paid.strip_suffix(',').unwrap_or(paid);
        return Some(format!("买{}送{}{stop}", number(paid)?, number(free)?));
    }
    // "Barely" still implies success, unlike "almost".
    if let Some((who, tail)) = s.split_once(" barely made it") {
        let who = match who {
            "i" => "我",
            "we" => "我们",
            "you" => "你",
            "he" => "他",
            "she" => "她",
            "they" => "他们",
            _ => return None,
        };
        let result = match tail {
            "" => "做到了",
            " in time" | " on time" => "赶上了",
            " out" => "出来了",
            " home" => "到了家",
            " back" => "回来了",
            _ => return None,
        };
        return Some(format!("{who}好不容易才{result}{stop}"));
    }
    // Isolated responses have a conventional reading. Do not apply this to
    // a partial match ("I'll pass the ball", "a close call from the ref").
    let reply = match s {
        "i'll pass" | "i’ll pass" | "i'll pass, thanks" | "i’ll pass, thanks" => {
            if s.ends_with("thanks") {
                "我就算了，谢谢"
            } else {
                "我就算了"
            }
        }
        "you're telling me" | "you’re telling me" if stop == "！" => "可不是嘛",
        "that was a close call" | "what a close call" => "真是好险",
        "it slipped my mind" | "that slipped my mind" => "我给忘了",
        "i wouldn't go that far" | "i wouldn’t go that far" => "我倒不至于这么说",
        "i'll sleep on it" | "i’ll sleep on it" => "我考虑一晚再决定",
        "it doesn't ring a bell" | "it doesn’t ring a bell" => "我没什么印象",
        "let's play it by ear" | "let’s play it by ear" => "咱们到时候再看吧",
        "you can say that again" if stop == "！" => "说得太对了",
        _ => return booking_window(s).map(|body| format!("{body}{stop}")),
    };
    Some(format!("{reply}{stop}"))
}

// Disambiguate a single expression for the local model. Keep the subject,
// the rest of the sentence and any numbers for the usual validation pass.
// Never rewrite multiple lines, quoted strings, or glossary-backed prompts.
pub(super) fn clarify_expression(source: &str) -> Option<String> {
    let body = source.trim();
    if body.len() > 180 || body.contains(['\r', '\n', '"', '“', '”', '`']) {
        return None;
    }
    let s = body.to_ascii_lowercase();
    let (stem, stop) = s
        .strip_suffix(['.', '!', '?'])
        .map_or((s.as_str(), ""), |v| (v, &body[v.len()..]));
    if stem.contains(['.', '!', '?', ';']) {
        return None;
    }
    if stem.ends_with("an arm and a leg") && stem.contains("cost") {
        static COST: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"\b(?:cost|costs|costing) (?:(?:me|her|him|you|us|them) )?an arm and a leg$",
            )
            .unwrap()
        });
        if COST.is_match(stem) {
            return Some(format!(
                "{}a fortune{stop}",
                &body[..stem.len() - "an arm and a leg".len()]
            ));
        }
    }
    if stem.ends_with(" for the world") && stem.contains(" miss ") {
        static EVENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)^(i|we) (?:really )?would(?:n['’]t| not) miss (it|this|that|(?:your|his|her|their|the|this) (?:wedding|party|graduation|concert|game|show|birthday|performance)) for the world$"
        ).unwrap()
        });
        let c = EVENT.captures(&body[..stem.len()])?;
        let event = match c[2].to_ascii_lowercase().as_str() {
            "it" | "that" => "that opportunity",
            "this" => "this opportunity",
            _ => &c[2],
        };
        return Some(format!(
            "{} would never miss {event} under any circumstances{stop}",
            &c[1]
        ));
    }
    if stem.contains("take a rain check") {
        static LATER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^((?:can|could|may) (?:i|we)|(?:we|i) (?:can|could)) take a rain check(?: on (lunch|dinner|brunch|breakfast|coffee|our date|our meeting))?$"
        ).unwrap()
        });
        let c = LATER.captures(stem)?;
        let plan = c.get(2).map_or("it", |v| v.as_str());
        return Some(format!(
            "{} postpone {plan} until another day{stop}",
            &body[..c[1].len()]
        ));
    }
    if stem.starts_with("it slipped my mind that ") {
        return Some(format!(
            "I forgot {}",
            &body["it slipped my mind that ".len()..]
        ));
    }
    if stem.ends_with("cross that bridge when we come to it") {
        let prefix = stem.strip_suffix("cross that bridge when we come to it")?;
        if matches!(
            prefix,
            "we'll " | "we’ll " | "we will " | "we can " | "let's " | "let’s "
        ) {
            return Some(format!(
                "{}deal with that problem when it arises{stop}",
                &body[..prefix.len()]
            ));
        }
    }
    if stem.ends_with(" a bell") {
        static FAMILIAR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(?:(?:does )?(?:this|that|the|your|his|her) (name|title|song|tune)|it|that) (?:ring|rings) a bell$"
        ).unwrap()
        });
        if FAMILIAR.is_match(stem) {
            let verb = if stem.ends_with("rings a bell") {
                "sounds familiar"
            } else {
                "sound familiar"
            };
            return Some(format!("{}{verb}{stop}", &body[..stem.rfind(" ring")? + 1]));
        }
    }
    None
}

// A time attached to a table or alarm describes the reservation or alarm
// itself. Keep it next to that noun, not the act of setting or booking it.
pub(super) fn scheduled_request(lower: &str) -> Option<String> {
    fn hour(h: &str) -> Option<String> {
        static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:上午|下午|中午|凌晨)?(?:[01]?\d|2[0-3])(?::[0-5]\d|点)$").unwrap()
        });
        if CLOCK.is_match(h) {
            return Some(h.to_string());
        }
        if h.parse::<usize>().is_ok_and(|v| v > 23) {
            return None;
        }
        Some(format!(
            "{}点",
            number(h.strip_suffix(" o'clock").unwrap_or(h))?
        ))
    }
    if !lower.contains("a table for ") && !lower.contains("alarm for ") {
        return None;
    }
    let body = super::canonical(lower);
    let body = body.strip_suffix('.').unwrap_or(&body);
    let (please, body) = body
        .strip_prefix("please ")
        .map_or(("", body), |s| ("请", s));
    let stop = if lower.ends_with('.') { "。" } else { "" };
    if let Some(time) = body
        .strip_prefix("set an alarm for ")
        .or_else(|| body.strip_prefix("set the alarm for "))
    {
        return Some(format!("{please}把闹钟设为{}{stop}", hour(time)?));
    }
    let (party, time) = body
        .strip_prefix("book a table for ")
        .or_else(|| body.strip_prefix("reserve a table for "))?
        .split_once(" at ")?;
    Some(format!(
        "{please}预订{}的{}人桌{stop}",
        hour(time)?,
        number(party)?
    ))
}

// In "the shop closes before the museum" the omitted verb is "closes".
// Restrict this to two venues. An event or an explicit second verb can
// instead identify a different reference point (e.g. before a train leaves).
pub(super) fn compare_hours(text: &str) -> Option<String> {
    static HOURS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(the [a-zé -]{2,38}) (opens|closes) ",
            r"((?:an?|one|two|three|four|[0-9]{1,3}) (?:minutes?|hours?)) (before|after) ",
            r"(the (?:[a-z-]+ )?(?:cafe|café|library|bar|shop|museum|station|store|gate|restaurant|",
            r"kitchen|pool|park|office|hotel|center|centre|mall|market|entrance|desk|bank|bakery|gallery|garden|exhibit))([.!]?)$"
        )).unwrap()
    });
    let c = HOURS.captures(text)?;
    let comparison = if c[4].eq_ignore_ascii_case("before") {
        "earlier"
    } else {
        "later"
    };
    Some(format!(
        "{} {} {} {comparison} than {} does{}",
        &c[1], &c[2], &c[3], &c[5], &c[6]
    ))
}

// Holding a seat for somebody or for a short time refers to a reservation.
// Don't replace "hold" elsewhere, e.g. "hold a seat in parliament".
pub(super) fn reserve_seat(text: &str) -> Option<String> {
    static SEAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\bhold ((?:a|the|this|these|your|our|my|their) seats? for ",
            r"(?:(?:another )?(?:an?|one|two|three|four|five|ten|fifteen|twenty|[0-9]{1,3}) ",
            r"(?:minutes?|hours?)|me|us|you|them|him|her))\b"
        ))
        .unwrap()
    });
    let span = SEAT.find(text)?;
    let mut input = text.to_owned();
    input.replace_range(span.start()..span.start() + 4, "reserve");
    Some(input)
}

fn ui_and_duration(s: &str, mut add: impl FnMut(&str, &str)) {
    let has = |words: &[&str]| words.iter().any(|w| word_at(s, w));
    if word_at(s, "form")
        && !has(&[
            "form of",
            "form a",
            "to form",
            "free form",
            "short form",
            "long form",
        ])
        && (has(&[
            "online form",
            "web form",
            "registration form",
            "submit the form",
        ]) || has(&["the form", "this form", "your form"])
            && has(&[
                "characters",
                "field",
                "fields",
                "submit",
                "click",
                "press enter",
                "required fields",
            ]))
    {
        add("form", "表单");
    }
    // Keep the verb in the hint. A bare noun can induce "set" even in a
    // request to clear a filter. Avoid lenses, air filters and photo effects.
    if s.contains("filter")
        && has(&[
            "files", "folders", "messages", "results", "rows", "list", "search", "inbox",
        ])
        && !has(&[
            "air", "oil", "water", "camera", "photo", "image", "lens", "coffee",
        ])
    {
        for (action, label) in [("clear", "清除"), ("apply", "应用"), ("remove", "移除")] {
            if !word_at(s, action) {
                continue;
            }
            for object in ["the filter", "the filters", "the search filter"] {
                let phrase = format!("{action} {object}");
                if word_at(s, &phrase) {
                    add(&phrase, &format!("{label}筛选条件"));
                }
            }
        }
    }
    if s.contains(" longer") && s.matches("longer").count() == 1 {
        // "Takes ten minutes longer" is a difference, not total duration.
        static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"\b(?:takes?|took|taking) (?:[0-9]+|an?|one|two|three|four|five|six|seven|eight|nine|ten|fifteen|twenty|thirty) ",
                r"(?:seconds?|minutes?|hours?|days?|weeks?) longer\b"
            )).unwrap()
        });
        if EXTRA.is_match(s) {
            add("longer", "多花");
        }
    }
    if s.contains("earlier ") && !has(&["earlier than", "train of thought", "bus driver"]) {
        add("earlier train", "早一点的火车");
        add("earlier bus", "早一点的公交车");
    }
    if s.starts_with("it took ") && s.contains(" tries to ") {
        add("tries", "尝试");
    }
    if s.contains("back online") && has(&["printer", "laptop", "computer", "device", "router"]) {
        add("back online", "重新联网");
    }
}

// Context hints go through the same boundary checks, length cap and user
// glossary precedence as every other translation term.
pub(super) fn hints(s: &str, mut add: impl FnMut(&str, &str)) {
    let has = |words: &[&str]| words.iter().any(|w| word_at(s, w));
    ui_and_duration(s, &mut add);
    if wish(s) {
        add("if only", "要是");
    }
    if s.contains("make it") {
        static ATTEND: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^(?:sorry, )?(?:i|we|he|she|they) (can['’]t|cannot) make it ",
                r"(?:tonight|tomorrow|on (?:mon|tues|wednes|thurs|fri|satur|sun)day)[.!]?$"
            ))
            .unwrap()
        });
        if let Some(m) = ATTEND.captures(s) {
            add(&format!("{} make it", &m[1]), "去不了");
        }
    }
    if (s.contains("hold the line") || s.contains("hold your ground"))
        && has(&["backup", "reinforcements", "troops", "falls back", "enemy"])
        && !has(&[
            "call", "data", "drive", "folder", "file", "system", "disk", "restore",
        ])
    {
        add("backup", "援军");
        add("hold the line", "守住防线");
        add("falls back", "撤退");
    } else if s.contains("hold the line")
        && has(&["transfer your call", "put you through", "connect you"])
    {
        add("hold the line", "请稍等");
        add("put you through", "为您转接");
    }
    if s.contains("tap") && has(&["tap", "double-tap"]) {
        if has(&["dodge", "block", "sprint", "attack", "jump"]) {
            add("roll", "翻滚");
            add("tap twice", "轻触两次");
            add("double-tap", "轻触两次");
            add("dodge", "闪避");
        } else if has(&["leak", "leaking", "drip", "drips", "dripping", "faucet"])
            && has(&["sink", "bathroom", "kitchen", "water"])
        {
            add("tap", "水龙头");
        }
    }
    if s.contains("on hold") && has(&["put the call on hold", "put my call on hold"]) {
        add("on hold", "暂时挂起");
    }
    if s.contains("rain check") {
        if has(&["sold out", "sold-out", "out of stock"])
            && has(&["store", "purchase", "shop", "coupon", "item"])
        {
            add("rain check", "缺货补购凭证");
        } else if has(&["ticket", "tickets"]) && has(&["cancelled", "canceled", "postponed"]) {
            add("rain check", "改期凭证");
        }
    }
    if s.contains("bill") {
        if has(&["get the bill passed", "get a bill passed"])
            || (has(&["senate", "parliament", "legislature", "congress"])
                && has(&[
                    "pass",
                    "passed",
                    "reject",
                    "rejected",
                    "debate",
                    "veto",
                    "introduce",
                ]))
        {
            add("bill", "法案");
        } else {
            // Only an unqualified service request. "Get the bill passed",
            // "get the bill reduced" and "get the bill split" are different.
            static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(
                r"^(?:could|can|may) (?:i|we) (?:please )?get the bill(?:,? (?:please|when you(?:'re|’re| are) free|when you have a (?:moment|minute)))?\?$"
            ).unwrap()
            });
            if REQUEST.is_match(s.trim()) {
                add("get the bill", "把账单拿来");
            }
        }
    }
    if s.contains("pick ")
        && has(&[
            "on your way",
            "at the station",
            "at the airport",
            "from the airport",
            "from school",
            "from the station",
            "by car",
            "from work",
        ])
        && !has(&["lift", "fell", "off the ground", "cheer", "mood", "feel"])
    {
        for (pronoun, passenger) in [
            ("me", "我"),
            ("us", "我们"),
            ("him", "他"),
            ("her", "她"),
            ("them", "他们"),
        ] {
            let phrase = format!("pick {pronoun} up");
            if s.contains(&phrase) {
                add(&phrase, &format!("接{passenger}"));
            }
        }
    }
    // A state lasting through an interval is not a deadline for closing.
    if s.contains("closed until ")
        && has(&[
            "is closed until",
            "are closed until",
            "will be closed until",
        ])
        && !has(&["not", "never", "only", "further notice"])
    {
        add("closed until", "关闭至");
    }
    if s.contains("counter") {
        if has(&[
            "reset the counter",
            "increment the counter",
            "the number on the counter",
            "counter value",
            "counter reading",
        ]) {
            add("counter", "计数器");
        } else if word_at(s, "on the counter")
            && has(&[
                "left", "put", "place", "placed", "kept", "bowl", "sink", "keys",
            ])
            && !has(&[
                "payment", "cashier", "service", "sales", "ticket", "checkout",
            ])
        {
            add("counter", "台面");
        }
    }
    if s.contains("trial")
        && has(&[
            "trial expires",
            "trial has expired",
            "trial will expire",
            "free trial",
            "trial ends",
        ])
        && has(&[
            "your",
            "free",
            "subscription",
            "plan",
            "upgrade",
            "software",
            "charge you",
            "payment",
            "billing",
            "fee",
        ])
        && !has(&["court", "judge", "legal", "jury", "clinical", "drug"])
    {
        add("free trial", "免费试用");
        add("trial", "试用期");
    }
    if s.contains("up to ") {
        static CAPACITY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\b(supports?|holds?|stores?|accepts?|accommodates?|lasts?|can (?:add|select|connect|upload|download|send|borrow|save)) up to (?:[0-9]|one\b|two\b|three\b|four\b|five\b|six\b|seven\b|eight\b|nine\b|ten\b)"
        ).unwrap()
        });
        if let Some(c) = CAPACITY.captures(s) {
            add(
                "up to",
                if matches!(&c[1], "last" | "lasts") {
                    "最长"
                } else {
                    "最多"
                },
            );
        }
    }
    if s.contains("line")
        && has(&["line is busy", "line was busy", "line's busy"])
        && has(&[
            "call",
            "called",
            "calling",
            "dial",
            "dialed",
            "phone",
            "hang up",
            "call back",
            "try again",
        ])
    {
        add("line", "电话");
        add("busy", "占线");
    }
    if has(&["left-click", "right-click", "double-click", "middle-click"]) {
        add("left-click", "用鼠标左键单击");
        add("right-click", "右键点击");
        add("double-click", "双击");
        add("middle-click", "用鼠标中键单击");
    }
    if s.contains("closed through ") && !has(&["not", "never", "only"]) {
        static WEEK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"\bclosed through (monday|tuesday|wednesday|thursday|friday|saturday|sunday)\b",
            )
            .unwrap()
        });
        if let Some(c) = WEEK.captures(s) {
            if let Some(day) = weekday(&c[1]) {
                add(&c[0], &format!("关闭至{day}（含当天）"));
            }
        }
    }
    if s.contains("under ") || s.contains("over ") {
        static AGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\b(?:(?:children|passengers|students|people|applicants|guests|members)(?: must be)?|you must be) ((under|over) ([1-9][0-9]?))\b"
        ).unwrap()
        });
        for c in AGE.captures_iter(s) {
            let tail = &s[c.get(0).unwrap().end()..];
            if tail.is_empty()
                || tail.starts_with([',', '.', '!', '?'])
                    && !tail.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                || tail.starts_with(" years old")
                || tail.starts_with(" years of age")
                || [
                    " can ",
                    " may ",
                    " get ",
                    " travel ",
                    " enter ",
                    " ride ",
                    " must ",
                    " are ",
                    " qualify ",
                    " to apply",
                    " to enter",
                    " to register",
                ]
                .iter()
                .any(|k| tail.starts_with(k))
            {
                let sense = if &c[2] == "under" { "未满" } else { "超过" };
                if c[0].starts_with("you must be ") {
                    add(&c[0], &format!("您的年龄必须{sense}{}岁", &c[3]));
                } else {
                    add(&c[1], &format!("{sense}{}岁", &c[3]));
                }
            }
        }
    }
    if s.contains(" by ")
        && has(&[
            "price",
            "prices",
            "cost",
            "costs",
            "fee",
            "fees",
            "rate",
            "rates",
            "sales",
            "temperature",
            "speed",
            "amount",
        ])
    {
        static CHANGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b((dropped|fell|decreased|declined|rose|increased|grew) by) [$€£¥]?[0-9]")
                .unwrap()
        });
        for c in CHANGE.captures_iter(s) {
            add(
                &c[1],
                if matches!(&c[2], "rose" | "increased" | "grew") {
                    "增加了"
                } else {
                    "下降了"
                },
            );
        }
    }
    if has(&["late returns"])
        && has(&[
            "charge", "fee", "fees", "library", "books", "rental", "rentals",
        ])
        && !has(&[
            "tax",
            "taxes",
            "income",
            "filing",
            "refund",
            "returns policy",
        ])
    {
        add("late returns", "逾期归还");
    }
    if s.contains("pinned")
        && has(&["channel", "chat", "conversation", "thread"])
        && has(&[
            "message",
            "post",
            "note",
            "comment",
            "announcement",
            "reply",
        ])
    {
        add("pinned", "置顶");
        add("channel", "频道");
    }
    if has(&["mouse button", "mouse buttons"]) {
        add("left mouse button", "鼠标左键");
        add("right mouse button", "鼠标右键");
        add("middle mouse button", "鼠标中键");
    }
    if s.contains("until further notice") && !s.contains("closed until further notice") {
        add("until further notice", "直至另行通知");
    }
    if has(&["no later than", "no earlier than"]) {
        add("no later than", "最迟");
        add("no earlier than", "最早");
    }
    if s.contains("corner")
        && has(&[
            "page", "screen", "display", "image", "photo", "picture", "drawing", "painting",
            "window", "canvas",
        ])
        && !has(&["left", "right", "hand"])
    {
        add("upper corner", "上角");
        add("lower corner", "下角");
    }
    if s.contains("out of paper") && has(&["printer", "copier", "printing", "photocopier"]) {
        add("out of paper", "缺纸");
    }
    if s.contains("cannot be undone") && has(&["action", "operation", "deletion", "change"]) {
        add("action", "操作");
        add("cannot be undone", "无法撤销");
    }
    if word_at(s, "until you leave the boat") && has(&["ticket", "tickets"]) {
        add("ticket", "船票");
        add("tickets", "船票");
        add("leave the boat", "下船");
    }
    if s.contains("travel for free") && has(&["children", "passengers", "seniors"]) {
        add("travel for free", "免费出行");
    }
    // An event has a scheduled instant. Instructions such as "finish in
    // 15 minutes" or "respond within 15 minutes" can describe a duration.
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\b(?:expires?|starts?|begins?|resumes?|unlocks?|restarts?|will (?:expire|resume|start|begin|restart|close|unlock|shut down|stop working)) (in (\d+) (seconds?|minutes?|hours?|days?|weeks?))\b"
    ).unwrap()
    });
    if s.contains(" in ") {
        for cap in EVENT.captures_iter(s) {
            if let Some(unit) = super::time_unit(&cap[3]) {
                add(&cap[1], &format!("{}{unit}后", &cap[2]));
            }
        }
    }
    if has(&["bcc", "cc", "recipients", "recipient", "mailbox"]) {
        for (k, v) in [
            ("bcc line", "密送栏"),
            ("cc line", "抄送栏"),
            ("bcc", "密送"),
            ("cc", "抄送"),
            ("recipients", "收件人"),
        ] {
            add(k, v)
        }
    }
    if has(&[
        "reply",
        "email",
        "e-mail",
        "mail",
        "message",
        "thread",
        "recipients",
    ]) && has(&["copy me on", "copy us on", "copy me in", "copy us in"])
    {
        add("copy me", "抄送给我");
        add("copy us", "抄送给我们");
    }
    if has(&["declined", "declines", "decline"]) {
        // A payment can be refused. A decline in sales is a decrease.
        static DECLINE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:(?:declined|declines|decline) (?:your |my |our |the |this )?(?:payment|transaction|card)s?|(?:payment|transaction|card) (?:was |has been |is )declined)\b").unwrap()
        });
        if DECLINE.is_match(s) {
            for v in ["declined", "declines", "decline"] {
                add(v, "拒绝");
            }
        }
    }
    if has(&["return", "returns", "shipping", "refund"]) {
        add("return shipping fee", "退货运费");
        add("return shipping", "退货运费");
        add("return label", "退货标签");
        add("return window", "退货期限");
        add("refund", "退款");
    }
    if has(&[
        "refund",
        "refunds",
        "return",
        "returns",
        "returnable",
        "packaging",
        "product",
        "package",
    ]) && has(&[
        "seal is intact",
        "seal remains intact",
        "seal is broken",
        "broken seal",
        "original seal",
        "safety seal",
    ]) && !has(&[
        "approval",
        "official",
        "certificate",
        "document",
        "signature",
        "contract",
        "rubber",
        "gasket",
    ]) {
        add("seal", "封条");
    }
    if s.contains("backup") {
        static BACKUP_TASK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\bbackup (?:is |has |had |was |will be )?(?:in progress|completed?|finished|started|failed|running|paused|scheduled|restored|saved|cancelled|canceled)\b"
        ).unwrap()
        });
        if BACKUP_TASK.is_match(s)
            || has(&[
                "backup of",
                "backup files",
                "backup settings",
                "backup folder",
                "backup drive",
                "backup schedule",
                "backup history",
            ])
        {
            add("backup", "备份");
        }
    }
    if has(&["fare", "fares", "luggage", "checked bag", "checked bags"]) {
        add("fare", "票价");
        add("checked bag", "托运行李");
        add("checked bags", "托运行李");
        add("carry-on", "随身行李");
    }
    add("change trains", "换乘");
    if has(&[
        "before leaving",
        "before you leave",
        "before you get off",
        "when leaving",
        "before exiting",
    ]) {
        add("collect your luggage", "带好自己的行李");
        add("collect your bags", "带好自己的行李");
    }
    if has(&["flight", "flights", "airport", "airline", "plane"])
        && !has(&["fire", "security gate", "entrance", "exit"])
    {
        static GATE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\bgate ([a-z]?[0-9]{1,3}[a-z]?)\b").unwrap());
        for m in GATE.captures_iter(s) {
            add(&m[0], &format!("{}号登机口", m[1].to_ascii_uppercase()));
        }
    }
    if has(&["church", "parish", "chapel", "worship"]) {
        add("evening service", "晚间礼拜");
        add("morning service", "早间礼拜");
    }
    if has(&["light breakfast"]) {
        add("light breakfast", "简便早餐");
    }
    if has(&["station waiting room"]) {
        add("station waiting room", "候车室");
    }
    if has(&["transit ticket", "transit tickets"]) {
        add("transit ticket", "车票");
        add("transit tickets", "车票");
    }
    if has(&["platform", "platforms"])
        && !has(&[
            "software",
            "developer",
            "digital",
            "computing",
            "network",
            "social media",
            "online",
        ])
    {
        if has(&["departure board", "departures board"]) {
            add("departure board", "发车信息屏");
            add("departures board", "发车信息屏");
            add("platform changes", "站台变更");
        }
        if has(&["bridge", "underpass", "footbridge", "tunnel", "stairs"])
            && has(&["opposite platform", "other platform"])
        {
            add("opposite platform", "对面站台");
            add("other platform", "另一侧站台");
        }
        if has(&["station platform"]) {
            add("station platform", "站台");
        }
    }
    let transit = has(&[
        "train", "trains", "railway", "railroad", "rail", "metro", "subway", "tram",
    ]) || has(&["bus", "shuttle", "coach"])
        && has(&[
            "stops", "departs", "leaves", "arrives", "station", "board", "boarding",
        ]);
    if transit
        && !has(&[
            "online",
            "digital",
            "development",
            "software",
            "website",
            "social media",
            "space shuttle",
        ])
    {
        static NUMBERED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\bplatform ([0-9]{1,3})\b").unwrap());
        for m in NUMBERED.captures_iter(s) {
            if !s[m.get(0).unwrap().end()..]
                .strip_prefix('.')
                .is_some_and(|t| t.starts_with(|c: char| c.is_ascii_digit()))
            {
                add(&m[0], &format!("{}号站台", &m[1]));
            }
        }
        add("platform", "站台");
    }
    if s.contains("board") && !has(&["on board", "board of", "board game"]) {
        static BOARD: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\b(?:board|boarding|boarded) (?:the |a |this |your |our |their )?(train|tram|bus|ferry|ship|boat)\b"
        ).unwrap()
        });
        for m in BOARD.captures_iter(s) {
            let verb = match &m[1] {
                "train" => "登上列车",
                "tram" => "登上电车",
                "bus" => "上车",
                "ferry" => "登上渡轮",
                _ => "登船",
            };
            add(&m[0], verb);
        }
    }
    if has(&[
        "video",
        "tv",
        "playback",
        "player",
        "stream",
        "streaming",
        "podcast",
        "audio",
        "episode",
        "movie",
    ]) {
        add("live stream", "直播");
        add("seeking", "拖动进度条");
        if has(&[
            "where you left off",
            "watching",
            "playback",
            "episode",
            "video",
        ]) {
            add("resume where you left off", "从上次的位置继续播放");
            add("resume", "继续播放");
            add("where you left off", "上次播放的位置");
        }
    }
    add("opening credits", "片头字幕");
    add("end credits", "片尾字幕");
    if has(&[
        "match",
        "game",
        "enabled",
        "disabled",
        "squad",
        "teammates",
        "players",
    ]) {
        add("friendly fire", "友军伤害");
    }
    if has(&["hold", "release", "press"]) {
        // Only actions on controls. A version release, "on hold" and
        // "hold the key to ..." do not describe key presses.
        static KEY_ACTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"\b(hold|release|press) (?:down )?(?:the |your )?(?:",
                r"ctrl|alt|shift|spacebar|escape|enter|backspace|",
                r"\[(?:[a-z]|ctrl|alt|shift|space|tab|enter|esc|f\d{1,2})\] to|",
                r"(?:(?:left|right|middle|side|mouse|power|volume|home|reset|start|jump|pairing|play|stop|back|record|fire|action|shutter|control|menu|select|lock|unlock|[a-z]) ){0,2}(?:button|trigger)|",
                r"(?:power|function|arrow|volume|jump|space|return|option|command|control|tab|delete|[a-z]|f\d{1,2}) key)\b"
            )).unwrap()
        });
        for c in KEY_ACTION.captures_iter(s) {
            add(
                &c[1],
                match &c[1] {
                    "hold" => "按住",
                    "release" => "松开",
                    _ => "按",
                },
            );
            add("jump button", "跳跃键");
            add("glide", "滑翔");
        }
    }
    if has(&[
        "critical hit",
        "critical hits",
        "critical damage",
        "damage dealt",
        "damage taken",
    ]) && has(&[
        "skill",
        "mana",
        "hp",
        "attack",
        "charge",
        "charges",
        "armor",
        "armour",
        "enemies",
        "enemy",
        "cooldown",
        "shield",
        "weapon",
        "weapons",
        "combat",
        "abilities",
        "spell",
        "stacks",
    ]) {
        add("critical hit chance", "暴击率");
        add("critical hit damage", "暴击伤害");
        add("critical damage", "暴击伤害");
        add("critical hit", "暴击");
        add("critical hits", "暴击");
        add("damage dealt", "造成的伤害");
        add("damage taken", "受到的伤害");
    }
    if has(&[
        "device", "devices", "account", "accounts", "browser", "browsers",
    ]) {
        add("sign you out", "退出登录");
        add("log you out", "退出登录");
    }
    if has(&["shift", "ctrl", "alt", "click", "drag"]) {
        add("add to the selection", "追加选择");
        add("add to selection", "追加选择");
    }
    if has(&[
        "quest",
        "quests",
        "guild",
        "raid",
        "dungeon",
        "players",
        "mana",
        "boss fight",
        "multiplayer",
    ]) {
        add("party leader", "队长");
        add("party members", "队员");
        add("quest", "任务");
        add("guild", "公会");
    }
    if has(&[
        "tutorial",
        "checkpoint",
        "game",
        "level",
        "quest",
        "saved game",
    ]) {
        add("lose progress", "丢失进度");
        add("without losing", "不会失去");
    }
    if has(&[
        "commit",
        "committed",
        "branch",
        "repository",
        "git",
        "staged changes",
        "untracked files",
    ]) {
        add("staged changes", "暂存的更改");
        add("unstaged changes", "未暂存的更改");
        add("committed", "提交");
        add("merge conflict", "合并冲突");
        add("staging area", "暂存区");
        add("untracked files", "未跟踪的文件");
        if has(&["push", "pushed"]) && has(&["commit", "repository", "git"]) {
            add("pushed", "已推送");
            add("push", "推送");
        }
        if has(&["branch", "branches"])
            && has(&[
                "file",
                "files",
                "commit",
                "git",
                "repository",
                "merge",
                "changes",
                "code",
            ])
        {
            add("check out", "检出");
            add("branch", "分支");
        }
    }
    if has(&["pairing", "indicator", "button", "led", "light"]) {
        add("pairing button", "配对键");
        for (name, cn) in [
            ("blue", "蓝"),
            ("green", "绿"),
            ("red", "红"),
            ("yellow", "黄"),
            ("white", "白"),
        ] {
            add(&format!("flashes {name}"), &format!("{cn}灯闪烁"));
        }
        add("flashes", "闪烁");
        add("blinks", "闪烁");
        add("flashing", "闪烁");
    }
    if has(&[
        "fully charged",
        "charging",
        "pairing",
        "bluetooth",
        "battery",
        "charge the speaker",
    ]) && !has(&["guest speaker", "fee", "conference", "keynote"])
    {
        add("speaker", "音箱");
        if has(&["turns green", "turns red", "flashes", "blinks"]) {
            add("light", "指示灯");
        }
    }
    if has(&["lid", "cap", "knob", "handle", "cover"])
        && has(&["into place", "locks", "secure", "tighten"])
    {
        add("twist", "转动");
        add("clicks into place", "咔哒一声卡紧");
    }
    if has(&["fits", "fit", "compatible with"]) && has(&["model", "models", "sizes"]) {
        add("models", "型号");
        add("model", "型号");
        if has(&["cover fits", "cover is compatible with"]) {
            add("cover", "保护套");
        }
    }
    add("carrying case", "便携包");
    add("monthly payment", "每月付款额");
    add("both devices", "两台设备");
    if has(&["storage", "disk", "download", "files", "drive"]) {
        add("free up", "释放");
    }
    if has(&["shift", "shifts", "roster"]) && !has(&["key", "ctrl", "press", "hold", "release"]) {
        add("afternoon shift", "下午班");
        add("morning shift", "早班");
        add("night shift", "夜班");
        add("shift planner", "排班工具");
    }
    if !has(&[
        "robot",
        "robotic",
        "vacuum",
        "spacecraft",
        "satellite",
        "charging",
        "charger",
    ]) {
        add("docking station", "扩展坞");
    }
    if has(&["ruler", "rulers"]) && has(&["drag", "guides", "snap"]) {
        add("ruler", "标尺");
        add("guide", "参考线");
        add("guides", "参考线");
        add("drag", "拖动");
    }
    if has(&[
        "pixels",
        "pixel",
        "rasterize",
        "active layer",
        "text layer",
        "layer mask",
        "canvas",
        "feather the selection",
    ]) {
        add("layer mask", "图层蒙版");
        add("active layer", "当前图层");
        add("text layer", "文字图层");
        add("rasterize", "栅格化");
        add("selection", "选区");
        if has(&[
            "feather the",
            "feather this",
            "feather selection",
            "feather radius",
        ]) {
            add("feather", "羽化");
        }
        add("pixels", "像素");
    }
    if has(&[
        "clamp",
        "clamped",
        "linear guide",
        "feed rate",
        "machine bed",
    ]) {
        add("carriage", "滑架");
        add("clamp", "夹具");
        if has(&["clamp"]) {
            add("engaged", "夹紧");
        }
    }
    if has(&["spool", "reel"]) && has(&["cable", "wire", "cord"]) {
        add("wind", "缠绕");
        if has(&["wind", "wrap"]) {
            add("around the spool", "在线轴上");
        }
        add("spool", "线轴");
    }
    if has(&["footnotes", "footnote", "occurrences", "find and replace"]) {
        add("footnotes", "脚注");
        add("footnote", "脚注");
        if has(&["replace", "find"]) {
            add("occurrences", "匹配项");
        }
    }
    if has(&[
        "do not",
        "don't",
        "don’t",
        "needn't",
        "no need",
        "don't have to",
    ]) {
        add("wait up for", "熬夜等");
        for neg in ["don't", "don’t", "do not"] {
            add(&format!("{neg} start without me"), "别先开始");
        }
    }
    if has(&["didn't", "didn’t", "did not", "couldn't", "could not"]) {
        add("catch your name", "听清你的名字");
    }
    add("mind went blank", "脑子一片空白");
    if has(&["plot", "ending", "storyline"]) {
        add("predictable", "容易猜到");
    }
    if has(&["sync", "cloud", "synced"]) {
        add("cloud copy", "云端副本");
        add("won't delete", "不会删除");
        add("will not delete", "不会删除");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn familiar_expressions_keep_their_objects_and_leave_literal_readings_alone() {
        for (s, expected) in [
            (
                "That repair cost her an arm and a leg.",
                "That repair cost her a fortune.",
            ),
            (
                "We wouldn't miss the show for the world!",
                "We would never miss the show under any circumstances!",
            ),
            (
                "Can we take a rain check on dinner?",
                "Can we postpone dinner until another day?",
            ),
            (
                "It slipped my mind that I owed him $17.",
                "I forgot I owed him $17.",
            ),
            (
                "Does that tune ring a bell?",
                "Does that tune sound familiar?",
            ),
        ] {
            assert_eq!(
                super::clarify_expression(s).as_deref(),
                Some(expected),
                "{s}"
            );
        }
        for s in [
            "He lost an arm and a leg.",
            "Please ring a bell.",
            "Do not miss this for the world!",
            "We crossed the bridge when we got there.",
            "They gave me a rain check on the toaster.",
            "We can take a rain check on the discount.",
            "She said \"it slipped my mind that I owed him $17.\"",
            "The name rings a bell.\nI have heard it before.",
        ] {
            assert!(super::clarify_expression(s).is_none(), "{s}");
        }
        for (s, k, v) in [
            (
                "Hold the line until reinforcements arrive.",
                "hold the line",
                "守住防线",
            ),
            (
                "Hold the line while I transfer your call.",
                "hold the line",
                "请稍等",
            ),
            (
                "The store offered a rain check on the sold-out item.",
                "rain check",
                "缺货补购凭证",
            ),
        ] {
            assert!(terms(s, "").contains(&(k.into(), v.into())));
            assert_eq!(terms(s, &format!("{k}=自定义"))[0].1, "自定义");
        }
    }
    #[test]
    fn a_wish_is_distinct_from_a_restriction_and_a_reply_needs_the_whole_line() {
        for (s, t) in [
            ("If only we had known!", "要是我们早知道就好了！"),
            ("If only I could go back.", "要是我能回去就好了。"),
        ] {
            assert!(acceptable(s, t, &terms(s, "")), "{s}");
        }
        for s in [
            "If only one ticket is available, call me.",
            "Only the owner can delete this account.",
            "If only we had the key, the others could not enter.",
        ] {
            assert!(!acceptable(s, "要是有票就好了。", &[]), "{s}");
        }
        for s in [
            "i'll pass the ball.",
            "let's play it by ear on the piano.",
            "i'll sleep on it tonight.",
            "it slipped my mind that she was away.",
        ] {
            assert_eq!(super::short_message(s), None);
        }
        assert_eq!(
            super::short_message("i’ll pass, thanks!").as_deref(),
            Some("我就算了，谢谢！")
        );
        assert_eq!(
            terms("I can't make it work tonight.", "")
                .iter()
                .find(|(_, v)| v == "去不了"),
            None
        );
        assert_eq!(
            terms("I can't make it tomorrow.", "make it=到场")[0].1,
            "到场"
        );
    }
    #[test]
    fn a_time_qualifier_does_not_reverse_the_permission_or_the_outcome() {
        for (s, target) in [
            (
                "bookings made after 6 pm cannot be changed until tomorrow.",
                "下午6点之后提交的预订要到明天才能更改。",
            ),
            (
                "appointments made before 11:30 am can't be canceled until noon",
                "上午11:30之前提交的预约要到中午才能取消",
            ),
            ("buy two, get one free.", "买二送一。"),
            ("buy 3 get 2 free!", "买3送2！"),
            ("we barely made it!", "我们好不容易才做到了！"),
            ("they barely made it on time.", "他们好不容易才赶上了。"),
        ] {
            assert_eq!(super::short_message(s).as_deref(), Some(target));
        }
        for s in [
            "reservations made by phone cannot be canceled until tomorrow.",
            "appointments made after 3 pm cannot be changed until friday unless you call.",
            "bookings made after 20 pm cannot be canceled until tomorrow.",
            "we almost made it.",
            "she barely made it through surgery.",
            "buy two get one free with a coupon",
            "buy one get 50% off",
        ] {
            assert!(super::short_message(s).is_none(), "{s}");
        }
    }

    #[test]
    fn critical_hit_needs_a_combat_context() {
        for (s, expect) in [
            ("a critical hit restores two charges.", true),
            ("the film was a critical hit.", false),
            ("that was the critical hit of the baseball game.", false),
        ] {
            let mut hit = false;
            super::hints(s, |k, v| hit |= k == "critical hit" && v == "暴击");
            assert_eq!(hit, expect, "{s}");
        }
    }

    #[test]
    fn late_arrival_misses_the_service_but_a_near_miss_is_different() {
        for (s, expected) in [
            (
                "we missed the last bus by 3 minutes.",
                "我们晚了3分钟，没赶上末班公交车。",
            ),
            (
                "she was an hour too late to board the ferry!",
                "她晚了一小时，没赶上渡轮！",
            ),
            (
                "they were two seconds too late to catch the tram",
                "他们晚了两秒，没赶上有轨电车",
            ),
        ] {
            assert_eq!(super::missed_departure(s).as_deref(), Some(expected));
        }
        for s in [
            "we almost missed the bus by a minute.",
            "i was not too late to catch the train.",
            "we were two minutes late but caught the bus.",
            "i missed the train by a minute yesterday.",
            "you missed the flight by design.",
            "she was a minute too late to make the connection.",
        ] {
            assert_eq!(super::missed_departure(s), None, "{s}");
        }
    }
    #[test]
    fn ticket_validity_starts_only_after_the_negated_boundary() {
        assert_eq!(
            super::valid_from("your pass won't be valid until sunday.").as_deref(),
            Some("你的通行证要到周日才生效。")
        );
        assert_eq!(
            super::valid_from("this coupon is not valid until tomorrow").as_deref(),
            Some("这张优惠券要到明天才生效")
        );
        for s in [
            "this pass is valid until sunday.",
            "the pass is not valid until monday at noon.",
            "the pass is not valid until friday unless activated.",
            "your card isn't valid until further notice.",
            "your card is not valid until friday?",
        ] {
            assert!(super::valid_from(s).is_none());
        }
    }
    use crate::translate::{acceptable, terms};

    #[test]
    fn separate_requests_for_the_bill_from_approval_or_payment() {
        let s = "May I get the bill when you have a moment?";
        assert!(terms(s, "").contains(&("get the bill".into(), "把账单拿来".into())));
        assert!(!terms(s, "bill=账目").iter().any(|(_, v)| v == "把账单拿来"));
        let law = "Can we get the bill passed this year?";
        assert!(terms(law, "").contains(&("bill".into(), "法案".into())));
        for t in [
            law,
            "Could we get the bill paid?",
            "Can I get the bill split?",
            "Could we get the bill for last month?",
        ] {
            assert!(!terms(t, "").iter().any(|(_, v)| v == "把账单拿来"));
        }
    }
    #[test]
    fn a_pickup_needs_a_travel_context() {
        assert!(terms("Could they pick us up from school?", "")
            .contains(&("pick us up".into(), "接我们".into())));
        for t in [
            "A song can pick me up.",
            "Pick me up off the ground at the airport.",
            "Pick up the bags at the station.",
        ] {
            assert!(!terms(t, "").iter().any(|(_, v)| v == "接我"));
        }
    }
    #[test]
    fn timed_reservations_preserve_duration_and_unrelated_holds() {
        assert_eq!(
            super::reserve_seat("Please hold this seat for another 20 minutes."),
            Some("Please reserve this seat for another 20 minutes.".into())
        );
        assert_eq!(
            super::reserve_seat("Could you hold a seat for us?"),
            Some("Could you reserve a seat for us?".into())
        );
        for t in [
            "Hold a seat in the council.",
            "Hold your seat belt for me.",
            "The venue can hold 50 seats.",
            "Hold my seat for years.",
        ] {
            assert_eq!(super::reserve_seat(t), None);
        }
    }

    #[test]
    fn hints_preserve_filter_actions_and_time_differences() {
        for (s, term, zh) in [
            (
                "Please clear the filters to see all results.",
                "clear the filters",
                "清除筛选条件",
            ),
            (
                "Apply the filter to this list.",
                "apply the filter",
                "应用筛选条件",
            ),
            ("This form has two required fields.", "form", "表单"),
            ("The job took five seconds longer.", "longer", "多花"),
            (
                "I can take an earlier bus.",
                "earlier bus",
                "早一点的公交车",
            ),
            (
                "It took him three tries to unlock the door.",
                "tries",
                "尝试",
            ),
            ("Get your laptop back online.", "back online", "重新联网"),
        ] {
            assert!(terms(s, "").contains(&(term.into(), zh.into())), "{s}");
            assert!(!terms(s, &format!("{term}=用户指定"))
                .iter()
                .any(|(_, v)| v == zh));
        }
        for s in [
            "Take the longer path.",
            "It no longer takes ten minutes.",
            "This form of payment is not supported.",
            "Click to form a group.",
            "Remove the filter from the camera lens to take photos.",
            "This book tries to explain how to get back online.",
        ] {
            let mut got = vec![];
            super::ui_and_duration(&s.to_lowercase(), |k, v| {
                got.push((k.to_owned(), v.to_owned()))
            });
            assert!(got.is_empty(), "{s}: {got:?}");
        }
    }

    #[test]
    fn limits_and_polysemous_words_are_constrained_by_context() {
        for (s, k, v) in [
            ("The box holds up to 32 cards.", "up to", "最多"),
            ("The battery lasts up to 4 hours.", "up to", "最长"),
            ("Call again if the line is busy.", "busy", "占线"),
            (
                "We won't charge you when the trial ends.",
                "trial",
                "试用期",
            ),
            (
                "Check out the branch to edit the code.",
                "check out",
                "检出",
            ),
            (
                "All services are suspended until further notice.",
                "until further notice",
                "直至另行通知",
            ),
            (
                "The gallery is closed through Friday.",
                "closed through friday",
                "关闭至周五（含当天）",
            ),
            ("Children under 8 travel free.", "under 8", "未满8岁"),
            (
                "You must be over 21 to enter.",
                "you must be over 21",
                "您的年龄必须超过21岁",
            ),
            (
                "There is a fee for late returns.",
                "late returns",
                "逾期归还",
            ),
            ("The price fell by 7%.", "fell by", "下降了"),
            ("Customers can board the bus here.", "board the bus", "上车"),
            (
                "Your train leaves from platform 12.",
                "platform 12",
                "12号站台",
            ),
            ("The shuttle stops at platform 3.", "platform 3", "3号站台"),
            ("The train is at the next platform.", "platform", "站台"),
            ("A refund requires the original seal.", "seal", "封条"),
            ("The backup has failed.", "backup", "备份"),
        ] {
            assert!(terms(s, "").contains(&(k.into(), v.into())), "{s}");
            let refs = terms(s, &format!("{k}=自选"));
            assert!(refs.contains(&(k.into(), "自选".into())));
            assert_eq!(refs.iter().filter(|(term, _)| term == k).count(), 1);
        }
        for (s, v) in [
            ("Walk up to 3 meters from the sign.", "最多"),
            ("The price went up to 8 dollars.", "最多"),
            ("Check out the branch near the river.", "检出"),
            ("The line was busy at the checkout.", "占线"),
            (
                "The court will charge you a fee when the trial ends.",
                "试用期",
            ),
            ("The phone is up to date.", "最多"),
            ("You must be under 35 kg to ride.", "您的年龄必须未满35岁"),
            ("Children under 12.5 kg must be accompanied.", "未满12岁"),
            ("The tax office charges a fee for late returns.", "逾期归还"),
            ("The file is under 25 MB.", "未满25岁"),
            (
                "The bank is not closed through Friday.",
                "关闭至周五（含当天）",
            ),
            ("There are shops on board the ship.", "登船"),
            ("A digital platform can train the model.", "站台"),
            ("The space shuttle leaves the launch platform.", "站台"),
            (
                "They will return the certificate with its original seal.",
                "封条",
            ),
            ("The backup generator is running.", "备份"),
        ] {
            assert!(!terms(s, "").iter().any(|(_, value)| value == v), "{s}");
        }
    }
    #[test]
    fn cancellation_cutoffs_do_not_apply_to_booking_windows_or_exceptions() {
        assert_eq!(
            super::booking_deadline("reservations can be changed up to 48 hours before arrival.")
                .as_deref(),
            Some("最迟可在抵达前48小时更改预订。")
        );
        assert_eq!(
            super::booking_deadline(
                "you may cancel your appointment up to two days before the appointment"
            )
            .as_deref(),
            Some("最迟可在预约时间前两天取消预约")
        );
        for text in [
            "you cannot cancel your booking up to 3 days in advance.",
            "you can book up to 3 days in advance.",
            "you can change your booking up to 5 times.",
            "you may cancel the booking up to two days before arrival for a fee.",
            "you can cancel your flight up to an hour before check-in.",
        ] {
            assert_eq!(super::booking_deadline(text), None);
        }
    }
    #[test]
    fn valid_negative_paraphrases_keep_both_conditions() {
        let s = "You cannot enter unless you have a ticket.";
        assert!(acceptable(s, "如果没有票，就无法进入。", &[]));
        assert!(!acceptable(s, "如果没有票，就可以进入。", &[]));
        assert!(!acceptable(s, "如果有票，就无法进入。", &[]));
        assert!(acceptable(
            "I don't think it was an accident.",
            "我认为这并非意外。",
            &[]
        ));
        assert!(!acceptable(
            "I don't think it was an accident.",
            "我认为这是意外。",
            &[]
        ));
    }
    #[test]
    fn venue_hours_keep_the_same_event_on_both_sides() {
        assert_eq!(
            super::compare_hours("The pool opens 30 minutes before the gym entrance.").as_deref(),
            Some("The pool opens 30 minutes earlier than the gym entrance does.")
        );
        assert_eq!(
            super::compare_hours("The store closes an hour after the mall.").as_deref(),
            Some("The store closes an hour later than the mall does.")
        );
        for s in [
            "The cafe closes an hour before the train departs.",
            "The shop closes an hour before the museum opens.",
            "The station opens an hour before the concert.",
            "Does the gate open an hour before the park?",
        ] {
            assert_eq!(super::compare_hours(s), None);
        }
    }
    #[test]
    fn hours_locations_and_subscriptions_respect_scope_and_user_terms() {
        for (s, k, v) in [
            (
                "The gallery is closed until Sunday.",
                "closed until",
                "关闭至",
            ),
            ("I put the bowl on the counter.", "counter", "台面"),
            ("Reset the counter now.", "counter", "计数器"),
            ("Your trial expires next month.", "trial", "试用期"),
            (
                "Keep the tickets until you leave the boat.",
                "tickets",
                "船票",
            ),
        ] {
            assert!(terms(s, "").contains(&(k.into(), v.into())), "{s}");
            let custom = terms(s, &format!("{k}=我的译法"));
            assert_eq!(custom[0].1, "我的译法");
            assert!(!custom.iter().any(|(_, value)| value == v));
        }
        for (s, v) in [
            ("The center is not closed until Monday.", "关闭至"),
            ("Leave the room closed until noon.", "关闭至"),
            ("The judge says your trial ends today.", "试用期"),
            ("I left the ticket on the counter.", "台面"),
            ("Pay at the counter.", "计数器"),
        ] {
            assert!(!terms(s, "").iter().any(|(_, value)| value == v), "{s}");
        }
    }

    #[test]
    fn reservation_times_stay_with_the_table() {
        for (s, t) in [
            (
                "please book a table for three at seven.",
                "请预订七点的三人桌。",
            ),
            ("reserve a table for 2 at 7:30 pm.", "预订下午7:30的2人桌。"),
            ("set the alarm for 12:30 am.", "把闹钟设为凌晨0:30。"),
        ] {
            assert_eq!(super::scheduled_request(s).as_deref(), Some(t));
        }
        for s in [
            "i booked a table for four at seven.",
            "book a table for three at six or later.",
            "book a table for 4 at 26.",
            "set an alarm for tomorrow morning.",
        ] {
            assert_eq!(super::scheduled_request(s), None);
        }
    }
    #[test]
    fn single_controls_and_countdowns_require_the_whole_label() {
        let c = crate::config::Config::default();
        for (s, t) in [
            ("DISMISS", "关闭"),
            ("Dismiss all", "全部关闭"),
            ("2 hours left", "还剩 2 小时"),
            ("3 files left", "还剩 3 个文件"),
            ("1 WEEK remaining", "还剩 1 周"),
        ] {
            assert_eq!(super::super::known(s, &c).as_deref(), Some(t));
        }
        for s in [
            "They dismiss the charge.",
            "2 minutes left to vote",
            "3 files left in the folder",
            "60 m left",
            "17 seconds remaining.",
        ] {
            assert_eq!(super::super::known(s, &c), None, "{s}");
        }
        assert!(super::super::countdown("3 files left").is_none());
    }
    #[test]
    fn scheduled_events_are_distinct_from_time_windows() {
        for (s, good, bad) in [
            (
                "Your access expires in 30 days.",
                "你的访问权限将在30天后到期。",
                "你的访问权限将在30天内到期。",
            ),
            (
                "Playback will resume in 20 seconds.",
                "将在20秒后继续播放。",
                "将在20秒内继续播放。",
            ),
        ] {
            let refs = terms(s, "");
            assert!(acceptable(s, good, &refs), "{refs:?}");
            assert!(!acceptable(s, bad, &refs));
        }
        for s in [
            "Finish the job in 5 minutes.",
            "Please respond within 7 days.",
            "You can read it in 3 hours.",
        ] {
            assert!(!terms(s, "").iter().any(|(_, v)| v.ends_with('后')));
        }
    }
    #[test]
    fn actions_on_controls_keep_their_direction() {
        for (action, expected, wrong) in [
            ("Press", "按下", "松开"),
            ("Hold", "按住", "按下"),
            ("Release", "松开", "按住"),
        ] {
            let s = format!("{action} the power button.");
            let refs = terms(&s, "");
            assert!(acceptable(&s, &format!("{expected}电源键。"), &refs));
            assert!(!acceptable(&s, &format!("{wrong}电源键。"), &refs));
        }
        for s in [
            "The next release adds a button.",
            "Hold a meeting.",
            "They hold the key to success.",
            "Put the call on hold.",
        ] {
            assert!(
                !terms(s, "")
                    .iter()
                    .any(|(_, v)| matches!(v.as_str(), "按住" | "松开" | "按")),
                "{s}"
            );
        }
    }
    #[test]
    fn english_domain_hints_are_bounded_and_user_terms_win() {
        for (s, k, v) in [
            ("Please copy me on the email.", "copy me", "抄送给我"),
            ("The transaction was declined.", "declined", "拒绝"),
            ("Twist the cap until it locks.", "twist", "转动"),
            ("The speaker is fully charged.", "speaker", "音箱"),
            ("Friendly fire is enabled.", "friendly fire", "友军伤害"),
            ("Turn off the night shift schedule.", "night shift", "夜班"),
            ("Hold Shift to select more.", "hold", "按住"),
            ("The party leader started a raid.", "party leader", "队长"),
            (
                "Playback does not support seeking.",
                "seeking",
                "拖动进度条",
            ),
            ("Feather this selection by 8 pixels.", "feather", "羽化"),
            (
                "A carriage is moving along the linear guide.",
                "carriage",
                "滑架",
            ),
            ("The CC line is hidden.", "cc line", "抄送栏"),
            ("The indicator blinks green.", "blinks", "闪烁"),
        ] {
            assert!(terms(s, "").contains(&(k.into(), v.into())), "{s}");
            assert_eq!(terms(s, &format!("{k}=指定译法"))[0].1, "指定译法");
        }
        for (s, v) in [
            ("The party leader won the election.", "队长"),
            ("We saw a decline in sales.", "拒绝"),
            ("The payment declined by 2%.", "拒绝"),
            ("Please copy me when I jump.", "抄送给我"),
            ("The speaker charged a fee.", "音箱"),
            ("The plot twist surprises everyone.", "转动"),
            ("Your book cover is ready.", "保护套"),
            ("Seeking a new job.", "拖动进度条"),
            ("The bird lost a feather.", "羽化"),
            ("The horse pulled the carriage.", "滑架"),
            ("The vacuum returned to its docking station.", "扩展坞"),
            ("Please send a resume to the TV station.", "继续播放"),
            ("Wind can damage a tree.", "缠绕"),
            ("The election guide arrived.", "参考线"),
        ] {
            assert!(!terms(s, "").iter().any(|(_, t)| t == v), "{s}");
        }
    }
}
