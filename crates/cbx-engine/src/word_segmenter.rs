#![forbid(unsafe_code)]

//! Pure offline lexical word segmentation and smart mixed-script token concatenation
//! for interactive token chip selection.

use cbx_domain::{
    ExplodedWordResult, ExplodedWordToken, WordExplodeJoinMode, WordExplodeMode, WordTokenKind,
};

/// Hard UTF-8 input byte ceiling (`16 KiB`) preventing UI layout stalls on multi-megabyte clips.
pub const MAX_WORD_EXPLODE_BYTES: usize = 16 * 1024;

/// Hard output token chip ceiling (`240` tokens) bounding interactive wrap-grid layout work.
pub const MAX_WORD_EXPLODE_TOKENS: usize = 240;

const THREE_CHAR_OPERATORS: &[&str] = &["===", "!==", "...", "..=", "<<=", ">>=", "<=>"];

const TWO_CHAR_OPERATORS: &[&str] = &[
    "->", "=>", "<-", "::", "..", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "+=", "-=", "*=",
    "/=", "%=", "&=", "|=", "^=", "++", "--", "**", "//", "/*", "*/", "??", "?.",
];

/// Sorted offline lexicon of high-frequency Chinese multi-character words used by forward
/// maximum matching before falling back to function-word boundaries and balanced 2-3 char chunks.
const COMMON_CJK_WORDS: &[&str] = &[
    "上下文",
    "不可变",
    "主面板",
    "二维码",
    "二进制",
    "云同步",
    "互联网",
    "代码",
    "代码块",
    "令牌",
    "任务",
    "优先级",
    "会话",
    "位置",
    "使用",
    "保存",
    "保护",
    "信息",
    "修改",
    "元数据",
    "元素",
    "全局",
    "全平台",
    "全部",
    "内存",
    "内容",
    "函数",
    "分组",
    "分词",
    "分页",
    "切分",
    "列表",
    "创建",
    "删除",
    "刷新",
    "剪贴板",
    "功能",
    "加密",
    "加载",
    "历史",
    "原图",
    "原生",
    "参数",
    "反序列化",
    "发送",
    "取消",
    "变量",
    "可以",
    "合并",
    "同步",
    "名称",
    "启动",
    "命令行",
    "响应",
    "唤醒",
    "回退",
    "图像",
    "图片",
    "地址",
    "域名",
    "备份",
    "复制",
    "外观",
    "多格式",
    "大小",
    "失败",
    "如果",
    "媒体",
    "子进程",
    "字段",
    "字符串",
    "字节",
    "存储",
    "安全",
    "安装",
    "完成",
    "定时",
    "密码",
    "密码库",
    "密钥",
    "导入",
    "导出",
    "尺寸",
    "屏幕",
    "属性",
    "工具",
    "已经",
    "布局",
    "帮助",
    "常量",
    "平台",
    "应用",
    "延迟",
    "开启",
    "异步",
    "引擎",
    "当前",
    "快捷键",
    "快照",
    "忽略",
    "性能",
    "恢复",
    "成功",
    "截图",
    "所有",
    "手动",
    "打开",
    "执行",
    "批量",
    "拷贝",
    "拼接",
    "拾取",
    "指定",
    "按钮",
    "按需",
    "排序",
    "接口",
    "控制",
    "描述",
    "提交",
    "提示",
    "插件",
    "搜索",
    "搜索框",
    "摘要",
    "操作",
    "支持",
    "收藏",
    "数据",
    "数据库",
    "文件",
    "文件夹",
    "文字",
    "文本",
    "文档",
    "断开",
    "日志",
    "时间",
    "时间戳",
    "显示",
    "显示器",
    "暗色",
    "更新",
    "替换",
    "最近",
    "服务",
    "服务器",
    "权限",
    "条件",
    "条目",
    "来源",
    "查找",
    "标签",
    "标识符",
    "标题",
    "样式",
    "格式",
    "桌面",
    "检查",
    "检测",
    "检索",
    "模块",
    "模式",
    "模糊",
    "正则",
    "段名",
    "毫发无损",
    "毫秒",
    "永久",
    "没有",
    "注释",
    "浅色",
    "测试",
    "浏览器",
    "消息",
    "淘汰",
    "混合",
    "添加",
    "清理",
    "清空",
    "渲染",
    "点击",
    "热键",
    "版本",
    "版本号",
    "状态",
    "状态机",
    "生成",
    "用户",
    "界面",
    "目录",
    "目标",
    "直接",
    "省略",
    "短语",
    "确定",
    "磁盘",
    "离线",
    "私钥",
    "移除",
    "空格",
    "空白",
    "窗口",
    "端到端",
    "符号",
    "策略",
    "粘贴",
    "索引",
    "纯文本",
    "组件",
    "终端",
    "结构",
    "结果",
    "缓冲",
    "缓冲池",
    "缓存",
    "编码",
    "编辑",
    "编辑器",
    "缩略图",
    "网络",
    "置顶",
    "背景",
    "脚本",
    "自动",
    "自定义",
    "色值",
    "节点",
    "菜单",
    "虚拟",
    "行号",
    "表格",
    "表达式",
    "规则",
    "视图",
    "解析",
    "解锁",
    "触发",
    "警告",
    "计划",
    "计算",
    "记录",
    "设置",
    "证书",
    "识别",
    "词元",
    "词块",
    "语法",
    "语言",
    "请求",
    "调试",
    "谷歌",
    "账号",
    "账户",
    "跨平台",
    "路径",
    "转换",
    "输入",
    "输出",
    "过滤",
    "过程",
    "运行",
    "返回",
    "还原",
    "连接",
    "连续",
    "选择",
    "选项",
    "通用",
    "通过",
    "速度",
    "配置",
    "重试",
    "链接",
    "锁定",
    "错误",
    "键盘",
    "长度",
    "问题",
    "队列",
    "隐私",
    "集合",
    "需要",
    "面板",
    "项目",
    "预览",
    "颜色",
    "驱动",
    "验证",
    "验证码",
    "高亮",
    "默认",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CjkScript {
    Han,
    Hiragana,
    Katakana,
    Hangul,
}

/// Segments `input` offline into selectable token chips with exact UTF-8 byte offsets
/// (`&input[token.byte_start..token.byte_end] == token.text`), enforcing bounded memory and CPU
/// budgets via [`MAX_WORD_EXPLODE_BYTES`] and [`MAX_WORD_EXPLODE_TOKENS`].
pub fn explode_text_tokens(input: &str, mode: WordExplodeMode) -> ExplodedWordResult {
    let (working, mut truncated) = truncate_to_char_boundary(input, MAX_WORD_EXPLODE_BYTES);
    let mut tokens: Vec<ExplodedWordToken> = Vec::new();

    let mut push_token = |start: usize, end: usize, kind: WordTokenKind| -> bool {
        if start >= end {
            return true;
        }
        if tokens.len() >= MAX_WORD_EXPLODE_TOKENS {
            truncated = true;
            return false;
        }
        let index = tokens.len();
        tokens.push(ExplodedWordToken {
            index,
            text: working[start..end].to_owned(),
            kind,
            byte_start: start,
            byte_end: end,
        });
        true
    };

    let mut pos = 0usize;
    while pos < working.len() {
        let Some(ch) = working[pos..].chars().next() else {
            break;
        };

        if ch.is_whitespace() {
            pos += ch.len_utf8();
            continue;
        }

        if let Some(script) = classify_cjk_script(ch) {
            let run_start = pos;
            pos += ch.len_utf8();
            while pos < working.len() {
                let Some(next_ch) = working[pos..].chars().next() else {
                    break;
                };
                if classify_cjk_script(next_ch) == Some(script)
                    || (matches!(script, CjkScript::Hiragana | CjkScript::Katakana)
                        && is_kana_combining_mark(next_ch))
                {
                    pos += next_ch.len_utf8();
                } else {
                    break;
                }
            }

            if !emit_cjk_script_run(working, run_start, pos, script, &mut push_token) {
                break;
            }
            continue;
        }

        if ch.is_ascii_digit() {
            let num_end = scan_number_end(working, pos);
            if !push_token(pos, num_end, WordTokenKind::Number) {
                break;
            }
            pos = num_end;
            continue;
        }

        if is_identifier_start(working, pos, ch) {
            let ident_end = scan_identifier_end(working, pos);
            if !emit_identifier_tokens(working, pos, ident_end, mode, &mut push_token) {
                break;
            }
            pos = ident_end;
            continue;
        }

        let sym_end = scan_symbol_end(working, pos, ch);
        if !push_token(pos, sym_end, WordTokenKind::Symbol) {
            break;
        }
        pos = sym_end;
    }

    ExplodedWordResult { tokens, truncated }
}

/// Concatenates pre-ordered token references according to `join_mode`.
pub fn join_exploded_tokens(
    tokens: &[&ExplodedWordToken],
    join_mode: WordExplodeJoinMode,
) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    let approx_bytes: usize = tokens.iter().map(|t| t.text.len() + 1).sum();
    let mut out = String::with_capacity(approx_bytes);

    for (idx, tok) in tokens.iter().enumerate() {
        if idx > 0 {
            let prev = tokens[idx - 1];
            match join_mode {
                WordExplodeJoinMode::Space => out.push(' '),
                WordExplodeJoinMode::Newline => out.push('\n'),
                WordExplodeJoinMode::Smart => {
                    if needs_smart_space_between(prev, tok) {
                        out.push(' ');
                    }
                }
            }
        }
        out.push_str(&tok.text);
    }
    out
}

