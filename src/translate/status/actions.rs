//! Parse complete software controls. For example, "resume" is a verb
//! before "download", but may refer to a CV in free text.

fn operation(s: &str) -> Option<&'static str> {
    Some(match s {
        "download" => "下载",
        "upload" => "上传",
        "update" => "更新",
        "installation" => "安装",
        "import" => "导入",
        "export" => "导出",
        "backup" => "备份",
        "restore" => "还原",
        "file transfer" => "文件传输",
        "sync" | "synchronization" => "同步",
        "file sync" | "file synchronization" => "文件同步",
        "cloud sync" | "cloud synchronization" => "云同步",
        "cloud backup" => "云备份",
        "system update" => "系统更新",
        "system backup" => "系统备份",
        "file backup" => "文件备份",
        "project backup" => "项目备份",
        "screen recording" => "屏幕录制",
        "recording" => "录制",
        _ => return None,
    })
}

fn setting(s: &str) -> Option<&'static str> {
    Some(match s {
        "system" => "系统",
        "general" => "常规",
        "advanced" => "高级",
        "display" => "显示",
        "sound" => "声音",
        "audio" => "音频",
        "video" => "视频",
        "network" => "网络",
        "bluetooth" => "蓝牙",
        "printer" => "打印机",
        "privacy" => "隐私",
        "security" => "安全",
        "account" => "账户",
        "notification" => "通知",
        "accessibility" => "辅助功能",
        "keyboard" => "键盘",
        "mouse" => "鼠标",
        "language" => "语言",
        "storage" => "存储",
        "project" => "项目",
        "app" => "应用",
        "power" => "电源",
        "camera" => "相机",
        "microphone" => "麦克风",
        "browser" => "浏览器",
        "password" => "密码",
        _ => return operation(s),
    })
}

fn switch(s: &str) -> Option<String> {
    let (subject, state) = s.split_once(" is ").or_else(|| s.split_once(" are "))?;
    let state = match state {
        "enabled" => "已启用",
        "disabled" => "已禁用",
        "not enabled" => "未启用",
        "not disabled" => "未禁用",
        "on" => "已开启",
        "off" => "已关闭",
        _ => return None,
    };
    let (prefix, name) = subject
        .strip_prefix("automatic ")
        .map_or(("", subject), |v| ("自动", v));
    let name = match name {
        "updates" => "更新",
        "downloads" => "下载",
        "uploads" => "上传",
        "backups" => "备份",
        "auto-save" | "autosave" if prefix.is_empty() => "自动保存",
        "notifications" => "通知",
        "bluetooth" => "蓝牙",
        "wi-fi" => "Wi-Fi",
        _ => operation(name)?,
    };
    Some(format!("{prefix}{name}{state}"))
}

fn state(s: &str) -> Option<String> {
    if let Some(name) = s.strip_suffix(" in progress") {
        return Some(format!("正在{}", operation(name)?));
    }
    let (name, state) = s.rsplit_once(' ')?;
    let state = match state {
        "complete" | "completed" => "完成",
        "successful" | "succeeded" => "成功",
        "failed" => "失败",
        "paused" => "已暂停",
        "stopped" => "已停止",
        "cancelled" | "canceled" => "已取消",
        "pending" => "待处理",
        "required" => return Some(format!("需要{}", operation(name)?)),
        _ => return None,
    };
    Some(format!("{}{state}", operation(name)?))
}

fn location(s: &str) -> Option<&'static str> {
    Some(match s.strip_prefix("the ").unwrap_or(s) {
        "server" => "服务器",
        "mail server" => "邮件服务器",
        "file server" => "文件服务器",
        "remote server" => "远程服务器",
        "backup server" => "备份服务器",
        "cloud" => "云端",
        "cloud storage" => "云存储",
        "local drive" => "本地驱动器",
        "external drive" => "外接驱动器",
        "network drive" => "网络驱动器",
        "backup drive" => "备份驱动器",
        "backup folder" => "备份文件夹",
        _ => return None,
    })
}

pub(super) fn file_target(action: &str, verb: &str, rest: &str) -> Option<String> {
    let (object, dest) = rest
        .split_once(" to ")
        .map_or((rest, None), |(a, b)| (a, Some(b)));
    let object = match object {
        "source files" => "源文件",
        "system files" => "系统文件",
        "local files" => "本地文件",
        "new files" => "新文件",
        "selected files" => "所选文件",
        "files" => "文件",
        "folders" => "文件夹",
        "photos" => "照片",
        "videos" => "视频",
        "documents" => "文档",
        _ => return None,
    };
    if let Some(dest) = dest {
        if !matches!(
            action,
            "copying"
                | "moving"
                | "backing up"
                | "syncing"
                | "uploading"
                | "downloading"
                | "exporting"
                | "restoring"
        ) {
            return None;
        }
        return Some(format!("正在将{object}{verb}到{}", location(dest)?));
    }
    Some(format!("正在{verb}{object}"))
}

