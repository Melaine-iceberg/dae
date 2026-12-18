//! Chinese Pinyin lookup and prefix/query matching for type-ahead, instant
//! filtering, and Command Palette search.
//!
//! Uses a static Unicode CJK Unified Ideographs (`U+4E00..=U+9FFF`) syllable
//! table paired with common polyphonic character overrides and `ü` (`v`/`u`)
//! normalization.

use crate::pinyin_data::{HAN_PINYIN_INDEX, SYLLABLES};

const CJK_START: u32 = 0x4E00;
const CJK_END: u32 = 0x9FFF;

/// Common polyphonic Hanzi overrides (strictly sorted by `char` for binary search).
/// Primary and common secondary readings ensure phrases like `重命名`, `音乐`,
/// `银行`, `长城`, `绿色` match all expected Pinyin spellings and initials.
const POLYPHONIC: &[(char, &[&str])] = &[
    ('丁', &["ding", "zheng"]),
    ('万', &["wan", "mo"]),
    ('与', &["yu"]),
    ('且', &["qie", "ju"]),
    ('乐', &["le", "yue"]),
    ('乘', &["cheng", "sheng"]),
    ('乾', &["qian", "gan"]),
    ('了', &["liao", "le"]),
    ('予', &["yu"]),
    ('亲', &["qin", "qing"]),
    ('什', &["shen", "shi"]),
    ('仇', &["chou", "qiu"]),
    ('会', &["hui", "kuai"]),
    ('传', &["chuan", "zhuan"]),
    ('伯', &["bo", "bai"]),
    ('似', &["si", "shi"]),
    ('位', &["wei"]),
    ('便', &["bian", "pian"]),
    ('倒', &["dao"]),
    ('假', &["jia"]),
    ('偏', &["pian"]),
    ('做', &["zuo"]),
    ('冯', &["feng", "ping"]),
    ('创', &["chuang"]),
    ('别', &["bie"]),
    ('券', &["quan", "xuan"]),
    ('刹', &["sha", "cha"]),
    ('劈', &["pi"]),
    ('劲', &["jin", "jing"]),
    ('区', &["qu", "ou"]),
    ('单', &["dan", "shan", "chan"]),
    ('占', &["zhan"]),
    ('卡', &["ka", "qia"]),
    ('卷', &["juan"]),
    ('参', &["can", "shen", "cen"]),
    ('号', &["hao"]),
    ('吐', &["tu"]),
    ('吓', &["xia", "he"]),
    ('和', &["he", "huo", "hu"]),
    ('咱', &["zan", "za"]),
    ('哄', &["hong"]),
    ('啊', &["a"]),
    ('啥', &["sha"]),
    ('圈', &["quan", "juan"]),
    ('埋', &["mai", "man"]),
    ('塞', &["sai", "se"]),
    ('壳', &["ke", "qiao"]),
    ('处', &["chu"]),
    ('奇', &["qi", "ji"]),
    ('奔', &["ben"]),
    ('好', &["hao"]),
    ('宁', &["ning"]),
    ('宿', &["su", "xiu"]),
    ('将', &["jiang", "qiang"]),
    ('少', &["shao"]),
    ('差', &["cha", "chai", "ci"]),
    ('干', &["gan"]),
    ('广', &["guang", "an"]),
    ('应', &["ying"]),
    ('度', &["du", "duo"]),
    ('弹', &["tan", "dan"]),
    ('强', &["qiang", "jiang"]),
    ('当', &["dang"]),
    ('得', &["de", "dei"]),
    ('恶', &["e", "wu"]),
    ('折', &["zhe", "she"]),
    ('担', &["dan"]),
    ('拓', &["tuo", "ta"]),
    ('择', &["ze", "zhai"]),
    ('挑', &["tiao"]),
    ('散', &["san"]),
    ('数', &["shu", "shuo"]),
    ('更', &["geng"]),
    ('曾', &["ceng", "zeng"]),
    ('朝', &["chao", "zhao"]),
    ('朴', &["pu", "piao", "po"]),
    ('柏', &["bai", "bo"]),
    ('校', &["xiao", "jiao"]),
    ('核', &["he", "hu"]),
    ('模', &["mo", "mu"]),
    ('横', &["heng"]),
    ('正', &["zheng"]),
    ('没', &["mei", "mo"]),
    ('泊', &["bo", "po"]),
    ('泡', &["pao"]),
    ('测', &["ce"]),
    ('济', &["ji"]),
    ('涌', &["yong", "chong"]),
    ('涨', &["zhang"]),
    ('澄', &["cheng", "deng"]),
    ('炮', &["pao", "bao"]),
    ('片', &["pian"]),
    ('率', &["lv", "lu", "shuai"]),
    ('王', &["wang"]),
    ('瓜', &["gua"]),
    ('甚', &["shen"]),
    ('畜', &["chu", "xu"]),
    ('盛', &["sheng", "cheng"]),
    ('相', &["xiang"]),
    ('省', &["sheng", "xing"]),
    ('看', &["kan"]),
    ('着', &["zhao", "zhe", "zhuo"]),
    ('石', &["shi", "dan"]),
    ('种', &["zhong", "chong"]),
    ('秘', &["mi", "bi"]),
    ('称', &["cheng", "chen"]),
    ('空', &["kong"]),
    ('粘', &["zhan", "nian"]),
    ('系', &["xi", "ji"]),
    ('累', &["lei"]),
    ('繁', &["fan", "po"]),
    ('结', &["jie"]),
    ('给', &["gei", "ji"]),
    ('绿', &["lv", "lu"]),
    ('缝', &["feng"]),
    ('薄', &["bao", "bo"]),
    ('藏', &["cang", "zang"]),
    ('行', &["xing", "hang"]),
    ('角', &["jiao", "jue"]),
    ('解', &["jie", "xie"]),
    ('识', &["shi", "zhi"]),
    ('说', &["shuo", "shui"]),
    ('读', &["du", "dou"]),
    ('调', &["tiao", "diao"]),
    ('贾', &["jia", "gu"]),
    ('转', &["zhuan"]),
    ('载', &["zai"]),
    ('还', &["hai", "huan"]),
    ('重', &["chong", "zhong"]),
    ('量', &["liang"]),
    ('长', &["chang", "zhang"]),
    ('间', &["jian"]),
    ('降', &["jiang", "xiang"]),
    ('难', &["nan"]),
    ('露', &["lu", "lou"]),
    ('靡', &["mi"]),
    ('鲜', &["xian"]),
];