/// Deduplicates and sorts `selected_indices` in ascending order, resolves matching tokens from
/// `all`, and concatenates them according to `join_mode`.
pub fn join_selected_token_indices(
    all: &[ExplodedWordToken],
    selected_indices: &[usize],
    join_mode: WordExplodeJoinMode,
) -> String {
    if all.is_empty() || selected_indices.is_empty() {
        return String::new();
    }
    let mut ordered = selected_indices.to_vec();
    ordered.sort_unstable();
    ordered.dedup();

    let mut chosen: Vec<&ExplodedWordToken> = Vec::with_capacity(ordered.len());
    for idx in ordered {
        if let Some(tok) = all.get(idx).filter(|t| t.index == idx) {
            chosen.push(tok);
        } else if let Some(tok) = all.iter().find(|t| t.index == idx) {
            chosen.push(tok);
        }
    }
    join_exploded_tokens(&chosen, join_mode)
}

fn needs_smart_space_between(prev: &ExplodedWordToken, curr: &ExplodedWordToken) -> bool {
    !(prev.kind == WordTokenKind::CjkWord
        || curr.kind == WordTokenKind::CjkWord
        || (prev.kind == WordTokenKind::Symbol && is_no_space_after_symbol(&prev.text))
        || (curr.kind == WordTokenKind::Symbol && is_no_space_before_symbol(&curr.text)))
}

