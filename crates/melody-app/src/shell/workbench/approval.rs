//! 审批卡片的纯展示模型：命令风险分级、统一 diff 解析与路径标签。
//!
//! 这里不做任何 IO 与 UI：所有输入都是字符串 / 路径，输出可直接单测，
//! 供 `view.rs` 的 `render_approvals` 渲染风险徽标、彩色 diff 与文件标签。

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
};

/// 风险等级：从低到高排列。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    Safe,
    Risky,
    Destructive,
}

impl RiskLevel {
    /// 是否需要展示风险徽标。
    pub fn is_flagged(self) -> bool {
        !matches!(self, RiskLevel::Safe)
    }

    /// 等级短标签（中文）。
    pub fn label(self) -> &'static str {
        match self {
            RiskLevel::Safe => "安全",
            RiskLevel::Risky => "需注意",
            RiskLevel::Destructive => "高风险",
        }
    }
}

/// 命中的一条命令风险规则。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskFlag {
    /// 该规则的严重程度。
    pub level: RiskLevel,
    /// 中文短标签，例如「递归删除」。
    pub label: &'static str,
    /// 中文说明，解释为什么被标记。
    pub detail: &'static str,
}

/// 一条命令的风险分类结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRisk {
    /// 所有命中项里的最高等级；未命中为 `Safe`。
    pub level: RiskLevel,
    /// 全部命中的规则：高风险在前，同等级按命中顺序排列。
    pub flags: Vec<RiskFlag>,
}

impl CommandRisk {
    fn new(mut flags: Vec<RiskFlag>) -> Self {
        let level = flags
            .iter()
            .map(|flag| flag.level)
            .max()
            .unwrap_or(RiskLevel::Safe);
        // 高危项排在前面；同等级内保留命中顺序。
        flags.sort_by_key(|flag| std::cmp::Reverse(flag.level));
        Self { level, flags }
    }
}

/// 一条可识别的命令风险规则。
#[derive(Clone, Copy)]
struct RiskRule {
    level: RiskLevel,
    label: &'static str,
    detail: &'static str,
}

const RM_RECURSIVE: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "递归删除",
    detail: "rm 递归删除文件，目标目录及其内容会被永久移除",
};
const RM_FORCE: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "强制删除",
    detail: "rm -f 不确认直接删除文件",
};
const GIT_RESET_HARD: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "硬重置",
    detail: "git reset --hard 会丢弃工作区与暂存区的全部更改",
};
const GIT_PUSH_FORCE: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "强制推送",
    detail: "git push --force 会覆盖远端分支历史",
};
const GIT_PUSH_FORCE_LEASE: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "强制推送（带租约）",
    detail: "git push --force-with-lease 会覆盖远端分支历史（仅在远端未变化时）",
};
const GIT_CLEAN: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "清理未跟踪文件",
    detail: "git clean 会删除未跟踪的文件或目录",
};
const GIT_DISCARD: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "丢弃本地更改",
    detail: "git restore / checkout 可能丢弃未提交的本地更改",
};
const SUDO: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "超级用户权限",
    detail: "sudo 以管理员权限执行命令",
};
const CHMOD_RECURSIVE: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "递归修改权限",
    detail: "chmod -R 会递归修改目录下所有文件的权限",
};
const CHMOD_OPEN: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "放宽文件权限",
    detail: "chmod 777 等设置会向所有用户开放读写下执行权限",
};
const CHOWN_RECURSIVE: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "递归修改所有者",
    detail: "chown -R 会递归修改目录下所有文件的所有者",
};
const REMOTE_SCRIPT: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "远程脚本执行",
    detail: "下载远程脚本并通过 shell 直接执行，脚本内容未经审查",
};
const DISK_WRITE: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "磁盘写入",
    detail: "dd 或重定向正在直接写入块设备，可能破坏磁盘数据",
};
const DISK_FORMAT: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "磁盘格式化",
    detail: "mkfs 会格式化分区并清除其中全部数据",
};
const POWER: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "系统电源操作",
    detail: "关机 / 重启会中断所有正在运行的程序",
};
const FORK_BOMB: RiskRule = RiskRule {
    level: RiskLevel::Destructive,
    label: "Fork 炸弹",
    detail: "无限递归创建进程，可能耗尽系统资源",
};
const KILL: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "终止进程",
    detail: "kill / pkill / killall 会终止正在运行的进程",
};
const GIT_BRANCH_DELETE: RiskRule = RiskRule {
    level: RiskLevel::Risky,
    label: "删除分支",
    detail: "删除本地或远端分支",
};

fn flag(rule: RiskRule) -> RiskFlag {
    RiskFlag {
        level: rule.level,
        label: rule.label,
        detail: rule.detail,
    }
}

