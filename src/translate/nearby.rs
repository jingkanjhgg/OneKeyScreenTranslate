//! A short control can have several unrelated meanings. Scope the decision
//! to this occurrence, never to a cached string like "Port" or "Checkout".
use regex::Regex;
use std::{collections::HashMap, sync::LazyLock};

type Markers = &'static [&'static str];
type Labels = &'static [(&'static str, &'static str)];
// These are complete neighbouring labels. A word in a sentence is not a
// cue. More than one applicable sense means we defer to normal translation.
const GROUPS: &[(Markers, Labels)] = &[
    (
        &[
            "inbox",
            "outbox",
            "incoming mail",
            "sent mail",
            "compose email",
            "reply all",
            "mark as unread",
        ],
        &[
            ("draft", "草稿"),
            ("drafts", "草稿箱"),
            ("sent", "已发送"),
            ("junk", "垃圾邮件"),
            ("spam", "垃圾邮件"),
            ("archive", "归档"),
            ("starred", "已加星标"),
            ("forward", "转发"),
            ("compose", "写邮件"),
            ("to", "收件人"),
            ("cc", "抄送"),
            ("bcc", "密送"),
            ("subject", "主题"),
            ("attachments", "附件"),
        ],
    ),
    (
        &[
            "source control",
            "pull requests",
            "git",
            "git changes",
            "git history",
            "staged changes",
            "commit changes",
            "git branches",
        ],
        &[
            ("branch", "分支"),
            ("branches", "分支"),
            ("checkout", "检出"),
            ("check out", "检出"),
            ("merge", "合并"),
            ("stage", "暂存"),
            ("unstage", "取消暂存"),
            ("commit", "提交"),
            ("commits", "提交记录"),
            ("fetch", "获取"),
            ("push", "推送"),
            ("pull", "拉取"),
            ("clone", "克隆"),
            ("tag", "标签"),
            ("stash", "贮藏"),
            ("diff", "差异"),
            ("remote", "远程仓库"),
        ],
    ),
    (
        &[
            "shopping cart",
            "your cart",
            "order total",
            "cart total",
            "shopping bag",
            "order summary",
            "your order",
        ],
        &[
            ("subtotal", "小计"),
            ("total", "合计"),
            ("shipping", "运费"),
            ("tax", "税费"),
            ("checkout", "结账"),
            ("discount", "优惠"),
            ("quantity", "数量"),
            ("apply coupon", "使用优惠券"),
        ],
    ),
    (
        &[
            "order history",
            "my orders",
            "order details",
            "track package",
            "track shipment",
            "refund status",
        ],
        &[
            ("return", "退货"),
            ("returns", "退货"),
            ("exchange", "换货"),
            ("refund", "退款"),
            ("shipped", "已发货"),
            ("delivered", "已送达"),
            ("in transit", "运输中"),
            ("order", "订单"),
            ("track package", "追踪包裹"),
            ("track shipment", "追踪货件"),
        ],
    ),
    (
        &[
            "card number",
            "cardholder name",
            "name on card",
            "credit card",
            "debit card",
        ],
        &[
            ("expires", "有效期至"),
            ("expiry", "有效期"),
            ("security code", "安全码"),
            ("billing address", "账单地址"),
        ],
    ),
    (
        &[
            "camera",
            "camera settings",
            "portrait mode",
            "shutter speed",
            "white balance",
            "aperture",
        ],
        &[
            ("flash", "闪光灯"),
            ("focus", "对焦"),
            ("exposure", "曝光"),
            ("portrait", "人像"),
            ("portrait mode", "人像模式"),
            ("landscape", "风景"),
            ("zoom", "变焦"),
            ("timer", "定时拍摄"),
        ],
    ),
    (
        &[
            "font size",
            "font family",
            "text formatting",
            "font style",
            "strikethrough",
            "underline",
        ],
        &[
            ("bold", "粗体"),
            ("italic", "斜体"),
            ("italics", "斜体"),
            ("underline", "下划线"),
            ("strike through", "删除线"),
            ("strikethrough", "删除线"),
            ("highlight", "突出显示"),
            ("alignment", "对齐方式"),
        ],
    ),
    (
        &[
            "spreadsheet",
            "worksheet",
            "workbook",
            "formula bar",
            "merge cells",
            "freeze panes",
            "column width",
        ],
        &[
            ("cell", "单元格"),
            ("cells", "单元格"),
            ("range", "区域"),
            ("row", "行"),
            ("column", "列"),
            ("sheet", "工作表"),
            ("formula", "公式"),
            ("filter", "筛选"),
            ("sort", "排序"),
            ("average", "平均值"),
        ],
    ),
    (
        &["prison block", "cell block", "prison yard", "inmate number"],
        &[("cell", "牢房"), ("block", "监区")],
    ),
    (
        &[
            "playlist",
            "music player",
            "now playing",
            "play queue",
            "album",
        ],
        &[
            ("track", "曲目"),
            ("repeat", "循环播放"),
            ("shuffle", "随机播放"),
            ("volume", "音量"),
            ("queue", "播放队列"),
            ("next", "下一首"),
            ("previous", "上一首"),
        ],
    ),
    (
        &[
            "calendar",
            "my calendar",
            "new event",
            "invite guests",
            "event details",
            "meeting time",
        ],
        &[
            ("appointment", "日程"),
            ("all day", "全天"),
            ("repeat", "重复"),
            ("event", "日程"),
            ("availability", "忙闲状态"),
            ("reminder", "提醒"),
            ("organizer", "组织者"),
        ],
    ),
    (
        &[
            "timeline",
            "video editor",
            "audio editor",
            "track mixer",
            "add track",
        ],
        &[
            ("track", "轨道"),
            ("video editor", "视频编辑器"),
            ("clip", "片段"),
            ("trim", "修剪"),
            ("split", "分割"),
            ("cut", "剪切"),
            ("transition", "转场"),
            ("speed", "速度"),
        ],
    ),
    (
        &[
            "audio settings",
            "sound settings",
            "microphone",
            "speakers",
            "headphones",
            "audio output",
        ],
        &[
            ("volume", "音量"),
            ("input volume", "输入音量"),
            ("output volume", "输出音量"),
            ("balance", "左右声道平衡"),
            ("mute", "静音"),
            ("gain", "增益"),
        ],
    ),
    (
        &[
            "account balance",
            "available funds",
            "bank account",
            "transaction history",
            "account statement",
        ],
        &[
            ("balance", "余额"),
            ("statement", "对账单"),
            ("deposit", "存款"),
            ("withdrawal", "取款"),
            ("transfer", "转账"),
            ("interest", "利息"),
            ("current account", "活期账户"),
        ],
    ),
    (
        &[
            "browser history",
            "browsing history",
            "open in new tab",
            "new private window",
            "address bar",
        ],
        &[
            ("back", "后退"),
            ("forward", "前进"),
            ("reload", "重新加载"),
            ("history", "历史记录"),
            ("bookmarks", "书签"),
        ],
    ),
    (
        &[
            "server address",
            "proxy settings",
            "ip address",
            "hostname",
            "protocol",
            "tcp",
            "udp",
            "connection settings",
        ],
        &[
            ("port", "端口"),
            ("host", "主机"),
            ("proxy", "代理"),
            ("address", "地址"),
            ("connection", "连接"),
        ],
    ),
    (
        &[
            "vessel",
            "cargo",
            "container ship",
            "port of arrival",
            "shipping route",
        ],
        &[
            ("port", "港口"),
            ("deck", "甲板"),
            ("terminal", "码头"),
            ("departure", "离港"),
        ],
    ),
    (
        &[
            "cpu",
            "cpu usage",
            "task manager",
            "processor",
            "memory usage",
            "system monitor",
        ],
        &[
            ("process", "进程"),
            ("processes", "进程"),
            ("thread", "线程"),
            ("threads", "线程"),
            ("memory", "内存"),
            ("disk", "磁盘"),
            ("priority", "优先级"),
            ("end task", "结束任务"),
        ],
    ),
    (
        &[
            "comments",
            "discussion",
            "forum",
            "post a reply",
            "view replies",
        ],
        &[
            ("thread", "讨论串"),
            ("post", "帖子"),
            ("replies", "回复"),
            ("pinned", "已置顶"),
        ],
    ),
    (
        &[
            "3d printer",
            "filament",
            "nozzle temperature",
            "build plate",
        ],
        &[
            ("bed temperature", "热床温度"),
            ("layer height", "层高"),
            ("infill", "填充"),
            ("supports", "支撑"),
        ],
    ),
    (
        &[
            "voltage",
            "battery status",
            "resistance",
            "amperage",
            "power supply",
        ],
        &[
            ("current", "电流"),
            ("power", "功率"),
            ("charge level", "电量"),
        ],
    ),
    (
        &[
            "text editor",
            "find and replace",
            "match case",
            "replace all",
            "whole word",
            "regular expression",
        ],
        &[
            ("save as", "另存为"),
            ("match case", "区分大小写"),
            ("find", "查找"),
            ("replace", "替换"),
            ("replace all", "全部替换"),
            ("select all", "全选"),
            ("whole word", "全字匹配"),
        ],
    ),
    (
        &[
            "train timetable",
            "train number",
            "train schedule",
            "railway station",
            "rail tickets",
            "train tickets",
        ],
        &[
            ("platform", "站台"),
            ("coach", "车厢"),
            ("carriage", "车厢"),
            ("departure", "出发"),
            ("boarding", "上车"),
            ("waiting room", "候车室"),
            ("arrival", "到达"),
        ],
    ),
    (
        &[
            "flight number",
            "airport departures",
            "boarding pass",
            "baggage claim",
            "check-in counter",
        ],
        &[
            ("gate", "登机口"),
            ("boarding", "登机"),
            ("terminal", "航站楼"),
            ("departure", "起飞"),
            ("arrival", "到达"),
        ],
    ),
    (
        &["passenger name", "ticket number", "available seats"],
        &[("waiting room", "旅客等候区")],
    ),
];