fn is_no_space_after_symbol(sym: &str) -> bool {
    matches!(sym, "(" | "[" | "{" | "#" | "@" | "$" | "/" | "\\")
}

fn is_no_space_before_symbol(sym: &str) -> bool {
    matches!(
        sym,
        "," | "." | ";" | ":" | "!" | "?" | ")" | "]" | "}" | "/" | "\\"
    )
}

fn truncate_to_char_boundary(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

fn classify_cjk_script(ch: char) -> Option<CjkScript> {
    let cp = u32::from(ch);
    if matches!(
        cp,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x30000..=0x3134F
            | 0x3105..=0x312F
            | 0x31A0..=0x31BF
    ) {
        Some(CjkScript::Han)
    } else if matches!(cp, 0x3041..=0x3096 | 0x309D..=0x309F) {
        Some(CjkScript::Hiragana)
    } else if matches!(cp, 0x30A1..=0x30FA | 0x30FC..=0x30FF | 0xFF66..=0xFF9F) {
        Some(CjkScript::Katakana)
    } else if matches!(cp, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3131..=0x318E) {
        Some(CjkScript::Hangul)
    } else {
        None
    }
}

fn is_kana_combining_mark(ch: char) -> bool {
    matches!(u32::from(ch), 0x3099..=0x309C)
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

fn is_han_function_particle(ch: char) -> bool {
    matches!(
        ch,
        '的' | '了'
            | '在'
            | '是'
            | '和'
            | '与'
            | '或'
            | '把'
            | '被'
            | '将'
            | '从'
            | '向'
            | '对'
            | '为'
            | '着'
            | '过'
            | '之'
            | '及'
            | '但'
            | '而'
            | '也'
            | '都'
            | '就'
            | '还'
            | '又'
            | '更'
            | '很'
            | '最'
            | '于'
            | '以'
            | '并'
            | '且'
            | '则'
            | '却'
            | '吗'
            | '呢'
            | '吧'
            | '啊'
    )
}

fn match_common_cjk_word(chars: &[(usize, char)], idx: usize, run_end: usize) -> Option<usize> {
    let max_len = (chars.len() - idx).min(4);
    let start_byte = chars[idx].0;
    for len in (2..=max_len).rev() {
        let end_byte = if idx + len < chars.len() {
            chars[idx + len].0
        } else {
            run_end
        };
        let candidate = &chars_slice_str(chars, idx, len, start_byte, end_byte);
        if candidate.is_empty() {
            continue;
        }
        if COMMON_CJK_WORDS.binary_search(&candidate.as_str()).is_ok() {
            return Some(len);
        }
    }
    None
}

fn chars_slice_str(
    chars: &[(usize, char)],
    idx: usize,
    len: usize,
    _start_byte: usize,
    _end_byte: usize,
) -> String {
    let mut s = String::with_capacity(len * 3);
    for &(_, ch) in &chars[idx..idx + len] {
        s.push(ch);
    }
    s
}

fn emit_cjk_script_run(
    working: &str,
    run_start: usize,
    run_end: usize,
    script: CjkScript,
    push_token: &mut impl FnMut(usize, usize, WordTokenKind) -> bool,
) -> bool {
    let chars: Vec<(usize, char)> = working[run_start..run_end]
        .char_indices()
        .map(|(rel, ch)| (run_start + rel, ch))
        .collect();
    if chars.is_empty() {
        return true;
    }

    let char_end_byte = |end_idx: usize| -> usize {
        if end_idx < chars.len() {
            chars[end_idx].0
        } else {
            run_end
        }
    };

    if script != CjkScript::Han {
        // Keep short Kana / Hangul words intact; chunk overly long runs into readable 4-char units.
        if chars.len() <= 8 {
            return push_token(run_start, run_end, WordTokenKind::CjkWord);
        }
        let mut idx = 0usize;
        while idx < chars.len() {
            let mut step = (chars.len() - idx).min(4);
            while idx + step < chars.len() && is_kana_combining_mark(chars[idx + step].1) {
                step += 1;
            }
            if !push_token(
                chars[idx].0,
                char_end_byte(idx + step),
                WordTokenKind::CjkWord,
            ) {
                return false;
            }
            idx += step;
        }
        return true;
    }

    let mut idx = 0usize;
    while idx < chars.len() {
        if let Some(lex_len) = match_common_cjk_word(&chars, idx, run_end) {
            if !push_token(
                chars[idx].0,
                char_end_byte(idx + lex_len),
                WordTokenKind::CjkWord,
            ) {
                return false;
            }
            idx += lex_len;
            continue;
        }

        if is_han_function_particle(chars[idx].1) {
            if !push_token(chars[idx].0, char_end_byte(idx + 1), WordTokenKind::CjkWord) {
                return false;
            }
            idx += 1;
            continue;
        }

        // Measure contiguous unknown content characters up to the next lexicon hit or particle.
        let span_start = idx;
        idx += 1;
        while idx < chars.len() {
            if is_han_function_particle(chars[idx].1)
                || match_common_cjk_word(&chars, idx, run_end).is_some()
            {
                break;
            }
            idx += 1;
        }

        let mut cur = span_start;
        while cur < idx {
            let rem = idx - cur;
            let chunk = if rem <= 3 { rem } else { 2 };
            if !push_token(
                chars[cur].0,
                char_end_byte(cur + chunk),
                WordTokenKind::CjkWord,
            ) {
                return false;
            }
            cur += chunk;
        }
    }

    true
}

fn scan_number_end(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let len = bytes.len();

    // Hexadecimal / binary / octal integer literals (`0x1A2B`, `0b1010`, `0o755`).
    if bytes[start] == b'0' && start + 2 < len {
        let prefix = bytes[start + 1];
        let is_valid_radix_digit = |b: u8| -> bool {
            match prefix {
                b'x' | b'X' => b.is_ascii_hexdigit(),
                b'b' | b'B' => matches!(b, b'0' | b'1'),
                b'o' | b'O' => matches!(b, b'0'..=b'7'),
                _ => false,
            }
        };
        if is_valid_radix_digit(bytes[start + 2]) {
            let mut p = start + 3;
            while p < len
                && (is_valid_radix_digit(bytes[p])
                    || (bytes[p] == b'_' && p + 1 < len && is_valid_radix_digit(bytes[p + 1])))
            {
                p += 1;
            }
            return p;
        }
    }

    let mut p = start;
    while p < len {
        if bytes[p].is_ascii_digit()
            || (bytes[p] == b'.' && p + 1 < len && bytes[p + 1].is_ascii_digit())
        {
            p += 1;
        } else {
            break;
        }
    }
    p
}

fn is_non_cjk_letter(ch: char) -> bool {
    ch.is_alphabetic() && classify_cjk_script(ch).is_none()
}

fn is_identifier_start(s: &str, pos: usize, ch: char) -> bool {
    if is_non_cjk_letter(ch) {
        return true;
    }
    if ch == '_' {
        // Treat leading underscores as part of an identifier only when followed by a letter/digit.
        let mut p = pos + 1;
        while p < s.len() {
            let Some(next_ch) = s[p..].chars().next() else {
                break;
            };
            if next_ch == '_' {
                p += 1;
                continue;
            }
            return is_non_cjk_letter(next_ch) || next_ch.is_numeric();
        }
    }
    false
}

fn scan_identifier_end(s: &str, start: usize) -> usize {
    let mut p = start;
    while p < s.len() {
        let Some(ch) = s[p..].chars().next() else {
            break;
        };
        if is_non_cjk_letter(ch) || ch.is_numeric() || ch == '_' || is_combining_mark(ch) {
            p += ch.len_utf8();
        } else if ch == '-' {
            let after_dash = p + 1;
            let next_is_ident = s
                .get(after_dash..)
                .and_then(|rest| rest.chars().next())
                .is_some_and(|n| is_non_cjk_letter(n) || n.is_numeric());
            if next_is_ident {
                p = after_dash;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    p
}

fn emit_identifier_tokens(
    working: &str,
    start: usize,
    end: usize,
    mode: WordExplodeMode,
    push_token: &mut impl FnMut(usize, usize, WordTokenKind) -> bool,
) -> bool {
    if mode == WordExplodeMode::Standard {
        return push_token(start, end, WordTokenKind::AsciiWord);
    }

    // Group each base character with any trailing Unicode combining marks so diacritics never split.
    #[derive(Clone, Copy)]
    struct GraphemeUnit {
        byte_start: usize,
        byte_end: usize,
        base: char,
    }

    let mut units: Vec<GraphemeUnit> = Vec::new();
    for (rel, ch) in working[start..end].char_indices() {
        let b_start = start + rel;
        let b_end = b_start + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(last) = units.last_mut()
            && last.base != '_'
            && last.base != '-'
        {
            last.byte_end = b_end;
            continue;
        }
        units.push(GraphemeUnit {
            byte_start: b_start,
            byte_end: b_end,
            base: ch,
        });
    }

    let mut seg_start: Option<usize> = None;
    let mut seg_end = start;
    let mut seg_all_numeric = true;

    for i in 0..units.len() {
        let u = units[i];
        if u.base == '_' || u.base == '-' {
            if let Some(s_start) = seg_start.take() {
                let kind = if seg_all_numeric {
                    WordTokenKind::Number
                } else {
                    WordTokenKind::AsciiWord
                };
                if !push_token(s_start, seg_end, kind) {
                    return false;
                }
            }
            seg_all_numeric = true;
            continue;
        }

        let boundary = if seg_start.is_none() {
            false
        } else {
            let prev = units[i - 1].base;
            let next_opt = units
                .get(i + 1)
                .map(|n| n.base)
                .filter(|&c| c != '_' && c != '-');
            prev == '_'
                || prev == '-'
                || (prev.is_lowercase() && u.base.is_uppercase())
                || (prev.is_uppercase()
                    && u.base.is_uppercase()
                    && next_opt.is_some_and(char::is_lowercase))
                || (prev.is_alphabetic() && u.base.is_numeric())
                || (prev.is_numeric() && u.base.is_alphabetic())
        };

        if boundary && let Some(s_start) = seg_start.take() {
            let kind = if seg_all_numeric {
                WordTokenKind::Number
            } else {
                WordTokenKind::AsciiWord
            };
            if !push_token(s_start, seg_end, kind) {
                return false;
            }
            seg_all_numeric = true;
        }

        if seg_start.is_none() {
            seg_start = Some(u.byte_start);
            seg_all_numeric = u.base.is_numeric();
        } else {
            seg_all_numeric &= u.base.is_numeric();
        }
        seg_end = u.byte_end;
    }

    if let Some(s_start) = seg_start {
        let kind = if seg_all_numeric {
            WordTokenKind::Number
        } else {
            WordTokenKind::AsciiWord
        };
        if !push_token(s_start, seg_end, kind) {
            return false;
        }
    }

    true
}

fn is_emoji_modifier_or_variation(ch: char) -> bool {
    let cp = u32::from(ch);
    is_combining_mark(ch) || matches!(cp, 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF)
}

fn scan_symbol_end(s: &str, start: usize, first_ch: char) -> usize {
    let rest = &s[start..];

    // 1. Multi-character programming operators (`===`, `..=`, `->`, `::`, `=>`, `!=`, etc.).
    for &op in THREE_CHAR_OPERATORS {
        if rest.starts_with(op) {
            // Do not merge `?.` when `.` begins a decimal literal such as `?.5`.
            return start + op.len();
        }
    }
    for &op in TWO_CHAR_OPERATORS {
        if rest.starts_with(op) {
            if op == "?." && rest.as_bytes().get(2).is_some_and(|b| b.is_ascii_digit()) {
                return start + 1;
            }
            return start + op.len();
        }
    }

    // 2. Contiguous pure-underscore separator runs (`___`).
    if first_ch == '_' {
        let mut p = start + 1;
        while p < s.len() && s.as_bytes()[p] == b'_' {
            p += 1;
        }
        return p;
    }

    // 3. Single punctuation or Emoji grapheme cluster (preserving VS16, skin tones, and ZWJ chains).
    let mut p = start + first_ch.len_utf8();
    while p < s.len() {
        let Some(next_ch) = s[p..].chars().next() else {
            break;
        };
        if is_emoji_modifier_or_variation(next_ch) {
            p += next_ch.len_utf8();
        } else if next_ch == '\u{200D}' && !first_ch.is_ascii() {
            let after_zwj = p + next_ch.len_utf8();
            if let Some(joined_ch) = s.get(after_zwj..).and_then(|r| r.chars().next())
                && !joined_ch.is_whitespace()
                && !joined_ch.is_ascii_alphanumeric()
                && classify_cjk_script(joined_ch).is_none()
            {
                p = after_zwj + joined_ch.len_utf8();
            } else {
                break;
            }
        } else {
            break;
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn cjk_lexicon_remains_strictly_sorted_for_binary_search() {
        for pair in COMMON_CJK_WORDS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "COMMON_CJK_WORDS out of lexicographical order: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn segments_mixed_cjk_code_identifiers_numbers_and_operators_accurately() {
        let src =
            "跨平台离线剪贴板在2026年支持 parse_http_url -> HTTPSConnection2(3.14, kebab-case)";

        let std_res = explode_text_tokens(src, WordExplodeMode::Standard);
        assert!(!std_res.truncated);
        for (idx, tok) in std_res.tokens.iter().enumerate() {
            assert_eq!(tok.index, idx);
            assert_eq!(&src[tok.byte_start..tok.byte_end], tok.text);
            assert!(!tok.text.chars().any(char::is_whitespace));
        }

        let std_texts: Vec<&str> = std_res.tokens.iter().map(|t| t.text.as_str()).collect();
        assert!(std_texts.contains(&"跨平台"));
        assert!(std_texts.contains(&"离线"));
        assert!(std_texts.contains(&"剪贴板"));
        assert!(std_texts.contains(&"在"));
        assert!(std_texts.contains(&"2026"));
        assert!(std_texts.contains(&"parse_http_url"));
        assert!(std_texts.contains(&"->"));
        assert!(std_texts.contains(&"HTTPSConnection2"));
        assert!(std_texts.contains(&"3.14"));
        assert!(std_texts.contains(&"kebab-case"));

        let split_res = explode_text_tokens(src, WordExplodeMode::SplitIdentifiers);
        assert!(!split_res.truncated);
        for (idx, tok) in split_res.tokens.iter().enumerate() {
            assert_eq!(tok.index, idx);
            assert_eq!(&src[tok.byte_start..tok.byte_end], tok.text);
        }
        let split_pairs: Vec<(&str, WordTokenKind)> = split_res
            .tokens
            .iter()
            .map(|t| (t.text.as_str(), t.kind))
            .collect();
        assert!(split_pairs.contains(&("parse", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("http", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("url", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("HTTPS", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("Connection", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("2", WordTokenKind::Number)));
        assert!(split_pairs.contains(&("3.14", WordTokenKind::Number)));
        assert!(split_pairs.contains(&("kebab", WordTokenKind::AsciiWord)));
        assert!(split_pairs.contains(&("case", WordTokenKind::AsciiWord)));
    }

    #[test]
    fn smart_space_and_newline_join_modes_format_mixed_scripts_cleanly() {
        let src = "纯离线 Rust 2026 (#tag, usr/local/bin)";
        let res = explode_text_tokens(src, WordExplodeMode::Standard);
        let all_indices: Vec<usize> = (0..res.tokens.len()).collect();

        let smart =
            join_selected_token_indices(&res.tokens, &all_indices, WordExplodeJoinMode::Smart);
        assert_eq!(smart, "纯离线Rust 2026 (#tag, usr/local/bin)");

        let abs_path = explode_text_tokens("/usr/local/bin", WordExplodeMode::Standard);
        let abs_indices: Vec<usize> = (0..abs_path.tokens.len()).collect();
        assert_eq!(
            join_selected_token_indices(&abs_path.tokens, &abs_indices, WordExplodeJoinMode::Smart),
            "/usr/local/bin"
        );

        // Unsorted duplicate indices must deduplicate and sort ascending deterministically.
        let picked =
            join_selected_token_indices(&res.tokens, &[3, 2, 3, 1], WordExplodeJoinMode::Space);
        assert_eq!(picked, "离线 Rust 2026");

        let lines = join_selected_token_indices(&res.tokens, &[2, 3], WordExplodeJoinMode::Newline);
        assert_eq!(lines, "Rust\n2026");
    }

    #[test]
    fn counterexample_multibyte_utf8_boundary_at_16k_and_token_overflow_set_truncated() {
        // Place a 4-byte Emoji (`🦀`) straddling the exact `MAX_WORD_EXPLODE_BYTES` (`16384`) boundary.
        let mut straddling = "a".repeat(MAX_WORD_EXPLODE_BYTES - 2);
        straddling.push('🦀');
        straddling.push_str(" trailing words");
        assert!(straddling.len() > MAX_WORD_EXPLODE_BYTES);

        for mode in WordExplodeMode::ALL {
            let res = explode_text_tokens(&straddling, *mode);
            assert!(res.truncated);
            assert_eq!(res.tokens.len(), 1);
            assert_eq!(res.tokens[0].byte_end, MAX_WORD_EXPLODE_BYTES - 2);
            assert_eq!(
                &straddling[res.tokens[0].byte_start..res.tokens[0].byte_end],
                res.tokens[0].text
            );
        }

        // Token count cap (`> 240` short tokens within `< 16 KiB` byte budget).
        let many_tokens: String = (0..300).map(|i| format!("w{i} ")).collect();
        assert!(many_tokens.len() < MAX_WORD_EXPLODE_BYTES);
        let capped = explode_text_tokens(&many_tokens, WordExplodeMode::Standard);
        assert!(capped.truncated);
        assert_eq!(capped.tokens.len(), MAX_WORD_EXPLODE_TOKENS);
    }

    #[test]
    fn counterexample_cjk_long_sentence_does_not_glue_into_single_chip() {
        let sentence = "把这段包含多种原生格式和图片缩略图的数据无损保存在本地缓冲池里";
        let res = explode_text_tokens(sentence, WordExplodeMode::Standard);
        assert!(res.tokens.len() >= 8);
        for tok in &res.tokens {
            assert!(
                tok.text.chars().count() <= 4,
                "CJK chip {:?} exceeded natural phrase granularity",
                tok.text
            );
            assert_eq!(&sentence[tok.byte_start..tok.byte_end], tok.text);
        }
    }

    proptest! {
        #[test]
        fn proptest_explode_arbitrary_unicode_never_panics_and_preserves_exact_byte_slices(
            s in ".*",
            split_ident in any::<bool>(),
        ) {
            let mode = if split_ident {
                WordExplodeMode::SplitIdentifiers
            } else {
                WordExplodeMode::Standard
            };
            let res = explode_text_tokens(&s, mode);
            prop_assert!(res.tokens.len() <= MAX_WORD_EXPLODE_TOKENS);
            if s.len() > MAX_WORD_EXPLODE_BYTES {
                prop_assert!(res.truncated);
            }

            let mut prev_end = 0usize;
            for (idx, tok) in res.tokens.iter().enumerate() {
                prop_assert_eq!(tok.index, idx);
                prop_assert!(tok.byte_start < tok.byte_end);
                prop_assert!(tok.byte_end <= s.len());
                prop_assert!(tok.byte_end <= MAX_WORD_EXPLODE_BYTES);
                prop_assert!(s.is_char_boundary(tok.byte_start));
                prop_assert!(s.is_char_boundary(tok.byte_end));
                prop_assert!(tok.byte_start >= prev_end);
                prop_assert_eq!(&s[tok.byte_start..tok.byte_end], tok.text.as_str());
                prop_assert!(!tok.text.chars().any(char::is_whitespace));
                prev_end = tok.byte_end;
            }

            let refs: Vec<&ExplodedWordToken> = res.tokens.iter().collect();
            for join_mode in WordExplodeJoinMode::ALL {
                let _ = join_exploded_tokens(&refs, *join_mode);
            }
        }
    }
}