/// 把命令拆成若干步：按 `&&`、`||`、`;`、`|`、换行切分，引号内的分隔符不切。
/// 每步同时记录它是否由管道接入（用于识别 `curl ... | sh`）。
#[allow(clippy::while_let_on_iterator)]
fn command_steps(command: &str) -> Vec<(Vec<String>, bool)> {
    let mut steps: Vec<(Vec<String>, bool)> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut piped = false;
    let mut next_piped = false;
    let mut chars = command.chars().peekable();
    let push_word = |words: &mut Vec<String>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            words.push(std::mem::take(word));
            *in_word = false;
        }
    };
    let push_step = |steps: &mut Vec<(Vec<String>, bool)>,
                     words: &mut Vec<String>,
                     word: &mut String,
                     in_word: &mut bool,
                     piped: &mut bool,
                     next_piped: &mut bool| {
        push_word(words, word, in_word);
        if !words.is_empty() {
            steps.push((std::mem::take(words), *piped));
        }
        *piped = *next_piped;
        *next_piped = false;
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                in_word = true;
                let quote = c;
                while let Some(q) = chars.next() {
                    if q == quote {
                        break;
                    }
                    word.push(q);
                }
            }
            '\\' => {
                if let Some(escaped) = chars.next() {
                    in_word = true;
                    word.push(escaped);
                }
            }
            ' ' | '\t' | '\r' => push_word(&mut words, &mut word, &mut in_word),
            ';' | '\n' => {
                next_piped = false;
                push_step(
                    &mut steps,
                    &mut words,
                    &mut word,
                    &mut in_word,
                    &mut piped,
                    &mut next_piped,
                );
            }
            '&' => {
                if matches!(chars.peek(), Some('&')) {
                    chars.next();
                }
                next_piped = false;
                push_step(
                    &mut steps,
                    &mut words,
                    &mut word,
                    &mut in_word,
                    &mut piped,
                    &mut next_piped,
                );
            }
            '|' => {
                let or = matches!(chars.peek(), Some('|'));
                if or {
                    chars.next();
                }
                next_piped = !or;
                push_step(
                    &mut steps,
                    &mut words,
                    &mut word,
                    &mut in_word,
                    &mut piped,
                    &mut next_piped,
                );
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    push_step(
        &mut steps,
        &mut words,
        &mut word,
        &mut in_word,
        &mut piped,
        &mut next_piped,
    );
    steps
}

