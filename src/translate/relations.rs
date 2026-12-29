//! Narrow rules for comparisons where fluent output can reverse the meaning.
//! Apply only when no user-supplied replacement owns the affected phrase.
use super::word_at;
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn adjustment(s: &str) -> Option<String> {
    if !s.contains(" by ") || !s.contains("not to ") {
        return None;
    }
    static PERCENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(please )?(increase|raise|reduce|decrease|lower) (?:the )?",
            r"(volume|brightness|contrast|speed|price|font size|opacity|size|width|height) ",
            r"by ([0-9]+(?:\.[0-9]+)?%),? not to ([0-9]+(?:\.[0-9]+)?%)([.!]?)$"
        ))
        .unwrap()
    });
    let c = PERCENT.captures(s)?;
    let what = match &c[3] {
        "volume" => "音量",
        "brightness" => "亮度",
        "contrast" => "对比度",
        "speed" => "速度",
        "price" => "价格",
        "font size" => "字号",
        "opacity" => "不透明度",
        "size" => "大小",
        "width" => "宽度",
        "height" => "高度",
        _ => return None,
    };
    let up = matches!(&c[2], "increase" | "raise");
    let verb = match (what, up) {
        ("音量", true) => "调高",
        ("音量", false) => "调低",
        ("大小" | "字号" | "宽度" | "高度", true) => "增大",
        ("大小" | "字号" | "宽度" | "高度", false) => "减小",
        (_, true) => "提高",
        (_, false) => "降低",
    };
    let please = if c.get(1).is_some() { "请" } else { "" };
    let end = match &c[6] {
        "." => "。",
        "!" => "！",
        _ => "",
    };
    Some(format!(
        "{please}将{what}{verb}{}，不要直接调到{}{end}",
        &c[4], &c[5]
    ))
}

pub(super) fn clarify(source: &str) -> Option<String> {
    let lower = source.to_ascii_lowercase();
    // Carry the verb across an elliptical contrast. Otherwise the model
    // may infer “ate/drank” from the last noun and change what was paid for.
    if lower.contains(" paid for ") && lower.contains(" but only ") {
        static PAYMENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"(?i)^((?:i|we|they|he|she|you) paid for (?:both|all|the|two|three|[0-9]+) ",
            r"(?:[a-z-]+ ){0,2}(?:meals|drinks|tickets|rooms|seats|nights|orders|entries|rides|courses|dinners|coffees)),? ",
            r"but only ((?:one|two|three|a single|[0-9]+) (?:[a-z-]+ ){0,2}",
            r"(?:meals?|drinks?|tickets?|rooms?|seats?|nights?|orders?|entr(?:y|ies)|rides?|courses?|dinners?|coffees?))([.!]?)$"
        )).unwrap()
        });
        if let Some(c) = PAYMENT.captures(source) {
            return Some(format!("{}, but paid for only {}{}", &c[1], &c[2], &c[3]));
        }
    }
    if lower.contains("a single seat left") {
        static SEATS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)^there (isn['’]t|is not|wasn['’]t|was not) a single seat left((?: (?:on|in|for|at) [\p{L} '-]{1,42})?[.!]?)$"
        ).unwrap()
        });
        if let Some(c) = SEATS.captures(source) {
            let tense = if c[1].to_ascii_lowercase().starts_with("was") {
                "were"
            } else {
                "are"
            };
            return Some(format!("There {tense} no vacant seats left{}", &c[2]));
        }
    }
    // This idiom expresses surprise, not the order in which people appear.
    if lower.contains(" the last person ") {
        static SURPRISE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)^(he|she|you) (?:was|were) the last person (i|we) (?:had )?expected to (see|meet)( there| here| today| that day)?([.!]?)$"
        ).unwrap()
        });
        if let Some(c) = SURPRISE.captures(source) {
            let subject = if c[2].eq_ignore_ascii_case("i") {
                "I"
            } else {
                "We"
            };
            let object = match c[1].to_ascii_lowercase().as_str() {
                "he" => "him",
                "she" => "her",
                _ => "you",
            };
            let place = c.get(4).map_or("", |m| m.as_str());
            return Some(format!(
                "{subject} never expected to {} {object}{place}{}",
                &c[3], &c[5]
            ));
        }
    }
    if lower.contains("half as heavy as") {
        static WEIGHT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^((?:the|a|an|this|that|my|your|our|his|her|their) (?:[a-z-]+ ){0,6}",
                r"(?:box|bag|suitcase|package|parcel|crate|container|bottle|car|truck|bike|bicycle|",
                r"book|laptop|phone|model|battery|device|machine|motor|unit|camera|chair|table|",
                r"backpack|one)) (is|was) (only )?half as heavy as ",
                r"((?:the|a|an|this|that|my|your|our|his|her|their) (?:[a-z-]+ ){0,5}[a-z-]+)(\.?)$"
            )).unwrap()
        });
        if let Some(c) = WEIGHT.captures(source) {
            let verb = if c[2].eq_ignore_ascii_case("is") {
                "weighs"
            } else {
                "weighed"
            };
            let only = c.get(3).map_or("", |v| v.as_str());
            return Some(format!(
                "{} {verb} {only}half as much as {}{}",
                &c[1], &c[4], &c[5]
            ));
        }
    }
    if lower.contains("make it on ") {
        static APPOINTMENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^((?:i|we|he|she|they|you) (?:can(?:not|['’]t)|won['’]t be able to|will not be able to)) ",
                r"make it on ((?:mon|tues|wednes|thurs|fri|satur|sun)day)( after all)?(\.?)$"
            )).unwrap()
        });
        if let Some(c) = APPOINTMENT.captures(source) {
            let tail = c.get(3).map_or("", |m| m.as_str());
            return Some(format!("{} attend on {}{tail}{}", &c[1], &c[2], &c[4]));
        }
    }
    if lower.contains("room for both ") {
        static SPACE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^there (?:isn['’]t|is not) enough room for both ",
                r"((?:[a-z-]+ ){0,3}(?:suitcases|boxes|bags|chairs|tables|cars|bikes|bicycles|beds|desks|backpacks|sofas|trucks|packages))(\.?)$"
            )).unwrap()
        });
        if let Some(c) = SPACE.captures(source) {
            return Some(format!(
                "There is not enough space to fit both {} at the same time{}",
                &c[1], &c[2]
            ));
        }
    }
    None
}

