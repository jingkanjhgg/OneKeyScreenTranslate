//! Japanese controls and quantities that cannot safely be inferred from a
//! bag of numbers. Match whole labels only, including OCR-inserted spaces.
use regex::Regex;
use std::sync::LazyLock;

// 最大5台 can be rendered as 最多可同时使用5台. Resolve only one
// explicit, unambiguous bound. Never exchange two roles.
pub(super) fn matching_bound(source: &str, target: &str, limits: &[(bool, String)]) -> bool {
    let [(lower, n)] = limits else { return false };
    if !source.chars().any(super::kana)
        || !source.contains(if *lower { "最小" } else { "最大" })
    {
        return false;
    }
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(至少|最多)(?:可|能|有|支持|同时|一次|连接|使用|添加|选择|保存|下载|上传|购买){0,4}\s*([0-9]+)"
    ).unwrap()
    });
    let Some(m) = LIMIT.captures(target) else {
        return false;
    };
    (&m[1] == "至少") == *lower
        && &m[2] == n
        && super::values(source).iter().filter(|&v| v == n).count() == 1
        && target.matches(&m[1]).count() == 1
        && !target.contains(if *lower { "最多" } else { "至少" })
}

// Allow the second time to inherit the first period only when the source
// explicitly repeats the same one. Match the whole range in order.
pub(super) fn numeric_alias(source: &str, target: &str, src: &[String], dst: &[String]) -> bool {
    if source.contains('型') && target.contains('型') && src.len() + 1 == dst.len() {
        static KIND: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?:^|[^A-Za-z0-9_])(III|II|I|Ⅰ|Ⅱ|Ⅲ)型").unwrap());
        if let Some(c) = KIND.captures(source) {
            let n = match &c[1] {
                "Ⅰ" | "I" => 1,
                "Ⅱ" | "II" => 2,
                _ => 3,
            };
            let mark = format!("{n}型");
            if let Some((before, after)) = target.split_once(&mark) {
                if !before
                    .ends_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-'))
                    && super::values(&format!("{before} 型{after}")) == src
                {
                    return true;
                }
            }
        }
    }
    if src.len() == 4 && dst.len() == 4 && source.contains("分から午") {
        static RANGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(午前|午後)([1-9]|1[0-2])時([0-5][0-9])分から(午前|午後)([1-9]|1[0-2])時([0-5][0-9])分"
        ).unwrap()
        });
        let Some(c) = RANGE.captures(source) else {
            return false;
        };
        if c[1] != c[4] {
            return false;
        }
        let period = if &c[1] == "午前" {
            "上午"
        } else {
            "下午"
        };
        for sep in ["至", "到", "–"] {
            let range = format!("{period}{}点{}分{sep}{}点{}分", &c[2], &c[3], &c[5], &c[6]);
            if target.contains(&range) && super::values(&range) == dst {
                return true;
            }
        }
    }
    false
}

pub(super) fn label(text: &str, explicit: bool) -> Option<&'static str> {
    if text.len() > 60 || text.is_ascii() || text.contains(['\n', '\r']) {
        return None;
    }
    let compact;
    let text = if text.chars().any(char::is_whitespace) {
        compact = text.split_whitespace().collect::<String>();
        compact.as_str()
    } else {
        text
    };
    Some(match text {
        "検索" => "搜索",
        "設定" => "设置",
        "変更" => "更改",
        "確認" => "确认",
        "選択" => "选择",
        "読込" | "読み込み" => "加载",
        "ログイン" | "ﾛｸﾞｲﾝ" | "サインイン" => "登录",
        "ログアウト" | "ﾛｸﾞｱｳﾄ" | "サインアウト" => "退出登录",
        "キャンセル" | "ｷｬﾝｾﾙ" => "取消",
        "ダウンロード" | "ﾀﾞｳﾝﾛｰﾄﾞ" => "下载",
        "アップロード" | "ｱｯﾌﾟﾛｰﾄﾞ" => "上传",
        "アカウント" => "账号",
        "パスワード" => "密码",
        "メールアドレス" => "电子邮箱",
        "ユーザー名" => "用户名",
        "ホーム" => "首页",
        "メニュー" => "菜单",
        "ヘルプ" => "帮助",
        "プライバシー" => "隐私",
        "ブックマーク" => "书签",
        "ショートカット" => "快捷方式",
        "デスクトップ" => "桌面",
        "ファイル" => "文件",
        "フォルダ" | "フォルダー" => "文件夹",
        "データ" => "数据",
        "マイページ" => "个人中心",
        "カート" => "购物车",
        "カートに入れる" | "カートに追加" => "加入购物车",
        "お気に入り" => "收藏",
        "お気に入りに追加" => "添加到收藏夹",
        "お知らせ" => "通知",
        "もっと見る" | "さらに表示" => "查看更多",
        "すべて表示" | "すべてを表示" => "显示全部",
        "すべて選択" | "すべてを選択" => "全选",
        "閉じる" => "关闭",
        "開く" => "打开",
        "戻る" => "返回",
        "進む" => "前进",
        "次へ" => "下一步",
        "前へ" => "上一步",
        "次のページ" => "下一页",
        "前のページ" => "上一页",
        "やり直し" | "やり直す" => "重做",
        "やめる" => "停止",
        "元に戻す" => "撤销",
        "名前を付けて保存" | "名前をつけて保存" => "另存为",
        "上書き保存" | "上書きする" => "覆盖保存",
        "コピー" | "コピーする" => "复制",
        "貼り付け" | "貼り付ける" => "粘贴",
        "切り取り" => "剪切",
        "削除" | "削除する" => "删除",
        "続行" | "続ける" => "继续",
        "再試行" => "重试",
        "再読み込み" | "リロード" => "重新加载",
        "読み込み中" | "読み込み中..." | "読み込み中…" => "正在加载…",
        "処理中" | "処理中..." | "処理中…" => "正在处理…",
        "保存中..." | "保存中…" => "正在保存…",
        "送信する" => "发送",
        "受信トレイ" => "收件箱",
        "下書き" => "草稿",
        "取り消し" | "取り消す" => "取消",
        "絞り込み" | "絞り込む" | "フィルター" => "筛选",
        "並べ替え" | "並び替え" | "ソート" => "排序",
        "詳細" | "詳細情報" => "详情",
        "詳細を見る" => "查看详情",
        "新規作成" => "新建",
        "新規登録" => "注册",
        "会員登録" => "注册会员",
        "履歴" => "历史记录",
        "注文履歴" => "订单记录",
        "購入履歴" => "购买记录",
        "商品一覧" => "商品列表",
        "利用規約" => "使用条款",
        "個人情報" => "个人信息",
        "在庫あり" => "有货",
        "在庫なし" => "无货",
        "売り切れ" | "売切れ" => "售罄",
        "お支払い" => "支付",
        "お支払い方法" | "支払い方法" => "支付方式",
        "お問い合わせ" | "問い合わせ" => "联系我们",
        "日本語" => "日语",
        "言語設定" => "语言设置",
        "音声設定" => "音频设置",
        "字幕設定" => "字幕设置",
        "自動再生" => "自动播放",
        "再生する" => "播放",
        "一時停止" => "暂停",
        "全画面表示" => "全屏显示",
        "獲得経験値" => "获得经验值",
        "経験値" => "经验值",
        "攻撃力" => "攻击力",
        "編集" => "编辑",
        "複製" => "复制",
        "開始" => "开始",
        "はい" => "是",
        "いいえ" => "否",
        "あとで" | "後で" => "稍后",
        "閉じるにはタップ" => "点按即可关闭",
        "閉じるにはクリック" => "点击即可关闭",
        // Shared Han words can be meaningful Chinese. Only reinterpret
        // ambiguous labels if Japanese has explicitly been selected.
        "送信" if explicit => "发送",
        "配送先" if explicit => "配送地址",
        "再開" if explicit => "恢复",
        "再生" if explicit => "播放",
        "終了" if explicit => "结束",
        "完了" if explicit => "完成",
        "印刷" if explicit => "打印",
        "保存中" if explicit => "正在保存",
        _ => return None,
    })
}