/// Returns the primary Pinyin syllable (lowercase ASCII; `ü` normalized to `v`)
/// for a CJK Unified Ideograph in `U+4E00..=U+9FFF`, if present.
pub fn primary_syllable(ch: char) -> Option<&'static str> {
    let cp = ch as u32;
    if !(CJK_START..=CJK_END).contains(&cp) {
        return None;
    }
    let idx = HAN_PINYIN_INDEX[(cp - CJK_START) as usize] as usize;
    let syl = SYLLABLES[idx];
    (!syl.is_empty()).then_some(syl)
}

/// Pushes all candidate Pinyin syllables for `ch` into `out` (returns `true` if
/// `ch` is a Hanzi with at least one known reading).
fn push_syllables(ch: char, out: &mut Vec<&'static str>) -> bool {
    out.clear();
    if let Ok(pos) = POLYPHONIC.binary_search_by_key(&ch, |(key, _)| *key) {
        for &syl in POLYPHONIC[pos].1 {
            if !out.contains(&syl) {
                out.push(syl);
            }
        }
    }
    if let Some(primary) = primary_syllable(ch)
        && !out.contains(&primary)
    {
        out.push(primary);
    }
    // Accept both `lv`/`lu`, `nv`/`nu`, `lve`/`lue`, `nve`/`nue`.
    let base_len = out.len();
    for index in 0..base_len {
        match out[index] {
            "lv" if !out.contains(&"lu") => out.push("lu"),
            "lve" if !out.contains(&"lue") => out.push("lue"),
            "nv" if !out.contains(&"nu") => out.push("nu"),
            "nve" if !out.contains(&"nue") => out.push("nue"),
            "lu" if !out.contains(&"lv") => {}
            _ => {}
        }
    }
    !out.is_empty()
}

/// Whether `ch` can consume the first byte of an ASCII needle at the start
/// of a match. Cheap rejection avoids allocating the DP tables for the many
/// starts whose first character cannot possibly match.
fn first_char_can_start(ch: char, first: u8) -> bool {
    if ch.is_ascii() {
        return ch.to_ascii_lowercase() as u8 == first;
    }
    let mut has_syllable = false;
    if let Ok(pos) = POLYPHONIC.binary_search_by_key(&ch, |(key, _)| *key) {
        has_syllable = true;
        if POLYPHONIC[pos]
            .1
            .iter()
            .any(|syl| syl.as_bytes()[0] == first)
        {
            return true;
        }
    }
    if let Some(primary) = primary_syllable(ch) {
        has_syllable = true;
        if primary.as_bytes()[0] == first {
            return true;
        }
    }
    if has_syllable {
        return false;
    }
    // Non-Hanzi non-ASCII literal: only a lowercase expansion that starts with
    // an ASCII byte can match the ASCII needle.
    matches!(ch.to_lowercase().next(), Some(lower) if lower.is_ascii() && lower as u8 == first)
}