pub(super) fn clarify_route(source: &str) -> Option<String> {
    let s = source.to_ascii_lowercase();
    if s.contains("ride for free with ") || s.contains("ride free with ") {
        static CHILD: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)^(children|kids) (under|below) ([1-9][0-9]?) (may|can) ride (?:for )?free with (an adult|a parent|a guardian)([.!]?)$"
        ).unwrap()
        });
        if let Some(c) = CHILD.captures(source) {
            return Some(format!(
                "When accompanied by {}, {} under {} {} ride for free{}",
                &c[5], &c[1], &c[3], &c[4], &c[6]
            ));
        }
    }
    if s.contains("passengers for ") && s.contains("change at ") {
        static TRANSFER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)^passengers for ([\p{L} '-]{1,50}) (should|must|can|need to) change at (.+)$",
            )
            .unwrap()
        });
        if let Some(c) = TRANSFER.captures(source) {
            return Some(format!(
                "Passengers traveling to {} {} transfer at {}",
                &c[1], &c[2], &c[3]
            ));
        }
    }
    if s.contains(" just past ") {
        static TURN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)^(please )?turn (left|right) just past ((?:the |a |an )?[\p{L} '-]{1,56})([.!]?)$"
        ).unwrap()
        });
        if let Some(c) = TURN.captures(source) {
            let please = if c.get(1).is_some() { "Please " } else { "" };
            return Some(format!(
                "{please}turn {} immediately after passing {}{}",
                &c[2], &c[3], &c[4]
            ));
        }
    }
    None
}