// Only distinctive Japanese spellings can opt a Han-only row into auto
// detection. Require a complete numeric field, never a prefix of prose.
pub(super) fn counter(text: &str) -> Option<(&'static str, &str)> {
    let (k, value) = text.split_once([':', '：'])?;
    let name = match k.trim() {
        "獲得経験値" => "获得经验值",
        "経験値" => "经验值",
        "攻撃力" => "攻击力",
        _ => return None,
    };
    let value = value.trim();
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+＋]?(?:[0-9０-９]{1,10}|[0-9０-９]{1,3}(?:[,，][0-9０-９]{3}){1,3})$")
            .unwrap()
    });
    NUMBER.is_match(value).then_some((name, value))
}

fn character_limits(text: &str) -> Option<String> {
    if !text.contains("文字") {
        return None;
    }
    static LENGTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(パスワード|ユーザー名|ユーザ名|ニックネーム|名前|暗証番号|タイトル)(?:は|を)",
            r"([1-9][0-9]{0,4})文字以上([1-9][0-9]{0,4})文字(以内|以下|未満)",
            r"(?:で(?:入力|設定|指定)してください|です)([。！!]?)$"
        ))
        .unwrap()
    });
    let c = LENGTH.captures(text)?;
    let lo = c[2].parse::<u32>().ok()?;
    let hi = c[3].parse::<u32>().ok()?;
    let exclusive = &c[4] == "未満";
    if lo > hi || (lo == hi && exclusive) {
        return None;
    }
    let name = match &c[1] {
        "パスワード" => "密码",
        "ユーザー名" | "ユーザ名" => "用户名",
        "ニックネーム" => "昵称",
        "名前" => "姓名",
        "暗証番号" => "个人识别码",
        "タイトル" => "标题",
        _ => return None,
    };
    let bound = if exclusive { "少于" } else { "最多" };
    Some(format!(
        "{name}至少要有 {lo} 个字符，{bound} {hi} 个字符{}",
        &c[5]
    ))
}

pub(super) fn quantity(text: &str) -> Option<String> {
    if let Some((name, value)) = counter(text) {
        return Some(format!("{name}：{value}"));
    }
    let folded;
    let text = if text.len() <= 144 && text.chars().any(|c| ('０'..='９').contains(&c)) {
        folded = text
            .chars()
            .map(|c| {
                if ('０'..='９').contains(&c) {
                    (b'0' + (c as u32 - '０' as u32) as u8) as char
                } else {
                    c
                }
            })
            .collect::<String>();
        folded.as_str()
    } else {
        text
    };
    if text.len() > 144 || !text.as_bytes().iter().any(u8::is_ascii_digit) {
        return None;
    }
    if let Some(answer) = character_limits(text) {
        return Some(answer);
    }
    if text.contains("効果") {
        static STACK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(この|その)?効果は(?:最大)?([0-9]{1,4})回まで(?:重複|累積|スタック)(?:します|する|可能です)([。！!]?)$"
        ).unwrap()
        });
        if let Some(c) = STACK.captures(text) {
            let subject = if c.get(1).is_some() {
                "该效果"
            } else {
                "效果"
            };
            return Some(format!("{subject}最多可叠加 {} 次{}", &c[2], &c[3]));
        }
    }
    static COUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(?:この商品は|こちらの商品は)?(?:お?(?:1|一)人様?|(?:1|一)回)(?:につき|あたり|当たり)?",
        r"([0-9]{1,6})(枚|点|個|台|冊|件)(?:まで|限り)(購入できます|購入可能です|ご購入いただけます|です)?([。！!]?)$"
    )).unwrap()
    });
    if let Some(c) = COUNT.captures(text) {
        let subject = if text.contains('回') {
            "每次"
        } else {
            "每人"
        };
        let classifier = match &c[2] {
            "点" | "件" => "件",
            "枚" => "张",
            "個" => "个",
            "台" => "台",
            "冊" => "册",
            _ => return None,
        };
        let item = if text.contains("商品は") {
            "此商品"
        } else {
            ""
        };
        let action = if c.get(3).is_some_and(|v| v.as_str().contains("購入")) {
            "最多可购买"
        } else if !item.is_empty() {
            "限购"
        } else {
            "限"
        };
        return Some(format!(
            "{item}{subject}{action} {} {classifier}{}",
            &c[1], &c[4]
        ));
    }
    static CHILD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^([0-9]{1,2})歳(未満|以下)(?:の(?:お子様|お子さま|子供|子ども))?は無料(?:です)?([。！!]?)$"
    ).unwrap()
    });
    if let Some(c) = CHILD.captures(text) {
        let n = &c[1];
        let ages = if &c[2] == "未満" {
            format!("未满 {n} 岁")
        } else {
            format!("{n} 岁及以下")
        };
        let noun = if text.contains('子') {
            "的儿童"
        } else {
            "者"
        };
        return Some(format!("{ages}{noun}免费{}", &c[3]));
    }
    static SHIPPING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^([0-9]{1,9}|[0-9]{1,3}(?:,[0-9]{3}){1,2})円以上(?:のお買い上げ|のご購入|のご注文)?で送料(?:が)?無料(?:になります|です)?([。！!]?)$"
    ).unwrap()
    });
    let c = SHIPPING.captures(text)?;
    Some(format!("满 {} 日元免运费{}", &c[1], &c[2]))
}

