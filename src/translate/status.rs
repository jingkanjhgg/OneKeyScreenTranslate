//! Short, self-contained English status labels. In particular, preserve the
//! numerator and denominator of a changing count. A sorted number check
//! cannot detect their reversal in generated text.
use super::time_unit;
use regex::Regex;
use std::sync::LazyLock;
mod actions;
mod prompts;

fn quantity(s: &str) -> Option<&'static str> {
    Some(match s.strip_suffix('s').unwrap_or(s) {
        "file" => "个文件",
        "folder" => "个文件夹",
        "item" => "个项目",
        "photo" => "张照片",
        "image" => "张图片",
        "video" => "个视频",
        "document" => "份文档",
        "page" => "页",
        "message" => "条消息",
        "notification" => "条通知",
        "application" | "app" => "个应用",
        "email" => "封邮件",
        "tab" => "个标签页",
        "update" => "项更新",
        "result" => "条结果",
        "record" => "条记录",
        "row" => "行",
        "column" => "列",
        _ => return None,
    })
}

fn count(n: &str, total: Option<&str>) -> Option<String> {
    fn number(s: &str) -> Option<u32> {
        if s.contains(',') {
            let (leading, rest) = s.split_once(',')?;
            if !(1..=3).contains(&leading.len())
                || leading.starts_with('0')
                || rest.split(',').any(|g| g.len() != 3)
            {
                return None;
            }
            return number(&s.replace(',', ""));
        }
        (s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    }
    let used = number(n)?;
    if let Some(total) = total {
        (used <= number(total)?).then(|| format!("{n}/{total}"))
    } else {
        Some(n.into())
    }
}

fn items(s: &str) -> Option<String> {
    let mut words = s.split(' ');
    let n = words.next()?;
    let mut unit = words.next()?;
    if unit == "out" {
        unit = words.next()?;
        if unit != "of" {
            return None;
        }
    }
    let total = if unit == "of" {
        let all = words.next()?;
        unit = words.next()?;
        Some(all)
    } else {
        None
    };
    if let Some(total) = total {
        if unit == "selected" && words.next().is_none() {
            return Some(format!("已选择 {} 项", count(n, Some(total))?));
        }
    }
    let state = words.next()?;
    if words.next().is_some() {
        return None;
    }
    let n = count(n, total)?;
    if total.is_none() {
        if state == "ago" {
            return Some(format!("{n} {}前", time_unit(unit)?));
        }
        if matches!(unit, "new" | "unread") {
            let tag = if unit == "new" { "新" } else { "未读" };
            let noun = match state {
                "message" | "messages" => format!("条{tag}消息"),
                "email" | "emails" => format!("封{tag}邮件"),
                "notification" | "notifications" => format!("条{tag}通知"),
                _ => return None,
            };
            return Some(format!("{n} {noun}"));
        }
    }
    let noun = quantity(unit)?;
    let verb = match state {
        "remaining" | "left" if total.is_none() => "还剩",
        "selected" => "已选择",
        "copied" => "已复制",
        "moved" => "已移动",
        "deleted" => "已删除",
        "downloaded" => "已下载",
        "uploaded" => "已上传",
        "sent" => "已发送",
        "received" => "已接收",
        "processed" => "已处理",
        "completed" => "已完成",
        "synced" => "已同步",
        "restored" => "已还原",
        "installed" => "已安装",
        "imported" => "已导入",
        "exported" => "已导出",
        "extracted" => "已解压",
        "found" => "找到",
        "open" if matches!(unit, "tabs" | "tab") => "已打开",
        "available" if matches!(unit, "updates" | "update") => {
            return Some(format!("有 {n} 项可用更新"))
        }
        _ => return None,
    };
    Some(format!("{verb} {n} {noun}"))
}

fn transfer(s: &str) -> Option<String> {
    let (action, rest) = if let Some(t) = s.strip_prefix("backing up ") {
        ("backing up", t)
    } else {
        s.split_once(' ')?
    };
    if action == "found" {
        if let Some((items, action)) = rest.split_once(" to ") {
            let (n, unit) = items.split_once(' ')?;
            let action = match action {
                "sync" => "同步",
                "upload" => "上传",
                "download" => "下载",
                "copy" => "复制",
                "update" => "更新",
                "restore" => "还原",
                "back up" => "备份",
                "process" => "处理",
                _ => return None,
            };
            return Some(format!(
                "发现 {} {}需要{action}",
                count(n, None)?,
                quantity(unit)?
            ));
        }
    }
    if matches!(
        action,
        "copied"
            | "moved"
            | "deleted"
            | "downloaded"
            | "uploaded"
            | "processed"
            | "synced"
            | "selected"
            | "found"
            | "restored"
            | "imported"
            | "exported"
            | "extracted"
            | "installed"
    ) {
        return items(&format!("{rest} {action}"));
    }
    let verb = match action {
        "copying" => "复制",
        "moving" => "移动",
        "deleting" => "删除",
        "downloading" => "下载",
        "uploading" => "上传",
        "syncing" => "同步",
        "installing" => "安装",
        "processing" => "处理",
        "importing" => "导入",
        "exporting" => "导出",
        "extracting" => "解压",
        "compressing" => "压缩",
        "backing up" => "备份",
        "restoring" => "还原",
        "scanning" => "扫描",
        _ => return None,
    };
    if let Some(t) = actions::file_target(action, verb, rest) {
        return Some(t);
    }
    // "Copying file 3 of 8" describes the current ordinal. It does not
    // assert that three transfers have already completed.
    if let Some((unit, pair)) = rest.split_once(' ') {
        if let Some(noun) = quantity(unit).filter(|_| !unit.ends_with('s')) {
            let (n, total) = pair.split_once(" of ")?;
            let pair = count(n, Some(total))?;
            if n.bytes().all(|c| c == b'0') {
                return None;
            }
            return Some(format!("正在{verb}第 {pair} {noun}"));
        }
    }
    let (n, unit) = rest.rsplit_once(' ').unwrap_or(("", rest));
    let noun = quantity(unit)?;
    if !n.is_empty() {
        let value = if let Some((n, total)) = n.split_once(" of ") {
            count(n, Some(total))?
        } else {
            count(n, None)?
        };
        return Some(format!("正在{verb} {value} {noun}"));
    }
    // A lone singular noun can be the name of a different control.
    if !unit.ends_with('s') {
        return None;
    }
    let name = noun
        .strip_prefix(['个', '张', '份', '条', '封', '项'])
        .unwrap_or(noun);
    Some(format!("正在{verb}{name}"))
}

fn timer(s: &str) -> Option<String> {
    let (label, unit) = s.rsplit_once(' ')?;
    let ago = unit == "ago";
    let (label, unit) = if ago {
        label.rsplit_once(' ')?
    } else {
        (label, unit)
    };
    let (label, n) = label.rsplit_once(' ')?;
    let duration = format!("{} {}", count(n, None)?, time_unit(unit)?);
    Some(match (label, ago) {
        ("last updated" | "updated", true) => format!("{duration}前更新"),
        ("last saved" | "saved", true) => format!("{duration}前保存"),
        ("last synced" | "synced", true) => format!("{duration}前同步"),
        ("last backup:", true) => format!("上次备份：{duration}前"),
        ("retry in" | "try again in", false) => format!("{duration}后重试"),
        ("reconnecting in", false) => format!("{duration}后重新连接"),
        ("restarting in", false) => format!("{duration}后重启"),
        ("time remaining:", false) => format!("剩余时间：{duration}"),
        ("estimated time remaining:", false) => format!("预计剩余时间：{duration}"),
        _ => return None,
    })
}

fn remaining(s: &str) -> Option<String> {
    let text = s
        .strip_suffix(" left")
        .or_else(|| s.strip_suffix(" remaining"))?;
    let mut parts = text.split(' ');
    let mut next = || {
        let n = parts.next()?;
        let n = if n == "and" { parts.next()? } else { n };
        let value = count(n, None)?;
        let unit = match parts.next()? {
            "min" | "mins" => "分钟",
            "sec" | "secs" => "秒",
            "hr" | "hrs" => "小时",
            word => time_unit(word)?,
        };
        Some((value, unit))
    };
    let (a, first) = next()?;
    let (b, second) = next()?;
    if parts.next().is_some()
        || !matches!(
            (first, second),
            ("天", "小时") | ("小时", "分钟") | ("分钟", "秒")
        )
    {
        return None;
    }
    Some(format!("还剩 {a} {first} {b} {second}"))
}

fn data_size(text: &str) -> Option<String> {
    // Preserve casing. MB and Mb, or storage capacity and transfer rate,
    // must not silently become interchangeable.
    static SPACE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^([0-9]+(?:\.[0-9]+)? ?[KMGT]i?B) (?i:(free|available|used)|(free |available )?of ([0-9]+(?:\.[0-9]+)? ?(?-i:[KMGT]i?B))( used)?)$"
    ).unwrap()
    });
    if let Some(c) = SPACE.captures(text) {
        return Some(if let Some(total) = c.get(4) {
            let state = match (c.get(3), c.get(5)) {
                (Some(_), None) => "可用",
                (None, Some(_)) => "已用",
                _ => return None,
            };
            format!("{state} {}，共 {}", &c[1], total.as_str())
        } else if c[2].eq_ignore_ascii_case("used") {
            format!("已用空间：{}", &c[1])
        } else {
            format!("可用空间：{}", &c[1])
        });
    }
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?i:(storage used|available space|free space|download speed|upload speed|transfer speed)): *([0-9]+(?:\.[0-9]+)? ?(?:[KMGT]i?B(?:/s)?|[kKMGT]bps))$"
    ).unwrap()
    });
    let c = FIELD.captures(text)?;
    let (field, requires_rate) = match c[1].to_ascii_lowercase().as_str() {
        "storage used" => ("已用空间", false),
        "available space" | "free space" => ("可用空间", false),
        "download speed" => ("下载速度", true),
        "upload speed" => ("上传速度", true),
        "transfer speed" => ("传输速度", true),
        _ => return None,
    };
    let rate = c[2].ends_with("/s") || c[2].ends_with("bps");
    (rate == requires_rate).then(|| format!("{field}：{}", &c[2]))
}

