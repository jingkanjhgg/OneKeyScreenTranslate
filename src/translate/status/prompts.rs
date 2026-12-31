//! Small, complete screen prompts only. Keep the displayed binding and
//! number unchanged. Never infer an action from a key alone or replace a
//! word such as "critical" or "health" in arbitrary prose.
use regex::Regex;
use std::sync::LazyLock;

fn control(text: &str) -> Option<String> {
    let (command, action) = text.split_once(" to ")?;
    let (verb, key) = [
        "press and hold",
        "hold down",
        "hold",
        "press",
        "tap",
        "release",
    ]
    .into_iter()
    .find_map(|v| {
        command
            .get(..v.len())
            .filter(|s| s.eq_ignore_ascii_case(v))
            .and_then(|_| Some((v, command.get(v.len()..)?.strip_prefix(' ')?)))
    })?;
    let (key, twice) = key
        .strip_suffix(" twice")
        .map_or((key, false), |k| (k, true));
    let check = key
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(key);
    static KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:Ctrl|Alt|Shift|Win)\+){0,3}",
            r"(?:[A-Z0-9]|F(?:[1-9]|1[0-9]|2[0-4])|Ctrl|Alt|Shift|Space(?:bar)?|Tab|",
            r"Esc(?:ape)?|Enter|Return|Backspace|Delete|Home|End|Left|Right|Up|Down|LMB|RMB)$"
        ))
        .unwrap()
    });
    if !KEY.is_match(check) {
        return None;
    }
    let verb = match (verb, twice) {
        ("press" | "tap", true) => "连按两次",
        (_, true) => return None,
        ("press", _) => "按",
        ("tap", _) => "轻按",
        ("release", _) => "松开",
        _ => "按住",
    };
    let action = match action.to_ascii_lowercase().as_str() {
        "continue" => "继续",
        "confirm" => "确认",
        "cancel" => "取消",
        "skip" => "跳过",
        "pause" => "暂停",
        "exit" => "退出",
        "close" => "关闭",
        "go back" => "返回",
        "save" => "保存",
        "open the menu" | "open menu" => "打开菜单",
        "open settings" => "打开设置",
        "open the map" | "open map" => "打开地图",
        "interact" => "互动",
        "jump" => "跳跃",
        "dodge" => "闪避",
        "sprint" => "冲刺",
        "crouch" => "蹲下",
        "aim" => "瞄准",
        "attack" => "攻击",
        "block" => "格挡",
        "reload" if check == "R" => "换弹",
        "reload the page" => "重新加载页面",
        "revive your teammate" => "复活队友",
        _ => return None,
    };
    Some(format!("{verb} {key} {action}"))
}

fn stat(s: &str) -> Option<String> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(?:([a-z ]+[a-z])(: ?|： ?| )([+−-]?[0-9]{1,7}(?:\.[0-9]{1,4})?%?|[0-9]{1,7} ?/ ?[0-9]{1,7})",
        r"|([+−-][0-9]{1,7}(?:\.[0-9]{1,4})?%?) ([a-z ]+[a-z]))$"
    )).unwrap()
    });
    let c = LABEL.captures(s)?;
    let label = c.get(1).or_else(|| c.get(5))?.as_str();
    let value = c.get(3).or_else(|| c.get(4))?.as_str();
    if value.contains('/') && !matches!(label, "health" | "mana" | "stamina" | "ammo") {
        return None;
    }
    let name = match label {
        "critical hit chance"
        | "critical chance"
        | "crit chance"
        | "crit rate"
        | "critical hit rate" => "暴击率",
        "critical hit damage" | "crit damage" | "crit dmg" => "暴击伤害",
        "critical damage" if value.ends_with('%') => "暴击伤害",
        "damage taken" => "受到的伤害",
        "damage dealt" => "造成的伤害",
        "damage reduction" => "伤害减免",
        "damage taken while blocking" => "格挡时受到的伤害",
        "attack power" => "攻击力",
        "attack speed" => "攻击速度",
        "movement speed" => "移动速度",
        "max health" | "maximum health" | "max hp" => "最大生命值",
        "health" if value.contains('/') => "生命值",
        "mana" => "法力值",
        "stamina" => "体力",
        "ammo" => "弹药",
        "cooldown reduction" => "冷却缩减",
        "enemies remaining" => "剩余敌人",
        _ => return None,
    };
    let sep = if c.get(2).is_some_and(|m| m.as_str() != " ") {
        "："
    } else {
        " "
    };
    Some(format!("{name}{sep}{value}"))
}