pub(super) fn hints(s: &str, mut add: impl FnMut(&str, &str)) {
    let has = |words: &[&str]| words.iter().any(|w| word_at(s, w));
    if has(&["call me back"])
        && !has(&[
            "call me back to",
            "call me back into",
            "call me back for",
            "call me back from",
        ])
    {
        add("call me back", "给我回电话");
    }
    if has(&["leave the light on for", "leave a light on for"]) {
        add("leave the light on", "留着灯");
        add("leave a light on", "留盏灯");
    }
    if has(&["tell", "tell them", "telling"]) && has(&["apart"]) && has(&["twins"]) {
        add("twins", "双胞胎");
    }
    if has(&["ticket", "entry", "admission", "seat", "fare", "pass"])
        && has(&["costs twice as much"])
    {
        add("costs twice as much", "价格翻倍");
    }
    if has(&["pass", "ticket", "card", "offer", "coupon", "subscription"])
        && has(&["valid", "validity"])
    {
        add("through the end of the month", "至本月底");
        add("through the end of the year", "至本年底");
    }
    if has(&[
        "sign out",
        "log out",
        "signed out",
        "logged out",
        "signing out",
        "logging out",
    ]) && has(&[
        "account", "accounts", "session", "app", "device", "website", "browser", "profile",
        "password", "server", "computer",
    ]) {
        for verb in [
            "sign out",
            "log out",
            "signed out",
            "logged out",
            "signing out",
            "logging out",
        ] {
            if word_at(s, verb) {
                add(verb, "退出登录");
            }
        }
    }
    if has(&[
        "file",
        "files",
        "versions",
        "backup",
        "document",
        "documents",
        "folder",
        "server",
        "cloud",
        "drive",
        "disk",
    ]) {
        add("local copy", "本地副本");
        add("local copies", "本地副本");
    }
    if s.contains("change at ")
        && has(&[
            "passenger",
            "passengers",
            "train",
            "subway",
            "bus",
            "metro",
            "railway",
        ])
        && has(&["stop", "station", "platform", "line"])
    {
        add("change", "换乘");
    }
    if has(&[
        "hotel",
        "hotels",
        "motel",
        "resort",
        "guest",
        "guests",
        "front desk",
        "room rate",
    ]) {
        add("late checkout", "延迟退房");
        add("late check-out", "延迟退房");
        add("early check-in", "提前入住");
        add("room rate", "房费");
    }
    if has(&["ride for free", "ride free"])
        && has(&[
            "adult",
            "adults",
            "fare",
            "ticket",
            "tickets",
            "passenger",
            "passengers",
            "bus",
            "train",
            "subway",
        ])
        && !has(&[
            "bike",
            "bikes",
            "horse",
            "pony",
            "bicycle",
            "carousel",
            "ride a",
            "horseback",
            "scooter",
        ])
    {
        add("ride for free", "免费乘车");
        add("ride free", "免费乘车");
    }
    if has(&["inventory is full", "inventory slots", "inventory space"])
        && has(&["drop", "loot", "item", "equip", "weapon", "potion"])
    {
        add("inventory", "背包");
    }
    if has(&[
        "app",
        "application",
        "browser",
        "computer",
        "screen",
        "program",
        "game",
    ]) && word_at(s, "froze")
        && !has(&["account", "payment", "funds", "assets", "credit"])
    {
        add("froze", "卡住");
    }
    if has(&["wind", "rain", "storm", "noise", "applause"]) {
        add("died down", "减弱");
    }
    if word_at(s, "charge")
        && !has(&[
            "phone bill",
            "phone bills",
            "account",
            "cost",
            "price",
            "fee",
            "payment",
            "tax",
        ])
    {
        static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"\bcharge (my|your|his|her|our|their|the) ",
            r"(phone|mobile phone|smartphone|camera|laptop|tablet|headphones|earbuds|device|watch)(?:[.!?,]|$| (?:while|when|before|after|with|in|at|on|overnight|using|until|for|and|or)\b)"
        )).unwrap()
        });
        for c in DEVICE.captures_iter(s) {
            let owner = match &c[1] {
                "my" => "我的",
                "your" => "你的",
                "his" => "他的",
                "her" => "她的",
                "our" => "我们的",
                "their" => "他们的",
                _ => "",
            };
            let device = match &c[2] {
                "phone" | "mobile phone" => "手机",
                "smartphone" => "智能手机",
                "camera" => "相机",
                "laptop" => "笔记本电脑",
                "tablet" => "平板电脑",
                "headphones" | "earbuds" => "耳机",
                "device" => "设备",
                "watch" => "手表",
                _ => continue,
            };
            add(
                &format!("charge {} {}", &c[1], &c[2]),
                &format!("给{owner}{device}充电"),
            );
        }
    }
    if s.contains("key to ") {
        static REAL_KEY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"\bkey to (?:the|my|your|our|a|his|her) (?:[a-z-]+ ){0,3}",
                r"(?:room|door|house|car|lock|locker|office|apartment|safe|garage|gate|cabinet) ",
                r"(?:is|was|lies|lay|hangs|hung|sits|sat) (?:on|by|in|inside|under|near|behind|at) "
            ))
            .unwrap()
        });
        if REAL_KEY.is_match(s) && !s.contains("keyboard") {
            add("key", "钥匙");
        }
    }
    if s.contains("skip to the ")
        && !s.contains("rail")
        && !s.contains("train")
        && !s.contains("lap ")
    {
        for (action, meaning) in [("next track", "下一首"), ("previous track", "上一首")] {
            if word_at(s, action)
                && ["tap", "press", "player", "music", "swipe", "click"]
                    .iter()
                    .any(|k| word_at(s, k))
            {
                add(action, meaning);
            }
        }
    }
    if word_at(s, "shuttle")
        && [
            "doors",
            "airport",
            "hotel",
            "passengers",
            "terminal",
            "station",
            "stop",
            "fare",
            "bus",
        ]
        .iter()
        .any(|k| word_at(s, k))
        && ![
            "launch",
            "orbiter",
            "space",
            "spacecraft",
            "orbit",
            "astronauts",
            "airlock",
            "train",
            "flight",
            "landing",
        ]
        .iter()
        .any(|k| word_at(s, k))
    {
        if word_at(s, "shuttle bus") {
            add("shuttle bus", "接驳车");
        } else {
            add("shuttle", "接驳车");
        }
    }
    if s.contains("at least ") && s.contains("years old") {
        static AGE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\bat least ([1-9][0-9]?) years old\b").unwrap());
        for c in AGE.captures_iter(s) {
            add(&c[0], &format!("年满{}岁", &c[1]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_user_terms_and_distinguish_actions() {
        use crate::translate::{acceptable, terms};
        let sentence = "You don't need to sign out to switch accounts.";
        let required = terms(sentence, "");
        assert!(required.contains(&("sign out".into(), "退出登录".into())));
        assert!(!acceptable(sentence, "您无需登录即可切换账户。", &required));
        assert!(terms(sentence, "sign out=登出").contains(&("sign out".into(), "登出".into())));
        for (s, phrase) in [
            ("The cashier will charge my phone bill.", "充电"),
            ("I will sign out a book from the library.", "退出登录"),
            (
                "The rider may ride a pony for free with an adult.",
                "免费乘车",
            ),
            ("Pay at the supermarket checkout.", "退房"),
            ("The bank froze the account.", "卡住"),
            ("The space shuttle is ready for launch.", "接驳车"),
            ("The price of the stock rose.", "库存"),
        ] {
            assert!(!terms(s, "").iter().any(|(_, v)| v.contains(phrase)), "{s}");
        }
        assert!(terms("I need to charge my tablet.", "")
            .iter()
            .any(|(_, v)| v.contains("充电")));
        assert!(clarify_route("Turn right just past the museum.")
            .unwrap()
            .contains("after passing"));
        assert!(clarify_route("The clock is just past noon.").is_none());
    }
    #[test]
    fn distinguishes_relative_change_from_absolute_setting() {
        assert_eq!(
            adjustment("increase the brightness by 25%, not to 75%.").as_deref(),
            Some("将亮度提高25%，不要直接调到75%。")
        );
        assert_eq!(
            adjustment("please reduce the price by 2.5%, not to 15%!").as_deref(),
            Some("请将价格降低2.5%，不要直接调到15%！")
        );
        for s in [
            "increase the speed to 12%.",
            "do not increase the volume by 5%, not to 2%.",
            "increase the price by 2%, not to 3% unless approved.",
        ] {
            assert_eq!(adjustment(s), None);
        }
    }
    #[test]
    fn half_the_weight_is_not_half_heavier() {
        assert_eq!(
            clarify("This camera is half as heavy as the previous one.").as_deref(),
            Some("This camera weighs half as much as the previous one.")
        );
        for s in [
            "This bag is not half as heavy as that one.",
            "This bag is half as heavy as the case, but just as large.",
            "A sound is half as heavy as the music.",
            "It is twice as heavy as the box.",
            "The box is half as heavy as the crate?",
        ] {
            assert!(clarify(s).is_none(), "{s}");
        }
    }
    #[test]
    fn meeting_and_space_have_literal_counterexamples() {
        assert!(clarify("We can't make it on Sunday.")
            .unwrap()
            .contains("attend"));
        assert!(clarify("You can't make it on Monday without extra sugar.").is_none());
        assert!(clarify("There isn't enough room for both bicycles.")
            .unwrap()
            .contains("both"));
        assert!(clarify("There's room for both bags.").is_none());
    }
}