fn progress(s: &str) -> Option<String> {
    let number = s.strip_suffix('%')?;
    let (label, pct) = number.split_once(':')?;
    let label = match label {
        "battery" | "battery level" => "电池电量",
        "volume" => "音量",
        "brightness" => "亮度",
        "progress" => "进度",
        "zoom" => "缩放",
        _ => return None,
    };
    let pct = pct.trim();
    let (integer, decimals) = if let Some((a, b)) = pct.split_once('.') {
        if !(1..=2).contains(&b.len()) || !b.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        (a, b)
    } else {
        (pct, "")
    };
    if !integer.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = integer.parse::<u16>().ok()?;
    if label != "缩放" && (n > 100 || n == 100 && decimals.bytes().any(|c| c != b'0')) {
        return None;
    }
    Some(format!("{label}：{pct}%"))
}

fn range(s: &str) -> Option<String> {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:showing|displaying) ([0-9]{1,9})(?: ?[-–] ?| to )([0-9]{1,9}) of ([0-9]{1,9}) (results|items|rows|records)$"
    ).unwrap()
    });
    let c = RANGE.captures(s)?;
    let (a, b, t) = (
        c[1].parse::<u32>().ok()?,
        c[2].parse::<u32>().ok()?,
        c[3].parse::<u32>().ok()?,
    );
    let noun = quantity(&c[4])?;
    let classifier = noun.chars().next()?;
    (0 < a && a <= b && b <= t).then(|| {
        format!(
            "显示第 {}–{} {classifier}，共 {} {noun}",
            &c[1], &c[2], &c[3]
        )
    })
}