fn effect(s: &str) -> Option<String> {
    static MODIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(increase|reduce|decrease)s? (damage (?:dealt|taken)|critical hit chance|critical hit damage|",
        r"attack speed|movement speed|max(?:imum)? health) by ([0-9]{1,4}(?:\.[0-9]{1,3})?%)",
        r"(?: for ([0-9]{1,4}(?:\.[0-9]{1,2})?) (seconds?|minutes?))?$"
    )).unwrap()
    });
    if let Some(c) = MODIFIER.captures(s) {
        let action = if &c[1] == "increase" {
            "提高"
        } else {
            "降低"
        };
        let name = match &c[2] {
            "damage dealt" => "造成的伤害",
            "damage taken" => "受到的伤害",
            "critical hit chance" => "暴击率",
            "critical hit damage" => "暴击伤害",
            "attack speed" => "攻击速度",
            "movement speed" => "移动速度",
            _ => "最大生命值",
        };
        let mut result = format!("{name}{action} {}", &c[3]);
        if let Some(duration) = c.get(4) {
            result.push_str(&format!(
                "，持续 {} {}",
                duration.as_str(),
                super::time_unit(&c[5])?
            ));
        }
        return Some(result);
    }
    static RESTORE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^restores? ([0-9]{1,4}(?:\.[0-9]{1,3})?%) of (?:your )?max(?:imum)? ",
            r"(health|hp|mana|stamina)(?: per (second|minute))?$"
        ))
        .unwrap()
    });
    let c = RESTORE.captures(s)?;
    let name = match &c[2] {
        "mana" => "法力值",
        "stamina" => "体力",
        _ => "生命值",
    };
    let period = match c.get(3).map(|v| v.as_str()) {
        Some("second") => "每秒",
        Some(_) => "每分钟",
        None => "",
    };
    Some(format!("{period}恢复最大{name}的 {}", &c[1]))
}

fn objective(s: &str) -> Option<String> {
    if let Some(level) = s
        .strip_prefix("requires level ")
        .or_else(|| s.strip_prefix("level ")?.strip_suffix(" required"))
    {
        return (level.len() <= 4
            && !level.is_empty()
            && level.bytes().all(|v| v.is_ascii_digit()))
        .then(|| format!("需要达到 {level} 级"));
    }
    let (amount, total) = s
        .strip_prefix("defeat ")?
        .strip_suffix(" enemies")?
        .split_once(" of ")?;
    let amount = super::count(amount, Some(total))?;
    let (n, total) = amount.split_once('/')?;
    Some(format!("击败 {total} 名敌人中的 {n} 名"))
}

pub(super) fn prompt(text: &str, lower: &str) -> Option<String> {
    let (s, end) = lower.strip_suffix('.').map_or((lower, ""), |s| (s, "。"));
    let mut result = if s.bytes().any(|v| v.is_ascii_digit()) {
        stat(s).or_else(|| objective(s)).or_else(|| effect(s))
    } else {
        None
    };
    if result.is_none() && s.contains(" to ") {
        let text = text.trim();
        result = control(text.strip_suffix('.').unwrap_or(text));
    }
    result.map(|mut t| {
        t.push_str(end);
        t
    })
}

#[cfg(test)]
mod tests {
    use crate::{config::Config, translate::known};

    #[test]
    fn bindings_are_literal_and_only_apply_to_a_whole_prompt() {
        for (source, target) in [
            (
                "Press and hold F to revive your teammate.",
                "按住 F 复活队友。",
            ),
            ("Hold [Shift] to sprint.", "按住 [Shift] 冲刺。"),
            ("Press Ctrl+Shift+S to save", "按 Ctrl+Shift+S 保存"),
            ("Press F12 twice to dodge", "连按两次 F12 闪避"),
            (
                "Press Ctrl+R to reload the page.",
                "按 Ctrl+R 重新加载页面。",
            ),
        ] {
            assert_eq!(known(source, &Config::default()).as_deref(), Some(target));
        }
        for t in [
            "Hold your ground to continue",
            "Press F25 to skip",
            "Press [E to interact",
            "Press Ctrl+R to reload",
            "Hold a to continue",
            "Press R to reload the configuration",
            "Hold Shift twice to sprint",
            "Press Enter to continue unless offline",
        ] {
            assert!(super::prompt(t, &t.to_ascii_lowercase()).is_none(), "{t}");
        }
    }

    #[test]
    fn direction_signs_durations_and_counts_are_not_interchangeable() {
        for (source, target) in [
            ("Critical damage +45%", "暴击伤害 +45%"),
            ("+19.2% Critical Hit Chance", "暴击率 +19.2%"),
            ("−25% Damage taken while blocking", "格挡时受到的伤害 −25%"),
            ("Health: 9 / 170", "生命值：9 / 170"),
            ("Reduces damage taken by 5.5%.", "受到的伤害降低 5.5%。"),
            (
                "Increases damage dealt by 12% for 8 seconds.",
                "造成的伤害提高 12%，持续 8 秒。",
            ),
            (
                "Restores 3% of your max mana per minute.",
                "每分钟恢复最大法力值的 3%。",
            ),
            ("Defeat 2 of 9 enemies.", "击败 9 名敌人中的 2 名。"),
        ] {
            assert_eq!(known(source, &Config::default()).as_deref(), Some(target));
        }
        for t in [
            "The site suffered critical damage +12%",
            "Health: 98%",
            "Max health +2-3",
            "damage dealt by 10%",
            "Increases damage taken by 7% until hit.",
            "Defeat 13 of 10 enemies",
            "Requires level 3 clearance",
            "Restores 5% of lost health",
        ] {
            assert!(super::prompt(t, &t.to_ascii_lowercase()).is_none(), "{t}");
        }
        let mut cfg = Config::default();
        cfg.glossary = "Max Health=生命上限".into();
        assert_ne!(
            known("Max Health +5", &cfg).as_deref(),
            Some("最大生命值 +5")
        );
        cfg.lang = 2;
        cfg.glossary.clear();
        assert_eq!(
            known("Max Health +5", &cfg).as_deref(),
            Some("Max Health +5")
        );
    }
}