// Match only a final declarative predicate. A question, quotation or
// double negative does not establish whether a quoted price includes a fee.
fn excluded(text: &str) -> Option<&'static str> {
    if !text.contains("含まれ") {
        return None;
    }
    let clause = text.strip_suffix('。').unwrap_or(text);
    if clause.contains([
        '、', '。', '「', '」', '？', '?', '！', '!', '\n', '，', ',',
    ]) || clause.matches("含まれ").count() != 1
        || clause.contains("わけ")
        || clause.contains("のでは")
    {
        return None;
    }
    [
        "含まれていません",
        "含まれておりません",
        "含まれません",
        "含まれていない",
        "含まれない",
    ]
    .into_iter()
    .find(|x| clause.ends_with(x))
}

pub(super) fn reversed_exclusion(source: &str, target: &str) -> bool {
    excluded(source).is_some()
        && ["包括", "包含", "含在", "已含", "计入", "含有"]
            .iter()
            .any(|v| target.contains(v))
        && ![
            "不", "未", "没", "另付", "另计", "另收", "除外", "以外", "之外", "无需", "无须",
            "单独",
        ]
        .iter()
        .any(|v| target.contains(v))
}

// A noun and a negative predicate can account for an entire sentence.
// The linking particle has no separate Chinese word. Only accept the
// complete construction, never a suffix of a longer clause.
fn excluded_item(source: &str) -> Option<(&str, &'static str)> {
    let predicate = excluded(source)?;
    let clause = source.strip_suffix('。').unwrap_or(source);
    let subject = clause.strip_suffix(predicate)?.trim_end();
    let item = subject.strip_suffix(['は', 'が'])?.trim_end();
    (!item.is_empty()).then_some((item, predicate))
}

fn offset_notice(source: &str) -> Option<String> {
    // 5時の10分前 is a duration relative to 5:00, unlike 5時10分前.
    static OFFSET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(受付|入場|開場|搭乗手続き|予約受付|申し込み|申込受付|チケット販売|販売|配信|放送|授業|会議)",
            r"(?:は|が)(午前|午後)?([0-9]{1,2})時の([1-9][0-9]?)分(前|後)に",
            r"(開始します|終了します|始まります|終わります)(。?)$"
        )).unwrap()
    });
    let c = OFFSET.captures(source)?;
    let action = match &c[1] {
        "受付" => "受理",
        "入場" => "入场",
        "開場" => "开放入场",
        "搭乗手続き" => "登机手续办理",
        "予約受付" => "预约受理",
        "申し込み" | "申込受付" => "报名",
        "チケット販売" => "售票",
        "販売" => "销售",
        "配信" => "播送",
        "放送" => "播出",
        "授業" => "课程",
        "会議" => "会议",
        _ => return None,
    };
    let hour = c[3].parse::<u32>().ok()?;
    let period = match c.get(2).map(|m| m.as_str()) {
        Some("午前") if (1..=11).contains(&hour) => "上午",
        Some("午後") if (1..=6).contains(&hour) => "下午",
        Some("午後") if (7..=11).contains(&hour) => "晚上",
        None if hour < 24 => "",
        _ => return None,
    };
    let verb = if matches!(&c[6], "開始します" | "始まります") {
        "开始"
    } else {
        "结束"
    };
    Some(format!(
        "{action}将于{period}{}点{}{}分钟{verb}{}",
        &c[3],
        if &c[5] == "後" { "后" } else { "前" },
        &c[4],
        &c[7]
    ))
}