pub(super) fn label(text: &str, s: &str) -> Option<String> {
    if s.len() > 84 || text.contains(['\r', '\n']) {
        return None;
    }
    if let Some(answer) = prompts::prompt(text, s) {
        return Some(answer);
    }
    if s.ends_with('%') {
        return progress(s);
    }
    if s.contains(" of ") && (s.starts_with("showing ") || s.starts_with("displaying ")) {
        return range(s);
    }
    if (text.contains('B') || text.ends_with("bps")) && s.bytes().any(|b| b.is_ascii_digit()) {
        if let Some(t) = data_size(text.trim()) {
            return Some(t);
        }
    }
    let (base, tail) = if let Some(t) = s.strip_suffix("...").or_else(|| s.strip_suffix('…')) {
        (t, "…")
    } else if let Some(t) = s.strip_suffix('.') {
        (t, "。")
    } else {
        (s, "")
    };
    let finish = |mut text: String| {
        text.push_str(tail);
        text
    };
    if let Some(remaining) = base.strip_prefix("connection lost. ") {
        if remaining.starts_with("reconnecting in ") {
            return timer(remaining).map(|t| finish(format!("连接已断开。{t}")));
        }
    }
    if base.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return items(base).or_else(|| remaining(base)).map(finish);
    }
    if base.ends_with(" ago") || base.contains(" in ") || base.contains("remaining:") {
        if let Some(t) = timer(base) {
            return Some(finish(t));
        }
    }
    let (base, percent) =
        if let Some(action) = base.strip_suffix("%)").and_then(|v| v.rsplit_once(" (")) {
            if action.1.len() > 3
                || !action.1.bytes().all(|v| v.is_ascii_digit())
                || action.1.parse::<u8>().ok()? > 100
            {
                return None;
            }
            (action.0, &base[action.0.len()..])
        } else {
            (base, "")
        };
    if let Some(t) = transfer(base).or_else(|| actions::control(base)) {
        return Some(format!("{t}{percent}{tail}"));
    }
    if !percent.is_empty() {
        return None;
    }
    let value = match base {
        "update available" => "有可用更新",
        "connection lost" => "连接已断开",
        "waiting for connection" => "正在等待连接",
        "no files selected" => "未选择文件",
        "no items selected" => "未选择项目",
        "no items found" => "未找到项目",
        "no results found" => "未找到结果",
        "please wait" => "请稍候",
        "saving changes" => "正在保存更改",
        "last saved just now" | "saved just now" => "刚刚保存",
        "last updated just now" | "updated just now" => "刚刚更新",
        "last synced just now" | "synced just now" => "刚刚同步",
        "checking for updates" => "正在检查更新",
        "connecting" => "正在连接",
        "reconnecting" => "正在重新连接",
        "loading" => "正在加载",
        "retrying" => "正在重试",
        "downloading" => "正在下载",
        "uploading" => "正在上传",
        "installing" => "正在安装",
        "syncing" => "正在同步",
        "processing" => "正在处理",
        _ => actions::desktop(base)?,
    };
    Some(format!("{value}{tail}"))
}

