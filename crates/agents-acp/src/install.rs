//! 受管安装：把固定版本的 npx 包装进应用自己的前缀，直接从安装目录启动。
//!
//! 目的不是替代 npm，而是让「装了什么版本」可回答、可替换：
//! - 安装目录 `<root>/<agent id>/<version>`，卸载 = 删目录；
//! - 启动用 `node_modules/.bin/<bin>`，不再每次经 `npx` 解析；
//! - 版本由注册表 pin，升级 = 装进新版本目录并改写启动路径。
//!
//! 只做同步的进程调用，调用方负责放进阻塞任务里跑。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 在 `prefix` 下安装 `<package>@<version>`。
///
/// npm 会把包解到 `prefix/node_modules`，可执行文件链接到
/// `prefix/node_modules/.bin`。失败时返回 stderr（末尾 4 KiB）以便界面展示。
pub fn npm_install(prefix: &Path, package: &str, version: &str) -> Result<(), String> {
    if package.trim().is_empty() {
        return Err("包名为空，无法安装".to_string());
    }
    std::fs::create_dir_all(prefix)
        .map_err(|error| format!("创建安装目录失败：{}：{error}", prefix.display()))?;
    let spec = format!("{package}@{version}");
    let program = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let output = Command::new(program)
        .arg("install")
        .arg("--prefix")
        .arg(prefix)
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--loglevel=error")
        .arg(&spec)
        .output()
        .map_err(|error| format!("启动 npm 失败：{error}（需要本机安装 Node.js）"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "npm 安装 {spec} 失败（退出码 {:?}）：{}",
        output.status.code(),
        tail(&output.stderr, &output.stdout, 4096)
    ))
}

/// 删除某个 Agent 的全部受管安装版本。
pub fn remove_agent(root: &Path, agent_id: &str) -> std::io::Result<()> {
    let dir = root.join(agent_id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// 安装目录里某个入口是否就绪（安装成功但缺入口说明包结构变了）。
pub fn installed_bin(prefix: &Path, bin: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        format!("{bin}.cmd")
    } else {
        bin.to_string()
    };
    let path = prefix.join("node_modules").join(".bin").join(name);
    path.is_file().then_some(path)
}

fn tail(stderr: &[u8], stdout: &[u8], limit: usize) -> String {
    let source = if stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
        stderr
    } else {
        stdout
    };
    let start = source.len().saturating_sub(limit);
    let text = String::from_utf8_lossy(&source[start..]).trim().to_string();
    if text.is_empty() {
        "（npm 没有输出）".to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_prefers_stderr_and_keeps_the_end() {
        let text = tail(b"first\nlast line\n", b"stdout\n", 12);
        assert!(text.ends_with("last line\n") || text.ends_with("last line"));
        assert_eq!(tail(b"", b"", 10), "（npm 没有输出）");
    }
}