fn travel_notice(source: &str) -> Option<String> {
    if source.contains("改札") && (source.contains("乗り換") || source.contains("乗換")) {
        static GATE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^改札(?:口)?を(出ずに|出ないで|出てから|出て)、?",
                r"(?:お?乗り?換えください|乗り?換えてください)(。?)$"
            ))
            .unwrap()
        });
        if let Some(c) = GATE.captures(source) {
            let instruction = match &c[1] {
                "出ずに" | "出ないで" => "换乘时请勿出闸",
                _ => "请先出闸再换乘",
            };
            return Some(format!("{instruction}{}", &c[2]));
        }
    }
    if source.contains("曲がってください") {
        static TURN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(次の|この|最初の)(角|交差点|信号|十字路)(?:を|で)(右|左)(?:に|へ)曲がってください(。?)$"
        ).unwrap()
        });
        let c = TURN.captures(source)?;
        let place = match &c[1] {
            "次の" => "下一个",
            "最初の" => "第一个",
            _ => "这个",
        };
        let what = match &c[2] {
            "角" => "拐角",
            "交差点" => "路口",
            "信号" => "红绿灯处",
            _ => "十字路口",
        };
        return Some(format!("请在{place}{what}{}转{}", &c[3], &c[4]));
    }
    if source.contains("乗り遅れるところ") {
        static CLOSE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(?:あと少しで|もう少しで|危うく|あやうく|あと一歩で)?、?(終電|終バス|電車|列車|新幹線|バス|飛行機|船|フェリー)に乗り遅れるところ(?:でした|だった)([。！]?)$"
        ).unwrap()
        });
        let c = CLOSE.captures(source)?;
        let train = match &c[1] {
            "終電" => "末班电车",
            "終バス" => "末班公交车",
            "電車" => "电车",
            "列車" => "列车",
            "新幹線" => "新干线",
            "バス" => "公交车",
            "飛行機" => "飞机",
            "船" => "船",
            "フェリー" => "渡轮",
            _ => return None,
        };
        return Some(format!("差点没赶上{train}{}", &c[2]));
    }
    if source.contains("受付") && source.contains("分前") {
        static LAST: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(?:最終受付|受付終了|受付締切)(?:時刻|時間)?は(閉館|閉店|閉園|閉場|出発|開演|終了)(?:時間|時刻)?の([1-9][0-9]?)分前(?:です|となります)(。?)$"
        ).unwrap()
        });
        let c = LAST.captures(source)?;
        let action = match &c[1] {
            "閉館" => "闭馆",
            "閉店" => "闭店",
            "閉園" => "闭园",
            "閉場" => "闭场",
            "出発" => "出发",
            "開演" => "开演",
            "終了" => "结束",
            _ => return None,
        };
        return Some(format!("{action}前{}分钟停止受理{}", &c[2], &c[3]));
    }
    None
}
pub(super) fn notice(source: &str) -> Option<String> {
    let body = source.strip_suffix('。').unwrap_or(source);
    let end = if body == source { "" } else { "。" };
    let fixed = match body {
        "所持金が足りません" | "所持金が不足しています" => Some("持有金额不足"),
        "残高が足りません" | "残高が不足しています" => Some("余额不足"),
        "まだ終わったわけじゃない"
        | "まだ終わったわけではない"
        | "まだ終わったわけではありません" => Some("还没结束呢"),
        _ => None,
    };
    if let Some(answer) = fixed {
        return Some(format!("{answer}{end}"));
    }
    if source.contains("忘れ") {
        static REMINDER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"^(お釣り|おつり|レシート|領収書|カード|切符|きっぷ|チケット|商品)(?:を|の|は)",
            r"(?:お?取り忘れのないよう(?:に)?(?:ご注意|お願い)ください|お?取り忘れなく|忘れずにお取りください)([。！!]?)$"
        )).unwrap()
        });
        if let Some(c) = REMINDER.captures(source) {
            let item = match &c[1] {
                "お釣り" | "おつり" => "找零",
                "レシート" => "小票",
                "領収書" => "收据",
                "カード" => "卡片",
                "商品" => "商品",
                "チケット" => "票",
                _ => "车票",
            };
            return Some(format!("请别忘了取走{item}{}", &c[2]));
        }
    }
    if let Some(s) = travel_notice(source) {
        return Some(s);
    }
    if source.contains("会計") || source.contains("支払い") {
        static BILL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^お?(会計|支払い)(?:を|は)(別々|まとめて|一緒|一括)(に|で)?",
                r"(?:お願いします|してください)(。?)$"
            ))
            .unwrap()
        });
        if let Some(c) = BILL.captures(source) {
            let manner = match &c[2] {
                "別々" => "分开",
                "一括" => "一次性",
                _ => "一起",
            };
            let action = if &c[1] == "会計" {
                "结账"
            } else {
                "付款"
            };
            return Some(format!("请{manner}{action}{}", &c[4]));
        }
    }
    if source.contains("含まれ") && source.contains("わけ") {
        static DOUBLE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^(この)?(料金|代金|価格|宿泊費|入場料)には?含まれ(?:てい)?ない",
                r"(?:という)?わけでは(?:ありません|ない)(。?)$"
            ))
            .unwrap()
        });
        if let Some(c) = DOUBLE.captures(source) {
            let that = if c.get(1).is_none() {
                ""
            } else if &c[2] == "価格" {
                "这个"
            } else {
                "这笔"
            };
            let cost = match &c[2] {
                "料金" | "代金" => "费用",
                "価格" => "价格",
                "宿泊費" => "住宿费",
                _ => "门票费",
            };
            return Some(format!("并不是没算在{that}{cost}里{}", &c[3]));
        }
    }
    if source.contains("時の") {
        if let Some(result) = offset_notice(source) {
            return Some(result);
        }
    }
    if source.contains("だけお願いします") {
        static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"^(砂糖|ミルク|牛乳|氷|レモン)(?:は|を)(?:入れずに|入れないで)、?(砂糖|ミルク|牛乳|氷|レモン|紅茶|コーヒー|お茶|お水)だけお願いします(。?)$"
        ).unwrap()
        });
        let item = |t: &str| {
            Some(match t {
                "砂糖" => "糖",
                "ミルク" | "牛乳" => "牛奶",
                "氷" => "冰块",
                "レモン" => "柠檬",
                "紅茶" => "红茶",
                "コーヒー" => "咖啡",
                "お茶" => "茶",
                "お水" => "水",
                _ => return None,
            })
        };
        if let Some(c) = REQUEST.captures(source) {
            let (no, yes) = (item(&c[1])?, item(&c[2])?);
            if no != yes {
                return Some(format!("请不要加{no}，只要{yes}{}", &c[3]));
            }
        }
    }
    if source.contains("自転車") {
        let text = source.strip_suffix('。').unwrap_or(source);
        let (prefix, rest) = ["ここから先は", "ここからは", "ここでは", "この先は", ""]
            .into_iter()
            .find_map(|k| text.strip_prefix(k).map(|rest| (k, rest)))?;
        if matches!(rest, "自転車を降りてください" | "自転車から降りてください")
        {
            let place = match prefix {
                "ここでは" => "在这里",
                "" => "",
                _ => "从这里起，",
            };
            let end = if source.ends_with('。') { "。" } else { "" };
            return Some(format!("{place}请从自行车上下来{end}"));
        }
    }
    let (item, _) = excluded_item(source)?;
    let noun = match item {
        "送料" | "配送料" => "运费",
        "手数料" => "手续费",
        "税金" => "税费",
        "消費税" => "消费税",
        "サービス料" => "服务费",
        "朝食" => "早餐",
        "昼食" => "午餐",
        "夕食" => "晚餐",
        "食事" => "餐食",
        "飲み物" => "饮品",
        "飲み物代" => "饮品费",
        "交通費" => "交通费",
        "宿泊費" => "住宿费",
        "入場料" => "门票费用",
        _ => return None,
    };
    let end = if source.ends_with('。') { "。" } else { "" };
    Some(format!("不含{noun}{end}"))
}