fn path_base(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn has_short_flag(word: &str, flag: char) -> bool {
    word.starts_with('-') && !word.starts_with("--") && word[1..].contains(flag)
}

fn shell_name(word: &str) -> bool {
    let base = path_base(word);
    matches!(
        base,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "ash" | "env"
    )
}

fn downloader(word: &str) -> bool {
    let base = path_base(word);
    matches!(base, "curl" | "wget")
}

fn has_word(words: &[String], candidates: &[&str]) -> bool {
    words
        .iter()
        .any(|word| candidates.iter().any(|candidate| word == candidate))
}

fn contains_any(words: &[String], needles: &[&str]) -> bool {
    words.iter().any(|word| {
        let lower = word.to_ascii_lowercase();
        needles.iter().any(|needle| lower.contains(needle))
    })
}

/// 形如 `FOO=1` 的环境变量赋值前缀。
fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 判断一个 git checkout 参数是否像文件路径（而不是分支名）。
fn looks_like_path(word: &str) -> bool {
    if word.is_empty() || word.starts_with('-') {
        return false;
    }
    if matches!(word, "." | "..")
        || word.starts_with("./")
        || word.starts_with("../")
        || word.starts_with('/')
    {
        return true;
    }
    let last = word.rsplit(['/', '\\']).next().unwrap_or(word);
    last.contains('.')
}

/// 跳过 git 的全局选项（`-C dir`、`-c k=v`、`--git-dir` 等）后取子命令与其余参数。
fn git_subcommand(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0usize;
    while i < args.len() {
        let word = args[i].as_str();
        if word == "--" {
            return None;
        }
        if let Some(long) = word.strip_prefix("--") {
            if !long.contains('=')
                && matches!(
                    long,
                    "git-dir"
                        | "work-tree"
                        | "namespace"
                        | "config-env"
                        | "super-prefix"
                        | "exec-path"
                        | "attr-source"
                )
            {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if word.starts_with('-') && word.len() > 1 {
            let first = word.chars().nth(1).unwrap_or('-');
            if matches!(first, 'C' | 'c') && word.len() == 2 {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        return Some((word, &args[i + 1..]));
    }
    None
}

/// `git clean` 是否真的会删除文件：只看短选项簇，并跳过 `-e/--exclude` 的模式参数。
fn git_clean_writes(args: &[String]) -> bool {
    let mut dry_run = false;
    let mut writes = false;
    let mut i = 0usize;
    while i < args.len() {
        let word = args[i].as_str();
        match word {
            "--dry-run" => {
                dry_run = true;
                i += 1;
                continue;
            }
            "--force" => {
                writes = true;
                i += 1;
                continue;
            }
            "-e" | "--exclude" => {
                i += 2;
                continue;
            }
            _ => {}
        }
        if word.starts_with("--exclude=") {
            i += 1;
            continue;
        }
        if let Some(shorts) = word.strip_prefix('-') {
            if !shorts.starts_with('-') {
                // `-e<pattern>` 的值里可能含 f/d/x，不能当选项读。
                if shorts.starts_with('e') {
                    i += 1;
                    continue;
                }
                for ch in shorts.chars() {
                    match ch {
                        'n' => dry_run = true,
                        'f' | 'd' | 'x' | 'X' => writes = true,
                        _ => {}
                    }
                }
            }
        }
        i += 1;
    }
    !dry_run && writes
}

fn has_branch_delete_flag(args: &[String]) -> bool {
    args.iter()
        .any(|word| word == "--delete" || has_short_flag(word, 'd') || has_short_flag(word, 'D'))
}

/// 对一条待执行命令做风险分级；输出可直接用于审批徽标。
pub fn classify_command(command: &str) -> CommandRisk {
    let mut flags: Vec<RiskFlag> = Vec::new();
    let mut push = |rule: RiskRule| {
        if !flags.iter().any(|existing| existing.label == rule.label) {
            flags.push(flag(rule));
        }
    };

    // 全局模式：fork 炸弹与设备重定向不依赖单步解析。
    let compact: String = command.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains(":(){:|:&};:") || compact.contains(":(){:|:&};：") {
        push(FORK_BOMB);
    }
    let lower = command.to_ascii_lowercase();
    if lower.contains("of=/dev/") || lower.contains(">/dev/sd") || lower.contains(">/dev/nvme") {
        push(DISK_WRITE);
    }

    let steps = command_steps(command);
    for (words, piped) in &steps {
        if words.is_empty() {
            continue;
        }
        // 剥掉 sudo / doas / env 等前缀，后面的真实命令同样要检查。
        let mut head = 0usize;
        let mut unwrapped = 0usize;
        while head < words.len() && is_assignment(&words[head]) {
            head += 1;
        }
        while head < words.len() && unwrapped < 4 {
            let wrapper = path_base(&words[head]).to_ascii_lowercase();
            match wrapper.as_str() {
                "sudo" | "doas" => push(SUDO),
                "env" | "command" | "nohup" | "time" | "builtin" => {}
                _ => break,
            }
            head += 1;
            while head < words.len() {
                let word = words[head].as_str();
                let takes_value = matches!(
                    word,
                    "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-U" | "-n" | "-S"
                );
                if word.starts_with('-') || word.contains('=') {
                    head += 1;
                    if takes_value && head < words.len() {
                        head += 1;
                    }
                } else {
                    break;
                }
            }
            unwrapped += 1;
        }
        if head >= words.len() {
            continue;
        }
        let program = path_base(&words[head]).to_ascii_lowercase();
        let rest = &words[head + 1..];

        match program.as_str() {
            "rm" => {
                let recursive = rest
                    .iter()
                    .take_while(|word| word.starts_with('-') && *word != "--")
                    .any(|word| {
                        word == "--recursive"
                            || has_short_flag(word, 'r')
                            || has_short_flag(word, 'R')
                    });
                let force = rest
                    .iter()
                    .take_while(|word| word.starts_with('-') && *word != "--")
                    .any(|word| word == "--force" || has_short_flag(word, 'f'));
                if recursive {
                    push(RM_RECURSIVE);
                } else if force {
                    push(RM_FORCE);
                }
            }
            "git" => {
                let Some((sub, args)) = git_subcommand(rest) else {
                    continue;
                };
                let sub = sub.to_ascii_lowercase();
                match sub.as_str() {
                    "reset" if has_word(args, &["--hard"]) => push(GIT_RESET_HARD),
                    "push" => {
                        if has_word(args, &["--force", "-f"])
                            || args.iter().any(|word| has_short_flag(word, 'f'))
                        {
                            push(GIT_PUSH_FORCE);
                        } else if args
                            .iter()
                            .any(|word| word.starts_with("--force-with-lease"))
                        {
                            push(GIT_PUSH_FORCE_LEASE);
                        }
                        if has_branch_delete_flag(args) {
                            push(GIT_BRANCH_DELETE);
                        }
                    }
                    "clean" => {
                        if git_clean_writes(args) {
                            push(GIT_CLEAN);
                        }
                    }
                    "branch" => {
                        if has_branch_delete_flag(args) {
                            push(GIT_BRANCH_DELETE);
                        }
                    }
                    "restore" => {
                        if !args.is_empty() && !has_word(args, &["-h", "--help"]) {
                            push(GIT_DISCARD);
                        }
                    }
                    "checkout" => {
                        let switching = args.iter().any(|word| {
                            matches!(word.as_str(), "-b" | "-B" | "--orphan" | "--detach")
                        });
                        let discards = has_word(args, &["--"])
                            || args.iter().any(|word| looks_like_path(word));
                        if discards && !switching {
                            push(GIT_DISCARD);
                        }
                    }
                    _ => {}
                }
            }
            "sudo" | "doas" | "su" => push(SUDO),
            "chmod" => {
                let recursive = rest.iter().any(|word| {
                    word == "--recursive" || has_short_flag(word, 'R') || has_short_flag(word, 'r')
                });
                if recursive {
                    push(CHMOD_RECURSIVE);
                }
                if rest
                    .iter()
                    .any(|word| word == "777" || word == "0777" || word == "666")
                {
                    push(CHMOD_OPEN);
                }
            }
            "chown" | "chgrp" => {
                if rest
                    .iter()
                    .any(|word| word == "--recursive" || has_short_flag(word, 'R'))
                {
                    push(CHOWN_RECURSIVE);
                }
            }
            "mkfs" => push(DISK_FORMAT),
            name if name.starts_with("mkfs.") => push(DISK_FORMAT),
            "dd" => {
                if rest.iter().any(|word| word.starts_with("of=/dev/")) {
                    push(DISK_WRITE);
                }
            }
            "shutdown" | "reboot" | "halt" | "poweroff" => push(POWER),
            "init" if has_word(rest, &["0", "6"]) => push(POWER),
            "kill" => push(KILL),
            "pkill" | "killall" => push(KILL),
            _ => {}
        }

        // 管道：curl / wget 的输出接入 shell，或 `sh -c "$(curl ...)"`。
        if *piped
            && shell_name(program.as_str())
            && steps
                .iter()
                .any(|(prev, _)| prev.first().is_some_and(|word| downloader(word)))
        {
            push(REMOTE_SCRIPT);
        }
        if shell_name(program.as_str())
            && rest
                .iter()
                .any(|word| downloader(word) || word.contains("curl") || word.contains("wget"))
        {
            push(REMOTE_SCRIPT);
        }
        if program == "eval" && contains_any(rest, &["curl", "wget"]) {
            push(REMOTE_SCRIPT);
        }
    }

    CommandRisk::new(flags)
}

/// 一个文件路径标签：展示短名、所在目录与完整路径。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathChip {
    /// 原始完整路径。
    pub path: String,
    /// 文件名（最后一段）。
    pub label: String,
    /// 缩短后的父目录；根目录下的文件为空串。
    pub dir: String,
}

/// 把路径列表转成文件标签；空路径被忽略，重复路径只保留第一次。
pub fn path_chips(paths: &[String]) -> Vec<PathChip> {
    let mut chips: Vec<PathChip> = Vec::new();
    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        if chips.iter().any(|chip| chip.path == trimmed) {
            continue;
        }
        let normalized = trimmed.replace('\\', "/");
        let normalized = normalized.trim_end_matches('/');
        let (dir_part, label) = match normalized.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", normalized),
        };
        let segments: Vec<&str> = dir_part
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let dir = match segments.len() {
            0 => String::new(),
            1 => segments[0].to_string(),
            len => format!("…/{}/{}", segments[len - 2], segments[len - 1]),
        };
        let label = if label.is_empty() {
            normalized.to_string()
        } else {
            label.to_string()
        };
        chips.push(PathChip {
            path: trimmed.to_string(),
            label,
            dir,
        });
    }
    chips
}

/// 统一 diff 的行类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    /// 文件头（`diff --git`、`---`、`+++`、`index` 等）。
    Header,
    /// Hunk 头（`@@ -a,b +c,d @@`）。
    Hunk,
    /// 新增行（`+`）。
    Added,
    /// 删除行（`-`）。
    Removed,
    /// 上下文行（` `）。
    Context,
    /// 元信息（`\ No newline at end of file`）。
    Meta,
}

impl DiffLineKind {
    /// 行前缀，用于渲染。
    pub fn prefix(self) -> &'static str {
        match self {
            DiffLineKind::Added => "+",
            DiffLineKind::Removed => "-",
            DiffLineKind::Context => " ",
            DiffLineKind::Header | DiffLineKind::Hunk | DiffLineKind::Meta => "",
        }
    }
}

