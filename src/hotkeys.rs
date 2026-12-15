//! Global shortcuts use Windows virtual keys. The recorder listens only to
//! messages delivered to the focused shortcut dialog, never a keyboard hook.
use windows_sys::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::*};
pub const BASE: i32 = 500;
pub const ACTIONS: [&str; 5] = ["开始或停止", "只翻一块", "翻译窗口", "看原文", "看全文"];

const NAMED: &[(u16, &str)] = &[
    (VK_OEM_3, "`"),
    (VK_OEM_MINUS, "-"),
    (VK_OEM_PLUS, "="),
    (VK_OEM_4, "["),
    (VK_OEM_6, "]"),
    (VK_OEM_5, "\\"),
    (VK_OEM_1, ";"),
    (VK_OEM_7, "'"),
    (VK_OEM_COMMA, ","),
    (VK_OEM_PERIOD, "."),
    (VK_OEM_2, "/"),
    (VK_OEM_102, "OEM102"),
    (VK_SPACE, "Space"),
    (VK_BACK, "Backspace"),
    (VK_RETURN, "Enter"),
    (VK_ESCAPE, "Esc"),
    (VK_TAB, "Tab"),
    (VK_LEFT, "Left"),
    (VK_UP, "Up"),
    (VK_RIGHT, "Right"),
    (VK_DOWN, "Down"),
    (VK_HOME, "Home"),
    (VK_END, "End"),
    (VK_PRIOR, "PgUp"),
    (VK_NEXT, "PgDown"),
    (VK_INSERT, "Insert"),
    (VK_DELETE, "Delete"),
    (VK_PAUSE, "Pause"),
    (VK_SCROLL, "ScrollLock"),
    (VK_CAPITAL, "CapsLock"),
    (VK_NUMLOCK, "NumLock"),
    (VK_SNAPSHOT, "PrintScreen"),
    (VK_ADD, "NumAdd"),
    (VK_SUBTRACT, "NumSubtract"),
    (VK_MULTIPLY, "NumMultiply"),
    (VK_DIVIDE, "NumDivide"),
    (VK_DECIMAL, "NumDecimal"),
    (VK_CLEAR, "Clear"),
    (VK_VOLUME_MUTE, "Mute"),
    (VK_VOLUME_UP, "VolumeUp"),
    (VK_VOLUME_DOWN, "VolumeDown"),
    (VK_MEDIA_PLAY_PAUSE, "PlayPause"),
    (VK_MEDIA_NEXT_TRACK, "NextTrack"),
    (VK_MEDIA_PREV_TRACK, "PrevTrack"),
    (VK_MEDIA_STOP, "MediaStop"),
];