#[cfg(test)]
mod tests {
    use crate::{config::Config, translate::known};
    #[test]
    fn session_and_save_actions_preserve_the_consequence() {
        let mut cfg = Config::default();
        for (s, expected) in [
            ("Stay signed in?", "保持登录状态吗？"),
            (
                "Are you sure you want to exit without saving?",
                "确定要放弃保存并退出吗？",
            ),
            ("Discard changes and exit", "放弃更改并退出"),
            ("Unmute site", "取消此网站的静音"),
            (
                "Connection lost. Reconnecting in 14 seconds...",
                "连接已断开。14 秒后重新连接…",
            ),
        ] {
            assert_eq!(known(s, &cfg).as_deref(), Some(expected), "{s}");
        }
        for s in [
            "Connection lost. Reconnecting in 4 days and 5 hours.",
            "Don't stay signed in?",
            "Quit without saving the entire file?",
            "Unmute site settings",
        ] {
            assert!(super::label(s, &s.to_ascii_lowercase()).is_none(), "{s}");
        }
        cfg.glossary = "Save=存盘".into();
        assert_eq!(known("Save and quit", &cfg), None);
    }

    #[test]
    fn file_status_needs_complete_objects_destinations_and_actions() {
        let cfg = Config::default();
        for (s, t) in [
            (
                "Found 1,240 documents to upload.",
                "发现 1,240 份文档需要上传。",
            ),
            ("Found 0 photos to back up", "发现 0 张照片需要备份"),
            ("Scanning local files...", "正在扫描本地文件…"),
            (
                "Moving photos to the external drive",
                "正在将照片移动到外接驱动器",
            ),
            (
                "Copying documents to cloud storage (73%)",
                "正在将文档复制到云存储 (73%)",
            ),
            (
                "Reconnecting to the mail server…",
                "正在重新连接邮件服务器…",
            ),
            ("Connected to the remote server", "已连接到远程服务器"),
        ] {
            assert_eq!(known(s, &cfg).as_deref(), Some(t), "{s}");
        }
        for s in [
            "Found 1,00 files to sync",
            "Found 3 files to sync later",
            "Copying files to my drive",
            "Copying files from the external drive",
            "Moving photos to the cloud failed",
            "Connecting to the mail server failed.",
            "Not connected to the server",
            "Scanning local files can be slow.",
            "Moving folders to the network drive (144%)",
        ] {
            assert!(known(s, &cfg).is_none(), "{s}");
        }
    }