/// Core DP/backtracking matcher over `chars[ci..]` matching `needle[ni..]`.
///
/// Each Hanzi may consume either:
/// - its single initial character (`syl.as_bytes()[0]`), OR
/// - its complete syllable (`syl`), OR
/// - any non-empty prefix of `syl` if that consumes the remainder of `needle`.
///
/// Non-Hanzi characters must match their lowercase representation verbatim.
fn match_chars_from(chars: &[char], start_char: usize, needle: &[u8]) -> bool {
    let n = chars.len() - start_char;
    let m = needle.len();
    if m == 0 {
        return true;
    }
    if n == 0 {
        return false;
    }
    if !first_char_can_start(chars[start_char], needle[0]) {
        return false;
    }

    // Memoize failed `(offset, ni)` states to guarantee O(n * m) worst-case time.
    let stride = m + 1;
    let mut visited = vec![false; (n + 1) * stride];
    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(16);
    stack.push((0, 0));

    let mut syl_buf: Vec<&'static str> = Vec::with_capacity(4);
    let mut utf8_buf = [0u8; 8];

    while let Some((ci, ni)) = stack.pop() {
        if ni == m {
            return true;
        }
        if ci >= n {
            continue;
        }
        let state = ci * stride + ni;
        if visited[state] {
            continue;
        }
        visited[state] = true;

        let ch = chars[start_char + ci];
        if push_syllables(ch, &mut syl_buf) {
            let remaining = &needle[ni..];
            for &syl in &syl_buf {
                let sb = syl.as_bytes();
                if sb.is_empty() || sb[0] != remaining[0] {
                    continue;
                }
                // Option 1: initial letter only -> advance 1 byte and move to next char.
                if ni + 1 == m {
                    return true;
                }
                stack.push((ci + 1, ni + 1));

                // Option 2: complete syllable (if remaining starts with `sb`).
                if sb.len() > 1 && remaining.len() >= sb.len() && &remaining[..sb.len()] == sb {
                    if ni + sb.len() == m {
                        return true;
                    }
                    stack.push((ci + 1, ni + sb.len()));
                }

                // Option 3: partial syllable prefix right at the end of `needle`
                // (e.g. `wen` or `wend` -> `wen` + `d`, or `xia` for `项`).
                if remaining.len() > 1 && remaining.len() < sb.len() && sb.starts_with(remaining) {
                    return true;
                }
            }
            continue;
        }

        // Literal character match (full Unicode lowercase matching `str::to_lowercase` / JS `toLowerCase`).
        if ch.is_ascii() {
            let lowered = ch.to_ascii_lowercase() as u8;
            if needle[ni] == lowered {
                stack.push((ci + 1, ni + 1));
            }
        } else {
            let mut offset = 0usize;
            let mut full_match = true;
            for lower_ch in ch.to_lowercase() {
                let enc = lower_ch.encode_utf8(&mut utf8_buf).as_bytes();
                if needle[ni + offset..].starts_with(enc) {
                    offset += enc.len();
                    if ni + offset == m {
                        return true;
                    }
                } else {
                    full_match = false;
                    break;
                }
            }
            if full_match && offset > 0 {
                stack.push((ci + 1, ni + offset));
            }
        }
    }

    false
}

/// Case-insensitive substring check matching literal Unicode or ASCII text.
fn literal_contains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let h = haystack.as_bytes();
        let ned = needle.as_bytes();
        if h.len() < ned.len() {
            return false;
        }
        return h.windows(ned.len()).any(|w| w.eq_ignore_ascii_case(ned));
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Prefix match used for type-ahead jumping (`FileList`, `FileGrid`, `ColumnView`).
///
/// Matches literal prefixes (`folded_starts_with`) as well as Chinese Pinyin
/// initials (`wd` -> `文档`) and mixed/partial syllables (`wend` -> `文档`,
/// `2026xm` -> `2026项目`).
pub fn matches_prefix(name: &str, needle: &str) -> bool {
    let needle = needle.trim_matches('\0');
    if needle.is_empty() {
        return true;
    }
    if name.is_ascii() && needle.is_ascii() {
        if name.len() < needle.len() {
            return false;
        }
        if name.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle.as_bytes()) {
            return true;
        }
        // An all-ASCII name has no Hanzi for the Pinyin matcher to match.
        return false;
    }
    let lowered_needle = needle.to_lowercase();
    if name.to_lowercase().starts_with(&lowered_needle) {
        return true;
    }
    if !lowered_needle.is_ascii() {
        return false;
    }
    let chars: Vec<char> = name.chars().collect();
    match_chars_from(&chars, 0, lowered_needle.as_bytes())
}

