use super::word_at;
use regex::Regex;
use std::sync::LazyLock;

// A time attached to a table or alarm describes the reservation or alarm
// itself. Keep it next to that noun, not the act of setting or booking it.
pub(super) fn scheduled_request(lower: &str) -> Option<String> {
    fn number(s: &str) -> Option<&str> {
        const WORDS: [&str; 12] = [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
            "eleven", "twelve",
        ];
        const CN: [&str; 12] = [
            "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "十一", "十二",
        ];
        if s.len() <= 2
            && s.as_bytes().first() != Some(&b'0')
            && s.bytes().all(|v| v.is_ascii_digit())
            && !s.is_empty()
        {
            return Some(s);
        }
        WORDS.iter().position(|&v| v == s).map(|i| CN[i])
    }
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

// Context hints go through the same boundary checks, length cap and user
// glossary precedence as every other translation term.
pub(super) fn hints(s: &str, mut add: impl FnMut(&str, &str)) {
    let has = |words: &[&str]| words.iter().any(|w| word_at(s, w));
    // An event has a scheduled instant. Instructions such as "finish in
    // 15 minutes" or "respond within 15 minutes" can describe a duration.
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\b(?:expires?|starts?|begins?|resumes?|unlocks?|restarts?|will (?:expire|resume|start|begin|restart|close|unlock|shut down)) (in (\d+) (seconds?|minutes?|hours?|days?|weeks?))\b"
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
    if has(&["fare", "fares", "luggage", "checked bag", "checked bags"]) {
        add("fare", "票价");
        add("checked bag", "托运行李");
        add("checked bags", "托运行李");
        add("carry-on", "随身行李");
    }
    add("change trains", "换乘");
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
    ]) {
        add("staged changes", "暂存的更改");
        add("unstaged changes", "未暂存的更改");
        add("committed", "提交");
        add("merge conflict", "合并冲突");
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
    use crate::translate::{acceptable, terms};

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
            ("1 WEEK remaining", "还剩 1 周"),
        ] {
            assert_eq!(super::super::known(s, &c).as_deref(), Some(t));
        }
        for s in [
            "They dismiss the charge.",
            "2 minutes left to vote",
            "3 files left",
            "60 m left",
            "17 seconds remaining.",
        ] {
            assert_eq!(super::super::known(s, &c), None, "{s}");
        }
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