    #[test]
    fn operations_distinguish_direction_state_and_negation() {
        let mut cfg = Config::default();
        for (s, t) in [
            ("Resume file transfer", "继续文件传输"),
            ("Automatic updates are not enabled.", "自动更新未启用。"),
            ("Export cancelled", "导出已取消"),
            ("Import complete", "导入完成"),
            ("0 of 100 items restored", "已还原 0/100 个项目"),
            ("Backing up 5 of 16 files...", "正在备份 5/16 个文件…"),
            ("Update in progress", "正在更新"),
            ("Download failed.", "下载失败。"),
            ("2 unread notifications", "2 条未读通知"),
            ("View update history", "查看更新历史记录"),
            ("Last backup: 9 hours ago", "上次备份：9 小时前"),
            ("Backup complete (100%)", "备份完成 (100%)"),
        ] {
            assert_eq!(known(s, &cfg).as_deref(), Some(t), "{s}");
        }
        for s in [
            "Resume file transfer only on Wi-Fi",
            "Resume for a position",
            "Do not cancel the installation",
            "File transfer is disabled by policy.",
            "Import tax paid",
            "Files were not uploaded",
            "Unable to resume upload",
            "Restart is not required",
            "Project backup failed at 1:00",
            "Bank transfer complete",
        ] {
            assert!(known(s, &cfg).is_none(), "{s}");
        }
        cfg.glossary = "export=出口".into();
        assert_eq!(known("Export cancelled", &cfg), None);
    }
    #[test]
    fn status_preserves_fraction_order_units_and_direction() {
        let cfg = Config::default();
        for (s, t) in [
            ("4 of 36 FILES COPIED", "已复制 4/36 个文件"),
            ("0 of 9 items selected", "已选择 0/9 个项目"),
            ("3 files downloaded", "已下载 3 个文件"),
            ("3 updates available", "有 3 项可用更新"),
            ("1 unread email", "1 封未读邮件"),
            ("Last updated 37 minutes ago", "37 分钟前更新"),
            ("RECONNECTING IN 4 SECONDS", "4 秒后重新连接"),
            ("Estimated time remaining: 1 hour", "预计剩余时间：1 小时"),
            ("Copying 3 of 7 files...", "正在复制 3/7 个文件…"),
            ("Downloading files (84%)", "正在下载文件 (84%)"),
            ("Processing rows", "正在处理行"),
            ("6.3 GiB free", "可用空间：6.3 GiB"),
            ("123 MB of 1.5 GB used", "已用 123 MB，共 1.5 GB"),
            ("Transfer speed: 16.2 MiB/s", "传输速度：16.2 MiB/s"),
            ("Volume: 0%", "音量：0%"),
            (
                "Displaying 2–13 of 370 results",
                "显示第 2–13 条，共 370 条结果",
            ),
            ("Showing 10 to 20 of 85 rows", "显示第 10–20 行，共 85 行"),
            ("Copying file 5 of 68", "正在复制第 5/68 个文件"),
            ("8 out of 12 photos selected", "已选择 8/12 张照片"),
            ("3 of 12 selected", "已选择 3/12 项"),
            ("Downloaded 105 of 8,009 files", "已下载 105/8,009 个文件"),
            ("12 files left", "还剩 12 个文件"),
            ("30 GB free of 240 GB", "可用 30 GB，共 240 GB"),
            ("Download speed: 32 Mbps", "下载速度：32 Mbps"),
            ("3 min 47 seconds remaining", "还剩 3 分钟 47 秒"),
            ("1 day and 5 hours left", "还剩 1 天 5 小时"),
            ("Progress: 12.75%", "进度：12.75%"),
            ("Last saved just now", "刚刚保存"),
        ] {
            assert_eq!(known(s, &cfg).as_deref(), Some(t), "{s}");
        }
    }
    #[test]
    fn status_does_not_erase_context_negatives_or_names() {
        let mut cfg = Config::default();
        for s in [
            "12 of 4 files selected",
            "32 files not selected",
            "2 of -3 files moved",
            "1 file selected by the user",
            "Copying example.txt",
            "Uploading files failed",
            "Moving 2 of 5 items to the archive",
            "4 files remaining in Photos",
            "Retry in 5 minutes if this fails",
            "There are 2 new messages",
            "Installing updates (150%)",
            "3 Mb free",
            "Storage used: 2 GB/s",
            "Showing 7 to 2 of 14 records",
            "3 files\nremaining",
            "Battery: 130%",
            "30 MB free of 90 MB used",
            "3 GB of 8 GB",
            "Upload speed: 120 MiB",
            "3 of 8,04 items copied",
            "3,000 of 81 files moved",
            "3 of 7 selected tabs",
            "Copying file 0 of 43",
            "15 hours and 2 days left",
            "Progress: 145.00%",
            "Progress: 100.1%",
            "9 minutes and 1 second left to play",
            "4 files left on the desktop",
        ] {
            assert_eq!(known(s, &cfg), None, "{s}");
        }
        assert_eq!(known("145.00%", &cfg).as_deref(), Some("145.00%"));
        cfg.glossary = "file=自定义".into();
        assert_eq!(known("1 file selected", &cfg), None);
        cfg.glossary = "1 file selected=自定义".into();
        assert_eq!(known("1 file selected", &cfg).as_deref(), Some("自定义"));
        cfg.glossary.clear();
        cfg.mode = crate::config::Profile::Chat;
        assert_eq!(known("1 file selected", &cfg), None);
    }
}