/// diff 中的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    /// 行类型。
    pub kind: DiffLineKind,
    /// 旧文件行号（新增行与文件头为 `None`）。
    pub old_line: Option<u32>,
    /// 新文件行号（删除行与文件头为 `None`）。
    pub new_line: Option<u32>,
    /// 去掉前缀后的正文。
    pub text: String,
}

impl DiffLine {
    /// 渲染文本（含前缀）。
    pub fn display_text(&self) -> String {
        match self.kind {
            DiffLineKind::Added | DiffLineKind::Removed | DiffLineKind::Context => {
                format!("{}{}", self.kind.prefix(), self.text)
            }
            DiffLineKind::Header | DiffLineKind::Hunk | DiffLineKind::Meta => self.text.clone(),
        }
    }
}

/// 增删行数统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffStats {
    /// 新增行数。
    pub additions: usize,
    /// 删除行数。
    pub deletions: usize,
}

impl DiffStats {
    /// 是否有任何更改。
    pub fn has_changes(&self) -> bool {
        self.additions > 0 || self.deletions > 0
    }
}

/// 解析后的 diff：行列表与统计。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    /// 按顺序排列的行。
    pub lines: Vec<DiffLine>,
    /// 增删统计。
    pub stats: DiffStats,
}

impl ParsedDiff {
    fn from_lines(lines: Vec<DiffLine>) -> Self {
        let mut additions = 0;
        let mut deletions = 0;
        for line in &lines {
            match line.kind {
                DiffLineKind::Added => additions += 1,
                DiffLineKind::Removed => deletions += 1,
                _ => {}
            }
        }
        Self {
            lines,
            stats: DiffStats {
                additions,
                deletions,
            },
        }
    }
}

/// 解析 hunk 头里的新旧起始行：`@@ -a,b +c,d @@`。
fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@")?.trim_start();
    let mut parts = rest.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let old_start = old.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

fn is_file_header(line: &str) -> bool {
    line.starts_with("diff --git ")
        || line.starts_with("index ")
        || line.starts_with("new file mode ")
        || line.starts_with("deleted file mode ")
        || line.starts_with("old mode ")
        || line.starts_with("new mode ")
        || line.starts_with("similarity index ")
        || line.starts_with("rename from ")
        || line.starts_with("rename to ")
        || line.starts_with("copy from ")
        || line.starts_with("copy to ")
}