pub(super) fn fully_glossed_exclusion(
    source: &str,
    target: &str,
    refs: &[(String, String)],
) -> bool {
    if refs.len() != 2 {
        return false;
    }
    let Some((item, predicate)) = excluded_item(source) else {
        return false;
    };
    let Some((_, noun)) = refs.iter().find(|(k, _)| k == item) else {
        return false;
    };
    let Some((_, negative)) = refs.iter().find(|(k, _)| k == predicate) else {
        return false;
    };
    let text = target.trim_end_matches(['。', '.']);
    !noun.is_empty()
        && matches!(negative.as_str(), "不包含" | "不含" | "不包括")
        && (text.strip_prefix(noun).is_some_and(|s| s == negative)
            || text.strip_prefix(negative).is_some_and(|s| s == noun))
}

pub(super) fn negative_stop(target: &str) -> bool {
    static STOP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^非是])不(?:会|再|将)?(?:在|于)?[^，。；！？不没未]{0,16}(?:停靠|停车|停站|停下来|停下|停留|停)[。.]?$").unwrap()
    });
    target.matches('不').count() == 1
        && !target.contains("并非")
        && !target.contains("不是")
        && STOP.is_match(target)
}

pub(super) fn hints(text: &str, mut add: impl FnMut(&str, &str)) {
    if !text.chars().any(super::kana) {
        return;
    }
    let has = |words: &[&str]| words.iter().any(|s| text.contains(s));
    if has(&["お釣り", "おつり"])
        && has(&[
            "支払",
            "レジ",
            "会計",
            "現金",
            "小銭",
            "円",
            "レシート",
            "お返し",
            "取り忘れ",
        ])
    {
        add("お釣り", "找零");
        add("おつり", "找零");
    }
    if has(&["終電", "終バス", "始発電車"])
        && has(&[
            "間に合",
            "乗り",
            "逃し",
            "逃す",
            "乗れ",
            "乗る",
            "時刻",
            "何時",
            "発車",
            "駅",
        ])
    {
        add("終電", "末班电车");
        add("終バス", "末班公交车");
        add("始発電車", "首班电车");
    }
    if text.contains("改札") && text.contains("乗り換") {
        if text.contains("改札を出ずに") {
            add("改札を出ずに", "不出闸");
        } else {
            add("改札", "检票口");
        }
        add("乗り換", "换乘");
    }
    if has(&["会計を", "会計は"]) && has(&["別々", "まとめて", "お願いします", "一緒に"])
    {
        add("会計", "结账");
    }
    if text.contains("消費税") {
        add("消費税", "消费税");
    }
    if text.contains("含ま") && text.contains("料金") {
        static SIMPLE_FEE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?:^|この|その|[、。はがをも])料金(?:に|は|を|が)").unwrap()
        });
        if SIMPLE_FEE.is_match(text) {
            add("料金", "费用");
        }
    }
    if text.contains("報酬") && has(&["受け取", "獲得", "クエスト", "クリア", "ゲーム"])
    {
        add("報酬", "奖励");
    }
    if let Some(predicate) = excluded(text) {
        add(predicate, "不包含");
    }
    // For services skipping a stop, 止まる expresses whether the vehicle
    // calls there, not whether it has come to a complete standstill.
    if has(&["バス", "列車", "電車", "急行", "特急", "快速", "新幹線"]) {
        let clause = text.trim_end_matches('。');
        for verb in ["止まりません", "停まりません"] {
            let Some(before) = clause.strip_suffix(verb) else {
                continue;
            };
            let station = before
                .strip_suffix(['は', 'も'])
                .unwrap_or(before)
                .strip_suffix(['に', 'で']);
            if station.is_some_and(|s| {
                s.ends_with('駅') || s.ends_with("停留所") || s.ends_with("バス停")
            }) {
                add(verb, "不停靠");
            }
        }
    }
    if text.contains("この先")
        && has(&[
            "通り抜け",
            "通行止め",
            "進入禁止",
            "行き止まり",
            "工事中",
            "横断歩道",
            "一方通行",
            "右折",
            "左折",
        ])
    {
        add("この先", "前方");
    }
    if text.contains("日時")
        && !text.contains("日時計")
        && has(&[
            "予約",
            "会議",
            "開催",
            "面接",
            "日時を",
            "日時だけ",
            "配達",
            "日時の変更",
        ])
    {
        add("日時", "日期和时间");
    }
    if text.contains("荷物")
        && has(&["お預かり", "預けて", "預ける"])
        && !has(&["配達", "宅配", "配送", "発送", "不在票", "運送"])
    {
        if text.contains("お預かり") {
            add("お預かり", "寄存");
        }
        add("荷物", "行李");
        if text.contains("チェックイン") && has(&["ホテル", "宿泊", "旅館", "部屋"])
        {
            add("チェックイン", "办理入住");
        }
    }
    if text.contains("延長")
        && has(&["借りた本", "本の返却", "本は延長", "本を延長", "図書の貸出"])
        && has(&["図書", "返却期限", "貸出", "借りた"])
        && !has(&["開館", "営業時間", "閉館"])
    {
        if text.contains("返却期限") {
            add("返却期限", "归还期限");
        }
        add("延長", "续借");
    }
    if text.contains("横断歩道") {
        add("横断歩道", "人行横道");
    }
    if text.contains("急行")
        && !has(&["準急行", "急行する", "急行した"])
        && has(&["駅", "停車", "停まり", "止まり"])
    {
        add("急行", "急行列车");
    }
    if text.contains("最大") && has(&["利用", "同時", "接続", "登録", "保存", "購入"])
    {
        static CAP: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"最大([1-9][0-9]{0,3})(台|件|人|枚|個)").unwrap());
        if let Some(c) = CAP.captures(text) {
            let unit = match &c[2] {
                "枚" => "张",
                "個" => "个",
                v => v,
            };
            add(&c[0], &format!("最多{}{unit}", &c[1]));
        }
    }
    if text.contains("急いでいる") && has(&["わけで", "とき", "時でも"]) {
        add("急いでいる", "赶时间");
    }
    if text.contains("だけお願いします")
        && has(&["コーヒー", "ミルク", "紅茶", "砂糖", "お茶", "お水", "牛乳"])
    {
        add("だけお願いします", "只要");
    }
    for (k, v) in [
        ("マウスの右ボタン", "鼠标右键"),
        ("マウスの左ボタン", "鼠标左键"),
        ("取り消せません", "无法撤销"),
        ("上書き", "覆盖"),
        ("ショートカットキー", "快捷键"),
        ("フォルダー", "文件夹"),
        ("フォルダ", "文件夹"),
        ("ご注文", "订单"),
        ("営業時間", "营业时间"),
        ("営業日", "工作日"),
        ("前日までに", "最迟在前一天"),
        ("確定しません", "不会确认"),
        ("送料無料", "免运费"),
        ("送料", "运费"),
        ("品切れ", "缺货"),
        ("電池", "电池"),
        ("未読", "未读"),
    ] {
        if text.contains(k) {
            add(k, v);
        }
    }
    if text.contains("番線")
        && (text.contains("電車") || text.contains("列車") || text.contains("発車"))
    {
        static PLATFORM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"([0-9]{1,3})番線").unwrap());
        for c in PLATFORM.captures_iter(text) {
            add(&c[0], &format!("{}号站台", &c[1]));
        }
    }
    if text.contains("未満") || text.contains("以上") || text.contains("以下") {
        static BOUND: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"([0-9]+(?:[,.][0-9]+)*)(歳|人|文字|円|件|台|日|分|時間)(以上|以下|未満)")
                .unwrap()
        });
        for c in BOUND.captures_iter(text) {
            let unit = match &c[2] {
                "歳" => "岁",
                "人" => "人",
                "文字" => "个字符",
                "円" => "日元",
                "件" => "件",
                "台" => "台",
                "日" => "天",
                "分" => "分钟",
                "時間" => "小时",
                _ => continue,
            };
            let sense = match &c[3] {
                "以上" => "至少",
                "以下" => "不超过",
                "未満" if unit == "岁" => "未满",
                _ => "不足",
            };
            add(&c[0], &format!("{sense}{}{unit}", &c[1]));
        }
    }
}