fn code(name: &str) -> Option<u16> {
    match name {
        "RETURN" => Some(VK_RETURN),
        "INS" => Some(VK_INSERT),
        "DEL" => Some(VK_DELETE),
        "GRAVE" | "BACKTICK" | "OEM_3" | "~" => Some(VK_OEM_3),
        "PAGEUP" => Some(VK_PRIOR),
        "PAGEDOWN" => Some(VK_NEXT),
        x if x.len() == 1 && x.as_bytes()[0].is_ascii_alphanumeric() => {
            Some(x.as_bytes()[0] as u16)
        }
        x if x.starts_with('F') => Some(
            VK_F1
                + x[1..]
                    .parse::<u16>()
                    .ok()
                    .filter(|k| (1..=24).contains(k))?
                - 1,
        ),
        x if x.starts_with("NUMPAD") => {
            Some(VK_NUMPAD0 + x[6..].parse::<u16>().ok().filter(|k| *k <= 9)?)
        }
        _ => NAMED
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
            .map(|p| p.0),
    }
}
pub fn parse(s: &str) -> Option<(u32, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut key = None;
    for t in s.to_ascii_uppercase().split('+').map(str::trim) {
        let flag = match t {
            "CTRL" | "CONTROL" => MOD_CONTROL,
            "ALT" => MOD_ALT,
            "SHIFT" => MOD_SHIFT,
            "WIN" | "META" => MOD_WIN,
            _ if key.is_none() => {
                key = Some(code(t)?);
                continue;
            }
            _ => return None,
        };
        if mods & flag != 0 {
            return None;
        }
        mods |= flag;
    }
    Some((mods, key? as u32))
}
pub fn name(vk: u16, mods: u32) -> Option<String> {
    let main = match vk {
        VK_0..=VK_9 | VK_A..=VK_Z => (vk as u8 as char).to_string(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        VK_NUMPAD0..=VK_NUMPAD9 => format!("NumPad{}", vk - VK_NUMPAD0),
        _ => NAMED.iter().find(|p| p.0 == vk)?.1.into(),
    };
    let mut result = String::new();
    for (flag, label) in [
        (MOD_CONTROL, "Ctrl+"),
        (MOD_ALT, "Alt+"),
        (MOD_SHIFT, "Shift+"),
        (MOD_WIN, "Win+"),
    ] {
        if mods & flag != 0 {
            result.push_str(label)
        }
    }
    result.push_str(&main);
    Some(result)
}
pub fn label(text: &str) -> &str {
    match text {
        "" => "已停用",
        "`" => "`  （Esc 下方）",
        _ => text,
    }
}
pub unsafe fn modifiers() -> u32 {
    let mut flags = 0;
    for (vk, m) in [
        (VK_CONTROL, MOD_CONTROL),
        (VK_MENU, MOD_ALT),
        (VK_SHIFT, MOD_SHIFT),
        (VK_LWIN, MOD_WIN),
        (VK_RWIN, MOD_WIN),
    ] {
        if GetKeyState(vk as i32) < 0 {
            flags |= m
        }
    }
    flags
}
pub fn validate(keys: &[String; 5], i: usize) -> Result<Option<(u32, u32)>, String> {
    let s = &keys[i];
    if s.is_empty() {
        return Ok(None);
    }
    let key = parse(s).ok_or_else(|| format!("“{}”的按键无法识别，请重新按一次。", ACTIONS[i]))?;
    if let Some(j) = keys[..i].iter().position(|other| parse(other) == Some(key)) {
        return Err(format!(
            "“{}”和“{}”用了同一个键，请改一个。",
            ACTIONS[j], ACTIONS[i]
        ));
    }
    Ok(Some(key))
}
// Keep registering independent actions even if an imported shortcut is invalid.
pub unsafe fn set_keys(home: HWND, keys: &[String; 5]) -> Result<(), String> {
    for i in 0..5 {
        UnregisterHotKey(home, BASE + i);
    }
    let mut first = None;
    for i in 0..5 {
        let result = validate(keys, i).and_then(|key| {
            if let Some((mods, k)) = key {
                if RegisterHotKey(home, BASE + i as i32, mods, k) == 0 {
                    return Err(format!(
                        "“{}”的 {} 已被占用或被系统保留，请换键。",
                        ACTIONS[i], keys[i]
                    ));
                }
            }
            Ok(())
        });
        if first.is_none() {
            first = result.err()
        }
    }
    first.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_symbols() {
        assert_eq!(parse("`"), Some((MOD_NOREPEAT, 0xc0)));
        for key in ["~", "OEM_3", "Grave"] {
            assert_eq!(parse(key), parse("`"))
        }
        assert_eq!(parse("Shift+`"), Some((MOD_NOREPEAT | MOD_SHIFT, 0xc0)));
        assert_eq!(parse("Ctrl+;"), Some((MOD_NOREPEAT | MOD_CONTROL, 0xba)));
        assert_ne!(parse("NumPad1"), parse("1"));
        for key in ["Ctrl+Ctrl+K", "Shift", "", "Alt+F25", "abc", "Ctrl+V+K"] {
            assert_eq!(parse(key), None)
        }
    }
    #[test]
    fn every_recorded_key_roundtrips() {
        for key in 0..=255 {
            for m in 0..16 {
                if let Some(text) = name(key, m) {
                    assert_eq!(parse(&text), Some((m | MOD_NOREPEAT, key as u32)), "{text}");
                }
            }
        }
    }
    #[test]
    fn conflicts_use_codes_not_spelling() {
        let mut k = crate::config::DEFAULT.map(str::to_string);
        k[2] = "alt+ctrl+t".into();
        assert!(validate(&k, 2).unwrap_err().contains("翻译窗口"));
        k[2].clear();
        assert_eq!(validate(&k, 2), Ok(None));
        assert!(validate(&k, 3).unwrap().is_some());
    }
}