type Senses = HashMap<&'static str, Vec<(Markers, &'static str)>>;
static SENSES: LazyLock<Senses> = LazyLock::new(|| {
    let mut index = Senses::new();
    for &(markers, labels) in GROUPS {
        for &(term, zh) in labels {
            index.entry(term).or_default().push((markers, zh));
        }
    }
    index
});

pub(crate) enum Meaning {
    Label(String),
    Specific(String),
}

pub(crate) fn resolve<'a>(text: &str, near: impl Iterator<Item = &'a str>) -> Option<Meaning> {
    if !text.is_ascii() || text.len() > 240 {
        return None;
    }
    let word = text.trim().to_ascii_lowercase();
    if let Some(senses) = SENSES.get(word.as_str()) {
        let mut answer = None;
        for item in near {
            let item = item.trim().trim_end_matches(':');
            for &(markers, zh) in senses {
                if markers.iter().any(|k| item.eq_ignore_ascii_case(k)) {
                    if answer.is_some_and(|old| old != zh) {
                        if word == "waiting room" {
                            return Some(Meaning::Label("旅客等候区".into()));
                        }
                        return None;
                    }
                    answer = Some(zh);
                }
            }
        }
        return answer.map(|s| Meaning::Label(s.to_owned()));
    }
    if word.starts_with("boarding ")
        || word.contains("waiting room")
        || word.contains(" service ")
        || word.contains("ticket")
        || word.contains("platform")
    {
        return journey(text.trim(), &word, near);
    }
    None
}