// A conversational register helps distinguish a comparison from a start
// date and a train count from a car number. Leave formal notices alone.
pub(super) fn casual_comparison(text: &str) -> bool {
    if [
        "らしい",
        "かもしれ",
        "そうです",
        "により",
        "よりお知らせ",
        "より開始",
        "より受付",
    ]
    .iter()
    .any(|p| text.contains(p))
    {
        return false;
    }
    [
        "連絡が遅くなっ",
        "返信が遅くなっ",
        "返事が遅くなっ",
        "一本早い",
        "一本遅い",
    ]
    .iter()
    .any(|p| text.contains(p))
        || (text.contains("より")
            && [
                "ずっと",
                "いつもより",
                "普段より",
                "以前より",
                "前より",
                "思ったより",
                "よりも",
                "より少し",
                "より早",
                "より遅",
                "より涼",
                "より暖",
                "より寒",
            ]
            .iter()
            .any(|p| text.contains(p)))
        || (text.contains("急行") && text.contains("駅") && text.contains("止ま"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn comparison_style_is_not_used_for_an_announcement() {
        for text in [
            "昨日よりずっと涼しいです。",
            "いつもより一本早い電車に乗りました。",
            "返信が遅くなってごめん。",
        ] {
            assert!(super::casual_comparison(text));
        }
        for text in [
            "明日より受付を開始します。",
            "工事により少し遅れます。",
            "以前より安いらしいです。",
        ] {
            assert!(!super::casual_comparison(text));
        }
    }
    use super::*;
    use crate::{
        config::Config,
        translate::{acceptable, foreign, known, terms, values},
    };

    #[test]
    fn directions_at_ticket_gates_and_bill_requests() {
        for (s, t) in [
            ("改札口を出ずにお乗り換えください。", "换乘时请勿出闸。"),
            ("改札を出ないで乗換えてください", "换乘时请勿出闸"),
            ("改札を出てから乗り換えてください。", "请先出闸再换乘。"),
            ("お支払いは一括でお願いします。", "请一次性付款。"),
            ("会計を別々にしてください。", "请分开结账。"),
            (
                "宿泊費には含まれていないわけではありません。",
                "并不是没算在住宿费里。",
            ),
        ] {
            assert_eq!(notice(s).as_deref(), Some(t));
        }
        for s in [
            "会計は別々にできますか。",
            "改札を出て右に曲がってください。",
            "料金には含まれていないわけではないのですか。",
        ] {
            assert_eq!(notice(s), None);
        }
        let cfg = Config {
            glossary: "改札=检票口".into(),
            ..Default::default()
        };
        assert_eq!(known("改札を出ずに乗り換えてください。", &cfg), None);
    }
    #[test]
    fn fee_notices_preserve_the_item_and_do_not_require_a_translated_particle() {
        let mut cfg = Config::default();
        for (src, expected) in [
            ("送料は含まれていません。", "不含运费。"),
            ("消費税が含まれておりません", "不含消费税"),
            ("手数料は含まれない。", "不含手续费。"),
            ("夕食は含まれません。", "不含晚餐。"),
        ] {
            assert_eq!(known(src, &cfg).as_deref(), Some(expected));
        }
        for src in [
            "送料は含まれています。",
            "手数料は含まれないのですか？",
            "朝食が含まれないわけではありません。",
            "交通費は料金に含まれません。",
            "朝食は含まれますが、夕食は含まれません。",
            "送料も含まれません。",
        ] {
            assert!(notice(src).is_none());
        }
        let src = "送料は含まれていません。";
        cfg.glossary = "送料=邮费".into();
        assert_eq!(known(src, &cfg), None);
        let refs = terms(src, &cfg.glossary);
        assert!(acceptable(src, "不包含邮费。", &refs));
        assert!(acceptable(src, "邮费不包含。", &refs));
        assert!(!acceptable(src, "包含邮费。", &refs));
        assert!(!acceptable(src, "不包含。", &refs));
        assert!(!acceptable(src, "不包含运费。", &refs));
    }
    #[test]
    fn negative_inclusion_cannot_be_rendered_as_already_included() {
        for s in [
            "税金は代金に含まれておりません。",
            "昼食は料金に含まれません。",
            "料金に送料は含まれていません。",
        ] {
            assert!(!acceptable(s, "费用已经包含在内。", &[]));
            assert!(acceptable(s, "费用不包含在内。", &[]));
            assert!(terms(s, "").iter().any(|(_, v)| v == "不包含"));
        }
        for t in [
            "料金に税金は含まれています。",
            "料金には含まれていないわけではありません。",
            "送料は含まれないのですか？",
            "朝食は含まれますが、昼食は含まれません。",
        ] {
            assert!(excluded(t).is_none());
        }
        assert!(!terms("朝食は料金に含まれません。", "含まれません=不包括")
            .iter()
            .any(|(_, v)| v == "不包含"));
    }
    #[test]
    fn skipping_a_transit_stop_does_not_mean_failing_to_stop_safely() {
        let original = "特急は次の駅に停まりません。";
        let refs = terms(original, "");
        assert!(acceptable(original, "特快列车不会在下一站停靠。", &refs));
        assert!(acceptable(original, "特快列车不会在下一站停下来。", &refs));
        assert!(acceptable(original, "特快列车在下一站不停。", &refs));
        assert!(!acceptable(original, "特快列车在下一站停下来。", &refs));
        assert!(!acceptable(original, "特快列车不是在下一站停靠。", &refs));
        assert!(!acceptable(original, "特快列车会在下一站停靠。", &refs));
        assert!(!acceptable(original, "列车不会在下一站停稳。", &refs));
        assert!(!negative_stop("列车不会在下一站不停靠。"));
        for src in [
            "特急列車はこの駅には止まりません。",
            "次のバスは中央停留所で停まりません。",
            "この電車は大宮駅に止まりません。",
        ] {
            assert!(terms(src, "").iter().any(|(_, v)| v == "不停靠"));
        }
        for src in [
            "駅で待っていますが雨が止まりません。",
            "バスの中で咳が止まりません。",
            "急行は次の駅に止まります。",
            "バスは駅には止まりませんか。",
        ] {
            assert!(!terms(src, "").iter().any(|(_, v)| v == "不停靠"));
        }
        let custom = terms("電車は駅には止まりません。", "止まりません=不停车");
        assert!(custom.iter().any(|(_, v)| v == "不停车"));
        assert!(!custom.iter().any(|(_, v)| v == "不停靠"));
    }
    #[test]
    fn dismount_signs_do_not_instruct_riders_to_get_back_on() {
        assert_eq!(
            notice("この先は自転車から降りてください。").as_deref(),
            Some("从这里起，请从自行车上下来。")
        );
        assert!(notice("自転車を降りないでください。").is_none());
        assert!(notice("自転車を降りてくださいと言われました。").is_none());
    }
    #[test]
    fn directions_are_not_time_references() {
        assert!(terms("この先は通行止めです。", "").contains(&("この先".into(), "前方".into())));
        assert!(!terms("この先どうすればいいですか。", "")
            .iter()
            .any(|(_, v)| v == "前方"));
    }
    #[test]
    fn whole_controls_respect_source_language_and_overrides() {
        let mut cfg = Config::default();
        assert_eq!(known("注文履歴", &cfg).as_deref(), Some("订单记录"));
        assert_eq!(known("ログ アウト", &cfg).as_deref(), Some("退出登录"));
        for text in ["送信", "再生", "印刷", "设置", "保存中", "请再试一次"] {
            assert!(!foreign(text, 0), "{text}");
            assert_eq!(known(text, &cfg).as_deref(), Some(text));
        }
        assert_eq!(label("カートに入れる前に", false), None);
        assert_eq!(label("アカウント\n設定", true), None);
        cfg.lang = 2;
        assert_eq!(known("再生", &cfg).as_deref(), Some("播放"));
        assert_eq!(known("送信", &cfg).as_deref(), Some("发送"));
        cfg.glossary = "再生=重新播放\n注文履歴=我的订单\n送料=邮费".into();
        assert_eq!(known("再生", &cfg).as_deref(), Some("重新播放"));
        assert_eq!(known("注文履歴", &cfg).as_deref(), Some("我的订单"));
        assert_eq!(known("900円以上で送料無料", &cfg), None);
        cfg.lang = 1;
        assert_eq!(known("ダウンロード", &cfg).as_deref(), Some("ダウンロード"));
    }

    #[test]
    fn japanese_counters_and_shop_notices_do_not_capture_ordinary_prose() {
        use crate::{
            config::Config,
            translate::{foreign, known, terms},
        };
        let cfg = Config::default();
        for (s, t) in [
            ("獲得経験値：1,250", "获得经验值：1,250"),
            ("経験値: ＋５９", "经验值：＋５９"),
            ("攻撃力： +48", "攻击力：+48"),
            ("所持金が足りません。", "持有金额不足。"),
            (
                "お釣りをお取り忘れのないようご注意ください。",
                "请别忘了取走找零。",
            ),
            ("レシートのお取り忘れなく！", "请别忘了取走小票！"),
            (
                "この効果は最大3回まで重複します。",
                "该效果最多可叠加 3 次。",
            ),
        ] {
            assert!(foreign(s, 0));
            assert_eq!(known(s, &cfg).as_deref(), Some(t), "{s}");
        }
        for s in [
            "攻击力：100",
            "经验值：200",
            "余额：99",
            "獲得経験値：1,2",
            "経験値：5 请确认",
        ] {
            assert!(!foreign(s, 0), "{s}");
        }
        assert!(!foreign("獲得経験値：125", 1));
        for s in [
            "明日釣りに行きたい。",
            "釣り道具を忘れずに。",
            "お釣りはいりません。",
        ] {
            assert!(!terms(s, "").iter().any(|(_, v)| v == "找零"));
            assert!(notice(s).is_none());
        }
        assert!(terms("お釣りは100円です。", "お釣り=零钱")
            .iter()
            .any(|(k, v)| k == "お釣り" && v == "零钱"));
    }

    #[test]
    fn quantities_keep_classifier_person_price_and_strict_boundary() {
        for (s, t) in [
            ("この商品はお一人様３点までです。", "此商品每人限购 3 件。"),
            (
                "お一人様につき3点までご購入いただけます。",
                "每人最多可购买 3 件。",
            ),
            (
                "パスワードは8文字以上16文字以内で入力してください。",
                "密码至少要有 8 个字符，最多 16 个字符。",
            ),
            (
                "ニックネームは２文字以上８文字未満です。",
                "昵称至少要有 2 个字符，少于 8 个字符。",
            ),
            ("お一人様につき4冊まで", "每人限 4 册"),
            ("1回あたり8枚まで購入可能です。", "每次最多可购买 8 张。"),
            ("3歳未満のお子さまは無料です。", "未满 3 岁的儿童免费。"),
            ("6歳以下は無料", "6 岁及以下者免费"),
            (
                "1,234,567円以上のご購入で送料が無料です。",
                "满 1,234,567 日元免运费。",
            ),
        ] {
            assert_eq!(quantity(s).as_deref(), Some(t), "{s}");
        }
        for s in [
            "1人1個は無料",
            "4歳以上は無料",
            "2歳以下は無料ではありません",
            "5.000円以上で送料無料",
            "4,00円以上で送料無料",
            "1000円未満で送料無料",
            "500円以上で送料無料（離島を除く）",
            "1回につき4点まで購入できません。",
            "パスワードは16文字以上8文字以内です。",
            "パスワードは8文字以上8文字未満です。",
            "ユーザー名は8文字以上15文字以内で入力しないでください。",
            "この効果は最大5回まで重複しません。",
            "この商品はお一人様3点までです。ただし会員は除きます。",
        ] {
            assert_eq!(quantity(s), None, "{s}");
        }
    }

    #[test]
    fn directions_and_almost_missing_a_train() {
        for (input, expected) in [
            (
                "最初の交差点を左に曲がってください。",
                "请在第一个路口左转。",
            ),
            ("この角で右へ曲がってください", "请在这个拐角右转"),
            (
                "危うく終電に乗り遅れるところでした。",
                "差点没赶上末班电车。",
            ),
            (
                "もう少しでバスに乗り遅れるところだった！",
                "差点没赶上公交车！",
            ),
            ("受付締切は出発の30分前です。", "出发前30分钟停止受理。"),
            (
                "会議は午後8時の5分後に始まります。",
                "会议将于晚上8点后5分钟开始。",
            ),
        ] {
            assert_eq!(notice(input).as_deref(), Some(expected));
        }
        for input in [
            "電車に乗り遅れました。",
            "次の角を右に曲がらないでください。",
            "受付は閉園の10分後です。",
            "開場は午前9時の15分前に開始ます。",
            "最終受付は閉館の15分前ではありません。",
        ] {
            assert!(notice(input).is_none(), "{input}");
        }
    }
    #[test]
    fn relative_minutes_are_not_part_of_the_hour() {
        assert_eq!(
            notice("会議は午前9時の15分前に始まります。").as_deref(),
            Some("会议将于上午9点前15分钟开始。")
        );
        assert_eq!(
            notice("受付は午後5時の10分前に終了します。").as_deref(),
            Some("受理将于下午5点前10分钟结束。")
        );
        for s in [
            "受付は午後5時10分に終了します。",
            "会議は午後4時の5分前に終了しますか。",
            "受付は午後15時の10分前に終了します。",
            "受付は午後5時の10分前に終了しません。",
        ] {
            assert!(notice(s).is_none(), "{s}");
        }
        assert_eq!(
            notice("氷を入れないで、お水だけお願いします。").as_deref(),
            Some("请不要加冰块，只要水。")
        );
        assert!(notice("牛乳を入れずに、ミルクだけお願いします。").is_none());
    }
    #[test]
    fn single_bound_can_move_but_neither_role_nor_value_can_change() {
        let src = "最大8台の端末で同時に利用できます。";
        assert!(acceptable(src, "最多可同时使用8台设备。", &[]));
        for t in [
            "至少可同时使用8台设备。",
            "最多可同时使用9台设备。",
            "同时使用8台设备。",
            "最多8台，至少1台。",
        ] {
            assert!(!acceptable(src, t, &[]), "{t}");
        }
        assert!(!acceptable(
            "最小2台、最大8台までです。",
            "最小8台、最大2台。",
            &[]
        ));
        assert!(!acceptable(
            "Maximum 8 devices.",
            "最多可使用8台设备。",
            &[]
        ));
        assert_eq!(
            values("午前8時から午後6時まで"),
            values("从上午8点到下午6点")
        );
        assert_ne!(values("午後4時30分"), values("上午4点30分"));
        assert_ne!(values("5,000円"), values("5.000円"));
    }

    #[test]
    fn schedules_luggage_and_library_context_exclude_false_friends() {
        for (sentence, term, meaning) in [
            ("会議の日時を確認してください。", "日時", "日期和时间"),
            ("手荷物は駅でお預かりします。", "お預かり", "寄存"),
            ("図書館で借りた本を延長したい。", "延長", "续借"),
            ("急いでいるときはお知らせください。", "急いでいる", "赶时间"),
            ("紅茶だけお願いします。", "だけお願いします", "只要"),
        ] {
            assert!(terms(sentence, "").contains(&(term.into(), meaning.into())));
            assert!(!terms(sentence, &format!("{term}=用户指定"))
                .iter()
                .any(|(_, v)| v == meaning));
        }
        for text in [
            "会議の後で日時計を見ました。",
            "宅配便の荷物をお預かりしています。",
            "図書館では開館時間を延長しています。",
            "支払いを延長できますか。",
            "メールの確認だけお願いします。",
        ] {
            assert!(
                !terms(text, "").iter().any(|(_, v)| matches!(
                    v.as_str(),
                    "日期和时间" | "寄存" | "行李" | "续借" | "只要"
                )),
                "{text}"
            );
        }
    }

    #[test]
    fn hints_require_context_and_explicit_terms_take_precedence() {
        let station = terms("電車は13番線から発車します。", "");
        assert!(station.contains(&("13番線".into(), "13号站台".into())));
        assert!(!terms("13番線を確認。", "")
            .iter()
            .any(|(_, v)| v.contains("站台")));
        let user = terms("次の電車は13番線です。", "13番線=指定站台");
        assert!(user.contains(&("13番線".into(), "指定站台".into())));
        assert!(!user.iter().any(|(_, v)| v == "13号站台"));
    }
}