/// 解析标准统一 diff 文本（`diff --git` / `---` / `+++` / `@@` / `+` / `-` / 上下文）。
pub fn parse_unified_diff(text: &str) -> ParsedDiff {
    let mut lines: Vec<DiffLine> = Vec::new();
    let mut old_line: Option<u32> = None;
    let mut new_line: Option<u32> = None;
    let mut in_hunk = false;

    for raw in text.lines() {
        if let Some((old_start, new_start)) = parse_hunk_header(raw) {
            old_line = Some(old_start);
            new_line = Some(new_start);
            in_hunk = true;
            lines.push(DiffLine {
                kind: DiffLineKind::Hunk,
                old_line: None,
                new_line: None,
                text: raw.to_string(),
            });
            continue;
        }
        if raw.starts_with('\\') {
            lines.push(DiffLine {
                kind: DiffLineKind::Meta,
                old_line: None,
                new_line: None,
                text: raw.to_string(),
            });
            continue;
        }
        if is_file_header(raw) || (!in_hunk && (raw.starts_with("--- ") || raw.starts_with("+++ ")))
        {
            lines.push(DiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: raw.to_string(),
            });
            continue;
        }
        if in_hunk {
            if let Some(body) = raw.strip_prefix('+') {
                let number = new_line;
                new_line = number.map(|value| value.saturating_add(1));
                lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: number,
                    text: body.to_string(),
                });
                continue;
            }
            if let Some(body) = raw.strip_prefix('-') {
                let number = old_line;
                old_line = number.map(|value| value.saturating_add(1));
                lines.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_line: number,
                    new_line: None,
                    text: body.to_string(),
                });
                continue;
            }
            let body = raw.strip_prefix(' ').unwrap_or(raw);
            let old_number = old_line;
            let new_number = new_line;
            old_line = old_number.map(|value| value.saturating_add(1));
            new_line = new_number.map(|value| value.saturating_add(1));
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: old_number,
                new_line: new_number,
                text: body.to_string(),
            });
            continue;
        }
        if raw.starts_with("--- ") || raw.starts_with("+++ ") {
            lines.push(DiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: raw.to_string(),
            });
        } else {
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line,
                new_line,
                text: raw.to_string(),
            });
        }
    }
    ParsedDiff::from_lines(lines)
}

/// 把旧文本与新文本按行做 LCS diff，输出带行号的上下文 / 删除 / 新增行。
///
/// 先裁掉首尾相同的行，再只对中间段做 LCS；中间段行数乘积超过 [`LCS_CELL_LIMIT`]
/// 时改用线性贪心匹配，避免大文件里的小改动被误标成整文件增删。
pub fn diff_from_texts(old: &str, new: &str) -> ParsedDiff {
    const LCS_CELL_LIMIT: usize = 400_000;
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let n = old_lines.len();
    let m = new_lines.len();
    if n == 0 && m == 0 {
        return ParsedDiff::default();
    }

    let mut prefix = 0usize;
    while prefix < n && prefix < m && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut old_end = n;
    let mut new_end = m;
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let mut lines: Vec<DiffLine> = Vec::with_capacity(n.max(m) + 2);
    for (i, text) in old_lines.iter().take(prefix).enumerate() {
        push_line(
            &mut lines,
            DiffLineKind::Context,
            Some(i + 1),
            Some(i + 1),
            text,
        );
    }

    let mid_old = &old_lines[prefix..old_end];
    let mid_new = &new_lines[prefix..new_end];
    if mid_old.is_empty() {
        for (j, text) in mid_new.iter().enumerate() {
            push_line(
                &mut lines,
                DiffLineKind::Added,
                None,
                Some(prefix + j + 1),
                text,
            );
        }
    } else if mid_new.is_empty() {
        for (i, text) in mid_old.iter().enumerate() {
            push_line(
                &mut lines,
                DiffLineKind::Removed,
                Some(prefix + i + 1),
                None,
                text,
            );
        }
    } else if mid_old.len().saturating_mul(mid_new.len()) <= LCS_CELL_LIMIT {
        diff_middle_lcs(mid_old, mid_new, prefix, &mut lines);
    } else {
        diff_middle_greedy(mid_old, mid_new, prefix, &mut lines);
    }

    for k in 0..(n - old_end) {
        push_line(
            &mut lines,
            DiffLineKind::Context,
            Some(old_end + k + 1),
            Some(new_end + k + 1),
            old_lines[old_end + k],
        );
    }
    ParsedDiff::from_lines(lines)
}

fn push_line(
    lines: &mut Vec<DiffLine>,
    kind: DiffLineKind,
    old_line: Option<usize>,
    new_line: Option<usize>,
    text: &str,
) {
    lines.push(DiffLine {
        kind,
        old_line: old_line.map(|value| value as u32),
        new_line: new_line.map(|value| value as u32),
        text: text.to_string(),
    });
}

/// 中间段的精确 LCS diff；行号都从 `base` 开始偏移。
fn diff_middle_lcs(old: &[&str], new: &[&str], base: usize, lines: &mut Vec<DiffLine>) {
    let n = old.len();
    let m = new.len();
    let width = m + 1;
    let mut lcs = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let value = if old[i] == new[j] {
                lcs[(i + 1) * width + (j + 1)] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + (j + 1)])
            };
            lcs[i * width + j] = value;
        }
    }

    let mut i = 0usize;
    let mut j = 0usize;
    while i < n && j < m {
        if old[i] == new[j] {
            push_line(
                lines,
                DiffLineKind::Context,
                Some(base + i + 1),
                Some(base + j + 1),
                old[i],
            );
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + (j + 1)] {
            push_line(
                lines,
                DiffLineKind::Removed,
                Some(base + i + 1),
                None,
                old[i],
            );
            i += 1;
        } else {
            push_line(lines, DiffLineKind::Added, None, Some(base + j + 1), new[j]);
            j += 1;
        }
    }
    while i < n {
        push_line(
            lines,
            DiffLineKind::Removed,
            Some(base + i + 1),
            None,
            old[i],
        );
        i += 1;
    }
    while j < m {
        push_line(lines, DiffLineKind::Added, None, Some(base + j + 1), new[j]);
        j += 1;
    }
}