pub(super) fn control(s: &str) -> Option<String> {
    if let Some((state, to)) = s.split_once(" to ") {
        let action = match state {
            "connecting" => "正在连接",
            "reconnecting" => "正在重新连接",
            "connected" => "已连接到",
            _ => return None,
        };
        return Some(format!("{action}{}", location(to)?));
    }
    if let Some(v) = s.strip_suffix(" settings") {
        return Some(format!("{}设置", setting(v)?));
    }
    if let Some(v) = s.strip_suffix(" history") {
        let (verb, kind) = if let Some(a) = v.strip_prefix("view ") {
            ("查看", a)
        } else if let Some(a) = v.strip_prefix("clear ") {
            ("清除", a)
        } else {
            ("", v)
        };
        return Some(format!("{verb}{}历史记录", operation(kind)?));
    }
    if let Some(v) = s.strip_suffix(" schedule") {
        return Some(format!("{}计划", operation(v)?));
    }
    if let Some(v) = switch(s).or_else(|| state(s)) {
        return Some(v);
    }
    let (action, name) = s.split_once(' ')?;
    let verb = match action {
        "start" | "starting" => "开始",
        "stop" => "停止",
        "retry" => "重试",
        "resume" => "继续",
        "cancel" => "取消",
        "pause" => "暂停",
        "stopping" => "正在停止",
        "retrying" => "正在重试",
        "resuming" => "正在恢复",
        "pausing" => "正在暂停",
        "canceling" | "cancelling" => "正在取消",
        _ => return None,
    };
    Some(format!("{verb}{}", operation(name)?))
}

// Keep bare ambiguous nouns out of the action grammar.
pub(super) fn desktop(s: &str) -> Option<&'static str> {
    Some(match s {
        "task manager" => "任务管理器",
        "file manager" => "文件管理器",
        "device manager" => "设备管理器",
        "password manager" => "密码管理器",
        "keyboard manager" => "键盘管理器",
        "download manager" => "下载管理器",
        "window manager" => "窗口管理器",
        "file explorer" => "文件资源管理器",
        "control panel" => "控制面板",
        "volume mixer" => "音量合成器",
        "audio mixer" => "混音器",
        "network adapter" => "网络适配器",
        "remote desktop" => "远程桌面",
        "screen reader" => "屏幕阅读器",
        "screen recorder" => "录屏工具",
        "screen recording" => "屏幕录制",
        "keyboard shortcuts" => "键盘快捷键",
        "mouse pointer" => "鼠标指针",
        "voice control" => "语音控制",
        "voice recorder" => "录音机",
        "email client" | "mail client" => "邮件客户端",
        "desktop calendar" => "桌面日历",
        "file transfer" => "文件传输",
        "cloud storage" => "云存储",
        "cloud backup" | "project backup" | "file backup" | "system backup" => return operation(s),
        "cloud sync" => "云同步",
        "automatic backup" | "automatic backups" => "自动备份",
        "automatic updates" => "自动更新",
        "back up now" => "立即备份",
        "sync now" => "立即同步",
        "check now" => "立即检查",
        "update now" => "立即更新",
        "install now" => "立即安装",
        "no updates available" => "暂无可用更新",
        "restart required" => "需要重启",
        "not connected" => "未连接",
        "connection established" => "连接已建立",
        "connection timed out" | "the connection timed out" => "连接超时",
        "disconnected from the server" | "disconnected from server" => "已与服务器断开连接",
        "all changes saved" => "所有更改均已保存",
        "scanning for updates" => "正在检查更新",
        "update and shut down" => "更新并关机",
        "update and restart" => "更新并重启",
        "stay signed in?" | "keep me signed in?" => "保持登录状态吗？",
        "keep me signed in" | "stay signed in" => "保持登录状态",
        "sign out of all devices" | "log out of all devices" => "在所有设备上退出登录",
        "continue as guest" | "continue as a guest" => "以访客身份继续",
        "select none" | "deselect all" => "取消全选",
        "mute site" | "mute this site" => "将此网站静音",
        "unmute site" | "unmute this site" => "取消此网站的静音",
        "mute tab" | "mute this tab" => "将此标签页静音",
        "unmute tab" | "unmute this tab" => "取消此标签页的静音",
        "close other tabs" | "close all other tabs" => "关闭其他标签页",
        "save changes and exit" => "保存更改并退出",
        "discard changes and exit" => "放弃更改并退出",
        "save and quit" | "save and exit" => "保存并退出",
        "continue without saving?" => "不保存就继续吗？",
        "leave without saving?" => "不保存就离开吗？",
        "exit without saving?" | "quit without saving?" => "不保存就退出吗？",
        "are you sure you want to quit without saving?"
        | "are you sure you want to exit without saving?" => "确定要放弃保存并退出吗？",
        "changes will be lost if you close this window" => "关闭此窗口会丢失所做的更改",
        "return to title screen" | "return to the title screen" => "返回标题画面",
        "quit to desktop?" | "exit to desktop?" => "退出到桌面吗？",
        "choose a save slot" | "select a save slot" => "选择存档位",
        "load last checkpoint" | "load the last checkpoint" => "载入上一个检查点",
        "continue from last checkpoint" | "continue from the last checkpoint" => {
            "从上一个检查点继续"
        }
        "quest failed" => "任务失败",
        "objective complete" | "objective completed" => "目标已完成",
        "not enough mana" => "法力值不足",
        "out of ammo" | "out of ammunition" => "弹药耗尽",
        "claim all rewards" => "领取全部奖励",
        "item acquired" => "获得物品",
        _ => return None,
    })
}