#[derive(Copy, Clone, PartialEq)]
enum Transport {
    Train,
    Bus,
    Land,
    Air,
    Boat,
}

fn journey<'a>(text: &str, word: &str, near: impl Iterator<Item = &'a str>) -> Option<Meaning> {
    use Transport::*;
    static CUES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(train|trains|railway|railroad|subway|tram|bus|buses|flight|flights|airline|airport|",
            r"next station|opposite platform|platform changes|ferry|ferries|cruise|hospital|patient|church|clinic|worship|software|model|",
            r"network|computer|processor|training|webinar|medical|school|student)\b"
        ))
        .unwrap()
    });
    let mut mode = None;
    for s in near {
        for cap in CUES.find_iter(s) {
            let next = match cap.as_str().to_ascii_lowercase().as_str() {
                "train"
                    if !super::word_at(&s.to_ascii_lowercase(), "the train")
                        && ![
                            " ticket",
                            " station",
                            " times",
                            " timetable",
                            " schedule",
                            " service",
                            " platform",
                            " leaves",
                        ]
                        .iter()
                        .any(|p| {
                            s[cap.end()..]
                                .get(..p.len())
                                .is_some_and(|v| v.eq_ignore_ascii_case(p))
                        }) =>
                {
                    continue
                }
                "train" | "trains" | "railway" | "railroad" | "subway" | "tram" => Train,
                "bus" | "buses" => Bus,
                "platform changes" if !s.to_ascii_lowercase().contains("departure") => continue,
                "next station" | "opposite platform" | "platform changes" => Land,
                "airport"
                    if ["outside the ", "to the ", "from the ", "near the "]
                        .iter()
                        .any(|p| s[..cap.start()].to_ascii_lowercase().ends_with(p)) =>
                {
                    continue
                }
                "flight" | "flights" | "airline" | "airport" => Air,
                "ferry" | "ferries" | "cruise" => Boat,
                _ => return None,
            };
            mode = Some(match (mode, next) {
                (None, n) => n,
                (Some(m), n) if m == n => m,
                (Some(Train | Bus | Land), Train | Bus | Land) => Land,
                _ => return None,
            });
        }
    }
    let mode = mode?;
    // Only supply a missing qualifier. Do not reinterpret a named type
    // of ticket or platform, or let the augmented key leak to other rows.
    if word.contains("ticket") || word.contains("platform") {
        if CUES.is_match(word)
            || [
                "online",
                "support",
                "concert",
                "movie",
                "parking",
                "lottery",
                "theater",
                "theatre",
                "digital",
                "cloud",
                "social media",
                "operating system",
                "oil rig",
                "diving",
            ]
            .iter()
            .any(|v| super::word_at(word, v))
        {
            return None;
        }
        static TICKET: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\b(?:keep|show|retain|present|validate|collect|buy|book|reserve|purchase|check) (?:your|their|my|our|his|her|a|the) (tickets?)\b"
        ).unwrap()
        });
        static PLATFORM: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"\b(?:right|correct|wrong|other|departure|arrival|same|opposite) (platform)\b",
            )
            .unwrap()
        });
        let (at, kind) = if let Some(c) = TICKET.captures(word) {
            let kind = match mode {
                Train => "train",
                Bus => "bus",
                Land => "transit",
                Air => "airline",
                Boat => "ferry",
            };
            (c.get(1)?.start(), kind)
        } else if matches!(mode, Train | Bus | Land) {
            (PLATFORM.captures(word)?.get(1)?.start(), "station")
        } else {
            return None;
        };
        let mut request = text.to_owned();
        request.insert_str(at, &format!("{kind} "));
        return Some(Meaning::Specific(request));
    }
    if word.starts_with("boarding ") {
        static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^boarding (begins|starts|opens|ends|closes) (half an hour|an hour|one hour|[1-9][0-9]? (?:minutes?|hours?)) before departure(\.?)$"
        ).unwrap()
        });
        let c = NOTICE.captures(word)?;
        let duration = if let Some((n, unit)) = c[2]
            .split_once(' ')
            .filter(|(n, _)| n.as_bytes()[0].is_ascii_digit())
        {
            format!("{n}{}", super::time_unit(unit)?)
        } else if &c[2] == "half an hour" {
            "半小时".into()
        } else {
            "一小时".into()
        };
        let (start, board) = match mode {
            Train | Bus | Land => ("发车", "上车"),
            Air => ("起飞", "登机"),
            Boat => ("开船", "登船"),
        };
        let state = if matches!(&c[1], "ends" | "closes") {
            "停止"
        } else {
            "开始"
        };
        let end = if c[3].is_empty() { "" } else { "。" };
        return Some(Meaning::Label(format!(
            "{start}前{duration}{state}{board}{end}"
        )));
    }
    if matches!(mode, Train | Bus | Land)
        && (word.starts_with("the waiting room ") || word.starts_with("our waiting room "))
    {
        let mut request = text.to_owned();
        request.insert_str(4, "station ");
        return Some(Meaning::Specific(request));
    }
    static SERVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^the (?:next|last|first|evening|morning|afternoon|night|weekend) (service) (?:will run|will depart|departs|leaves|is delayed|is cancelled|is canceled)\b"
    ).unwrap()
    });
    let m = SERVICE.captures(word)?.get(1)?;
    let name = match mode {
        Train => "train",
        Bus => "bus",
        Land => "transit",
        Boat => "ferry",
        Air => "flight",
    };
    let mut request = text.to_owned();
    request.insert_str(m.start(), &format!("{name} "));
    Some(Meaning::Specific(request))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn value(line: &str, near: &[&str]) -> Option<String> {
        resolve(line, near.iter().copied()).map(|m| match m {
            Meaning::Label(t) | Meaning::Specific(t) => t,
        })
    }
    #[test]
    fn require_complete_label_cues_and_reject_conflicts() {
        for (word, cue, answer) in [
            ("Checkout", "Git", "检出"),
            ("Checkout", "SHOPPING CART", "结账"),
            ("Track", "Timeline", "轨道"),
            ("Track", "Playlist", "曲目"),
            ("Port", "Protocol", "端口"),
            ("Port", "Cargo", "港口"),
            ("Cell", "Spreadsheet", "单元格"),
            ("Cell", "Prison yard", "牢房"),
        ] {
            assert_eq!(value(word, &[cue]).as_deref(), Some(answer));
        }
        assert_eq!(value("Port", &["I have cargo for the warehouse."]), None);
        assert_eq!(value("Checkout", &["Git", "Shopping cart"]), None);
        assert_eq!(value("Push back", &["Git"]), None);
        assert_eq!(value("Flash", &[]), None);
    }
    #[test]
    fn nearby_ticket_and_platform_cues_respect_conflicting_contexts() {
        let t = "Please show your ticket.";
        assert_eq!(
            value(t, &["The train leaves soon."]).as_deref(),
            Some("Please show your train ticket.")
        );
        assert_eq!(
            value(t, &["Flight number"]).as_deref(),
            Some("Please show your airline ticket.")
        );
        assert_eq!(
            value(t, &["Last bus", "The train leaves."]).as_deref(),
            Some("Please show your transit ticket.")
        );
        assert_eq!(value(t, &["Check for software platform changes."]), None);
        assert_eq!(value(t, &["Ferry terminal", "Airport arrivals"]), None);
        assert_eq!(
            value("Find the correct platform.", &["Local buses"]).as_deref(),
            Some("Find the correct station platform.")
        );
        assert_eq!(
            value(
                "Choose the right platform for your software.",
                &["Local buses"]
            ),
            None
        );
        assert_eq!(value("Buy a concert ticket.", &["Train schedule"]), None);
        assert_eq!(
            value("Please show your ferry ticket.", &["Railway station"]),
            None
        );
    }
    #[test]
    fn boarding_adapts_to_travel_mode_but_not_to_a_mixed_list() {
        let line = "Boarding closes 12 minutes before departure.";
        assert_eq!(
            value(line, &["The train leaves soon."]).as_deref(),
            Some("发车前12分钟停止上车。")
        );
        assert_eq!(
            value(line, &["Your flight is delayed."]).as_deref(),
            Some("起飞前12分钟停止登机。")
        );
        assert_eq!(
            value(line, &["Ferry timetable"]).as_deref(),
            Some("开船前12分钟停止登船。")
        );
        assert_eq!(value(line, &["Flight number", "Train tickets"]), None);
        assert_eq!(value(line, &["I train for a race."]), None);
        assert_eq!(
            value("Boarding school starts in March.", &["Train timetable"]),
            None
        );
        assert_eq!(
            value(
                "The waiting room is closed.",
                &["The train is late.", "The patient arrived."]
            ),
            None
        );
        assert_eq!(
            value(
                "The evening service will run as scheduled.",
                &["The bus is delayed."]
            )
            .as_deref(),
            Some("The evening bus service will run as scheduled.")
        );
    }
}