/// Instant filter and search query matcher supporting literal substrings,
/// whitespace-separated AND terms, and Chinese Pinyin full/initial matching at
/// any character position in `haystack`.
pub fn matches_query(haystack: &str, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut chars_cache: Option<Vec<char>> = None;
    for token in trimmed.split_whitespace() {
        if literal_contains(haystack, token) {
            continue;
        }
        // An all-ASCII haystack has no Hanzi. Every token can then only match
        // literally, which `literal_contains` already ruled out.
        if haystack.is_ascii() {
            return false;
        }
        let lowered = token.to_ascii_lowercase();
        if !lowered.is_ascii() || lowered.is_empty() {
            return false;
        }
        let chars = chars_cache.get_or_insert_with(|| haystack.chars().collect());
        let nb = lowered.as_bytes();
        let matched = (0..chars.len()).any(|start| match_chars_from(chars, start, nb));
        if !matched {
            return false;
        }
    }
    true
}

/// Generates space-separated lowercase Pinyin search keywords (full syllables
/// without spaces + initials string) for Command Palette fuzzy matching.
pub fn search_keywords(text: &str) -> String {
    let mut full = String::new();
    let mut initials = String::new();
    let mut alt_full = String::new();
    let mut alt_initials = String::new();
    let mut has_han = false;
    let mut has_alt = false;
    let mut buf = Vec::with_capacity(4);

    for ch in text.chars() {
        if push_syllables(ch, &mut buf) {
            has_han = true;
            let primary = buf[0];
            full.push_str(primary);
            if let Some(first) = primary.chars().next() {
                initials.push(first);
            }
            if buf.len() > 1 {
                has_alt = true;
                alt_full.push_str(buf[1]);
                if let Some(first) = buf[1].chars().next() {
                    alt_initials.push(first);
                }
            } else {
                alt_full.push_str(primary);
                if let Some(first) = primary.chars().next() {
                    alt_initials.push(first);
                }
            }
        } else if ch.is_ascii_alphanumeric() {
            let lc = ch.to_ascii_lowercase();
            full.push(lc);
            initials.push(lc);
            alt_full.push(lc);
            alt_initials.push(lc);
        }
    }

    if !has_han {
        return String::new();
    }
    let mut result = format!("{full} {initials}");
    if has_alt {
        if alt_full != full {
            result.push(' ');
            result.push_str(&alt_full);
        }
        if alt_initials != initials {
            result.push(' ');
            result.push_str(&alt_initials);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyphonic_table_is_sorted() {
        assert!(POLYPHONIC.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn matches_chinese_pinyin_initials_and_full_prefixes() {
        assert!(matches_prefix("文档", "w"));
        assert!(matches_prefix("文档", "wd"));
        assert!(matches_prefix("文档", "wend"));
        assert!(matches_prefix("文档", "wendang"));
        assert!(matches_prefix("文档", "wda"));
        assert!(matches_prefix("项目笔记", "xm"));
        assert!(matches_prefix("项目笔记", "xmbj"));
        assert!(matches_prefix("项目笔记", "xiangmu"));
        assert!(matches_prefix("2026工作报告", "2026gz"));
        assert!(!matches_prefix("项目笔记", "xms"));
        assert!(!matches_prefix("文档", "bj"));
    }

    #[test]
    fn supports_polyphonic_and_umlaut_readings() {
        assert!(matches_prefix("重命名", "cmm"));
        assert!(matches_prefix("重命名", "zmm"));
        assert!(matches_prefix("音乐", "yy"));
        assert!(matches_prefix("音乐", "yl"));
        assert!(matches_prefix("绿茶", "lc"));
        assert!(matches_prefix("绿茶", "lvcha"));
        assert!(matches_prefix("绿茶", "lucha"));
        assert!(matches_prefix("銀行", "yh"));
    }

    #[test]
    fn matches_substring_and_multi_token_pinyin_queries() {
        assert!(matches_query("个人文档.docx", "wd"));
        assert!(matches_query("个人文档.docx", "grwd"));
        assert!(matches_query("2026_项目总结_final.pdf", "2026 xmzj"));
        assert!(matches_query("2026_项目总结_final.pdf", "pdf"));
        assert!(!matches_query("个人文档.docx", "gr xm"));
        // ASCII haystacks cannot gain a Pinyin match after the literal miss,
        // while non-ASCII literal folding still works.
        assert!(!matches_query("Bundle-00001.txt", "asset-"));
        assert!(matches_query("README.md", "readme"));
        assert!(matches_query("Éclair.txt", "éclair"));
        assert!(matches_query("重命名", "cmm"));
        assert!(matches_query("重命名", "zmm"));
    }

    #[test]
    fn search_keywords_includes_full_and_initials() {
        let kw = search_keywords("新建文件夹");
        assert!(kw.contains("xinjianwenjianjia"));
        assert!(kw.contains("xjwjj"));
        assert_eq!(search_keywords("plain-ascii"), "");
    }
}