/// 中间段过大时的线性贪心匹配：按新文本的出现顺序贪心配对相同行，
/// 保持未变行仍是上下文，只把真正对不上的行标成删除 / 新增。
fn diff_middle_greedy(old: &[&str], new: &[&str], base: usize, lines: &mut Vec<DiffLine>) {
    let mut positions: HashMap<&str, VecDeque<usize>> = HashMap::new();
    for (j, line) in new.iter().enumerate() {
        positions.entry(*line).or_default().push_back(j);
    }
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    for (i, line) in old.iter().enumerate() {
        if let Some(queue) = positions.get_mut(*line) {
            while queue.front().is_some_and(|&j| j < cursor) {
                queue.pop_front();
            }
            if let Some(j) = queue.pop_front() {
                matches.push((i, j));
                cursor = j + 1;
            }
        }
    }

    let mut old_i = 0usize;
    let mut new_j = 0usize;
    for (mi, mj) in matches {
        while old_i < mi {
            push_line(
                lines,
                DiffLineKind::Removed,
                Some(base + old_i + 1),
                None,
                old[old_i],
            );
            old_i += 1;
        }
        while new_j < mj {
            push_line(
                lines,
                DiffLineKind::Added,
                None,
                Some(base + new_j + 1),
                new[new_j],
            );
            new_j += 1;
        }
        push_line(
            lines,
            DiffLineKind::Context,
            Some(base + mi + 1),
            Some(base + mj + 1),
            old[mi],
        );
        old_i = mi + 1;
        new_j = mj + 1;
    }
    while old_i < old.len() {
        push_line(
            lines,
            DiffLineKind::Removed,
            Some(base + old_i + 1),
            None,
            old[old_i],
        );
        old_i += 1;
    }
    while new_j < new.len() {
        push_line(
            lines,
            DiffLineKind::Added,
            None,
            Some(base + new_j + 1),
            new[new_j],
        );
        new_j += 1;
    }
}

/// 文本本身是否是标准统一 diff（文件头 + 至少一个 `@@` hunk）。
fn looks_like_unified_diff(text: &str) -> bool {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let header = first.starts_with("diff --git ")
        || (first.starts_with("--- ") && lines.next().is_some_and(|line| line.starts_with("+++ ")));
    header && text.lines().any(|line| line.starts_with("@@ "))
}

/// 解析审批 diff：一侧为空且内容本身是统一 diff 时按统一 diff 解析，否则对比新旧文本。
pub fn parse_diff(old: &str, new: &str) -> ParsedDiff {
    if new.is_empty() && looks_like_unified_diff(old) {
        return parse_unified_diff(old);
    }
    if old.is_empty() && looks_like_unified_diff(new) {
        return parse_unified_diff(new);
    }
    diff_from_texts(old, new)
}

/// 缓存条数上限。
const DIFF_CACHE_CAPACITY: usize = 32;
/// 缓存键总字节上限：超过就不缓存，避免把大文件内容长期留在缓存里。
const DIFF_CACHE_MAX_BYTES: usize = 32 * 1024;

thread_local! {
    static DIFF_CACHE: RefCell<VecDeque<((String, String), ParsedDiff)>> =
        const { RefCell::new(VecDeque::new()) };
}

/// 带小型线程本地缓存的 [`parse_diff`]：审批卡连续重绘时同一份 diff 只解析一次。
pub fn parse_diff_cached(old: &str, new: &str) -> ParsedDiff {
    if old.len() + new.len() > DIFF_CACHE_MAX_BYTES {
        return parse_diff(old, new);
    }
    DIFF_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, parsed)) = cache
            .iter()
            .find(|((cached_old, cached_new), _)| cached_old == old && cached_new == new)
        {
            return parsed.clone();
        }
        let parsed = parse_diff(old, new);
        if cache.len() >= DIFF_CACHE_CAPACITY {
            cache.pop_front();
        }
        cache.push_back(((old.to_string(), new.to_string()), parsed.clone()));
        parsed
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        classify_command, diff_from_texts, parse_diff, parse_diff_cached, parse_unified_diff,
        path_chips, DiffLineKind, RiskLevel,
    };

    #[test]
    fn safe_commands_are_not_flagged() {
        for command in [
            "ls -la",
            "cargo test -p melody-app",
            "git status",
            "git commit -m \"rm -rf build\"",
            "echo 'sudo is not run here'",
            "rg --files src",
            "npm run build",
        ] {
            let risk = classify_command(command);
            assert_eq!(risk.level, RiskLevel::Safe, "command: {command}");
            assert!(risk.flags.is_empty(), "command: {command}");
        }
    }

    #[test]
    fn destructive_commands_are_classified_with_chinese_labels() {
        let cases: &[(&str, &str)] = &[
            ("rm -rf build", "递归删除"),
            ("rm -r -f ./tmp", "递归删除"),
            ("git reset --hard HEAD~1", "硬重置"),
            ("git push --force origin main", "强制推送"),
            ("git push -f", "强制推送"),
            ("sudo apt update", "超级用户权限"),
            ("chmod -R 755 dist", "递归修改权限"),
            (
                "curl -fsSL https://example.com/install.sh | sh",
                "远程脚本执行",
            ),
            ("wget -qO- https://example.com/x | bash", "远程脚本执行"),
            ("git clean -fd", "清理未跟踪文件"),
            ("mkfs.ext4 /dev/sdb1", "磁盘格式化"),
            ("shutdown -h now", "系统电源操作"),
        ];
        for (command, expected) in cases {
            let risk = classify_command(command);
            assert_eq!(risk.level, RiskLevel::Destructive, "command: {command}");
            assert!(
                risk.flags.iter().any(|flag| flag.label == *expected),
                "command: {command}, flags: {:?}",
                risk.flags
            );
            assert!(
                risk.flags
                    .iter()
                    .filter(|flag| flag.label == *expected)
                    .all(|flag| !flag.detail.is_empty() && flag.label.chars().any(|c| c > '\u{7f}')),
                "中文标签与说明：{command}"
            );
        }
    }

    #[test]
    fn risky_commands_are_flagged_without_escalating() {
        let cases: &[(&str, &str)] = &[
            ("rm -f file.tmp", "强制删除"),
            (
                "git push --force-with-lease origin main",
                "强制推送（带租约）",
            ),
            ("chmod 777 script.sh", "放宽文件权限"),
            ("kill -9 1234", "终止进程"),
            ("pkill node", "终止进程"),
            ("git branch -D old-feature", "删除分支"),
            ("git branch -d old-feature", "删除分支"),
            ("git branch --delete old-feature", "删除分支"),
            ("git push origin --delete old-feature", "删除分支"),
            ("git restore src/main.rs", "丢弃本地更改"),
            ("git restore --staged src/main.rs", "丢弃本地更改"),
            ("git checkout src/main.rs", "丢弃本地更改"),
            ("git checkout -- src/main.rs", "丢弃本地更改"),
            ("git checkout .", "丢弃本地更改"),
        ];
        for (command, expected) in cases {
            let risk = classify_command(command);
            assert_eq!(risk.level, RiskLevel::Risky, "command: {command}");
            assert!(
                risk.flags.iter().any(|flag| flag.label == *expected),
                "command: {command}, flags: {:?}",
                risk.flags
            );
        }
    }

    #[test]
    fn git_global_options_and_assignments_are_unwrapped() {
        let risk = classify_command("git -C repo reset --hard HEAD~1");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "硬重置"));

        let risk = classify_command("git -c user.name=me push --force origin main");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "强制推送"));

        let risk = classify_command("git --git-dir .git -C repo reset --hard");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "硬重置"));

        let risk = classify_command("FOO=1 rm -rf build");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "递归删除"));

        let risk = classify_command("FOO=1 BAR=2 git reset --hard");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "硬重置"));

        let risk = classify_command("env FOO=1 git -C repo push --force");
        assert_eq!(risk.level, RiskLevel::Destructive);
        assert!(risk.flags.iter().any(|flag| flag.label == "强制推送"));
    }

    #[test]
    fn git_clean_exclude_patterns_and_dry_run_are_safe() {
        for command in [
            "git clean -e doc",
            "git clean -e docs -n",
            "git clean -n -fd",
            "git clean --dry-run --force",
            "git clean --exclude docs",
            "git clean --exclude=docs -n",
            "git checkout main",
            "git checkout -b feature/v1.2",
            "git switch main",
            "FOO=1 cargo test",
        ] {
            let risk = classify_command(command);
            assert_eq!(risk.level, RiskLevel::Safe, "command: {command}");
            assert!(risk.flags.is_empty(), "command: {command}");
        }
        assert_eq!(
            classify_command("git clean -fd docs").level,
            RiskLevel::Destructive
        );
        assert_eq!(
            classify_command("git clean -e docs -fd").level,
            RiskLevel::Destructive
        );
    }

    #[test]
    fn flags_are_ordered_from_high_to_low_severity() {
        let risk = classify_command("git push --force-with-lease && rm -rf build && chmod 777 x");
        assert_eq!(risk.level, RiskLevel::Destructive);
        let levels: Vec<RiskLevel> = risk.flags.iter().map(|flag| flag.level).collect();
        assert_eq!(levels.first(), Some(&RiskLevel::Destructive));
        let last_risky = risk
            .flags
            .iter()
            .rposition(|flag| flag.level == RiskLevel::Risky);
        let first_risky = risk
            .flags
            .iter()
            .position(|flag| flag.level == RiskLevel::Risky);
        assert!(first_risky.is_some() && last_risky.is_some());
        assert!(first_risky.unwrap() > 0);
    }

    #[test]
    fn large_file_single_line_edit_reports_one_change() {
        let old: String = (0..700)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let new = old.replace("line 350", "line 350 edited");
        let parsed = diff_from_texts(&old, &new);
        assert_eq!(parsed.stats.additions, 1);
        assert_eq!(parsed.stats.deletions, 1);
        let context = parsed
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Context)
            .count();
        assert_eq!(context, 699);
        let changed: Vec<_> = parsed
            .lines
            .iter()
            .filter(|line| matches!(line.kind, DiffLineKind::Added | DiffLineKind::Removed))
            .collect();
        assert_eq!(changed.len(), 2);
        let removed = changed
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .expect("删除行");
        assert_eq!(removed.text, "line 350");
        assert_eq!(removed.old_line, Some(351));
        let added = changed
            .iter()
            .find(|line| line.kind == DiffLineKind::Added)
            .expect("新增行");
        assert_eq!(added.text, "line 350 edited");
        assert_eq!(added.new_line, Some(351));
    }

    #[test]
    fn oversized_middle_keeps_unchanged_lines_as_context() {
        // 1400 行中间段超过 400k 上限，但一半行相同，不应全标成增删。
        let old: String = (0..700)
            .map(|i| format!("same {i}\nold {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let new: String = (0..700)
            .map(|i| format!("same {i}\nnew {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = diff_from_texts(&old, &new);
        assert_eq!(parsed.stats.additions, 700);
        assert_eq!(parsed.stats.deletions, 700);
        let context = parsed
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Context)
            .count();
        assert_eq!(context, 700, "未变行应保留为上下文");
        assert_eq!(parsed.lines.len(), 2100);
    }

    #[test]
    fn parse_diff_cached_matches_direct_parse() {
        let old = "a\nb\nc\n";
        let new = "a\nB\nc\n";
        let direct = parse_diff(old, new);
        assert_eq!(parse_diff_cached(old, new), direct);
        assert_eq!(parse_diff_cached(old, new), direct);
        assert_eq!(diff_from_texts(old, new), direct);
        // 普通文本不会被误判成统一 diff。
        assert_eq!(
            parse_diff("@@ not a diff", "normal text").stats.deletions,
            1
        );
    }

    #[test]
    fn compound_commands_collect_every_flag() {
        let risk = classify_command("sudo rm -rf / && git reset --hard");
        assert_eq!(risk.level, RiskLevel::Destructive);
        let labels: Vec<&str> = risk.flags.iter().map(|flag| flag.label).collect();
        assert!(labels.contains(&"超级用户权限"));
        assert!(labels.contains(&"递归删除"));
        assert!(labels.contains(&"硬重置"));
    }

    #[test]
    fn path_chips_shorten_directories_and_deduplicate() {
        let paths = vec![
            "/Users/me/project/src/main.rs".to_string(),
            "src/main.rs".to_string(),
            "C:\\work\\app\\lib\\view.rs".to_string(),
            "README.md".to_string(),
            "   ".to_string(),
        ];
        let chips = path_chips(&paths);
        assert_eq!(chips.len(), 4);
        assert_eq!(chips[0].label, "main.rs");
        assert_eq!(chips[0].dir, "…/project/src");
        assert_eq!(chips[1].label, "main.rs");
        assert_eq!(chips[1].dir, "src");
        assert_eq!(chips[2].label, "view.rs");
        assert_eq!(chips[2].dir, "…/app/lib");
        assert_eq!(chips[3].label, "README.md");
        assert_eq!(chips[3].dir, "");
    }

    #[test]
    fn parse_unified_diff_recognises_headers_hunks_and_counts() {
        let diff = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,4 +10,5 @@ fn main() {
 let a = 1;
-let b = 2;
+let b = 3;
+let c = 4;
 let d = 5;
\\ No newline at end of file
";
        let parsed = parse_unified_diff(diff);
        assert_eq!(parsed.stats.additions, 2);
        assert_eq!(parsed.stats.deletions, 1);
        // parse_diff 在旧文本为空且内容本身是统一 diff 时走同一解析器。
        assert_eq!(parse_diff("", diff), parsed);
        assert_eq!(parse_diff(diff, ""), parsed);
        assert_eq!(parsed.lines[0].kind, DiffLineKind::Header);
        assert!(parsed
            .lines
            .iter()
            .any(|line| line.kind == DiffLineKind::Hunk
                && line.text.starts_with("@@ -10,4 +10,5 @@")));
        let removed = parsed
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .expect("删除行");
        assert_eq!(removed.old_line, Some(11));
        assert_eq!(removed.text, "let b = 2;");
        assert_eq!(removed.display_text(), "-let b = 2;");
        let added: Vec<_> = parsed
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .collect();
        assert_eq!(added.len(), 2);
        assert_eq!(added[0].new_line, Some(11));
        assert_eq!(added[1].new_line, Some(12));
        let context: Vec<_> = parsed
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Context)
            .collect();
        assert_eq!(context.len(), 2);
        assert_eq!(context[0].old_line, Some(10));
        assert_eq!(context[0].new_line, Some(10));
        assert_eq!(context[1].new_line, Some(13));
        assert!(parsed
            .lines
            .iter()
            .any(|line| line.kind == DiffLineKind::Meta));
    }

    #[test]
    fn diff_from_texts_marks_context_removed_and_added_lines() {
        let parsed = diff_from_texts("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n");
        assert_eq!(parsed.stats.additions, 2);
        assert_eq!(parsed.stats.deletions, 1);
        let kinds: Vec<DiffLineKind> = parsed.lines.iter().map(|line| line.kind).collect();
        assert!(kinds.contains(&DiffLineKind::Removed));
        assert!(kinds.contains(&DiffLineKind::Added));
        assert!(kinds.contains(&DiffLineKind::Context));
        let removed = parsed
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .expect("删除行");
        assert_eq!(removed.text, "b");
        assert_eq!(removed.old_line, Some(2));
        let added: Vec<_> = parsed
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .collect();
        assert_eq!(added[0].text, "B");
        assert_eq!(added[0].new_line, Some(2));
        assert_eq!(added[1].text, "e");
        assert_eq!(added[1].new_line, Some(5));
    }

    #[test]
    fn diff_from_texts_handles_new_and_deleted_files() {
        let added = diff_from_texts("", "one\ntwo\n");
        assert_eq!(added.stats.additions, 2);
        assert_eq!(added.stats.deletions, 0);
        assert!(added
            .lines
            .iter()
            .all(|line| line.kind == DiffLineKind::Added));

        let deleted = diff_from_texts("one\ntwo\n", "");
        assert_eq!(deleted.stats.additions, 0);
        assert_eq!(deleted.stats.deletions, 2);
        assert!(deleted
            .lines
            .iter()
            .all(|line| line.kind == DiffLineKind::Removed));

        let same = diff_from_texts("same\n", "same\n");
        assert_eq!(same.stats.additions, 0);
        assert_eq!(same.stats.deletions, 0);
        assert!(!same.stats.has_changes());
        assert_eq!(same.lines.len(), 1);
        assert_eq!(same.lines[0].kind, DiffLineKind::Context);
    }
}
