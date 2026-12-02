//! `host:http` 桥接：域名白名单 + 后台异步执行。
//!
//! # 为什么是「异步作业」而不是同步阻塞调用
//!
//! 宿主的所有插件调用都发生在 GPUI 渲染线程上（`render` / `dispatch`）。
//! 如果 `host:http` 在导入里同步发请求，一次慢网络就会卡住整个界面——这正是
//! 本工程反复强调的红线。因此这里的 ABI 是两段式：
//!
//! 1. 插件调用 `{"op":"request", …}` → 立即拿到 `job_id`，真正的 HTTP 请求由
//!    一条**独立的常驻工作线程**执行（空闲时阻塞在 `mpsc::recv`，占 0% CPU）；
//! 2. 插件在后续任意一次 `render` / `dispatch` 里用 `{"op":"poll","job_id":n}`
//!    取结果（`pending` / `done` / `failed`）。
//!
//! 这样渲染线程永远只做「入队」与「查表」两件 O(1) 的事。

use std::{
    collections::BTreeMap,
    io::Write as _,
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::error::HostApiError;

/// 单次响应体上限（1 MiB，超出后截断）。
pub const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
/// 同时排队中的请求上限。
pub const MAX_PENDING_JOBS: usize = 16;
/// 内存里保留的已完成作业数量（超出后丢弃最旧的已完成作业）。
pub const MAX_RETAINED_JOBS: usize = 64;
/// 默认单次请求超时。
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// URL 长度上限。
pub const MAX_HTTP_URL_LEN: usize = 2048;
/// 允许的 HTTP 方法。
pub const ALLOWED_METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// 一次 HTTP 请求（插件侧 JSON 映射）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequest {
    /// 完整 URL（必须带 `http://` / `https://`）。
    pub url: String,
    /// 方法，默认 `GET`。
    #[serde(default = "default_method")]
    pub method: String,
    /// 额外请求头。
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// 请求体（`None` 表示不带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

fn default_method() -> String {
    "GET".to_string()
}

impl HttpRequest {
    /// 构造一个 GET 请求。
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".to_string(),
            headers: BTreeMap::new(),
            body: None,
        }
    }

    /// 校验 URL / 方法 / 请求头。
    pub fn validate(&self) -> Result<UrlParts, String> {
        let method = self.method.to_ascii_uppercase();
        if !ALLOWED_METHODS.contains(&method.as_str()) {
            return Err(format!("不支持的 HTTP 方法：`{}`", self.method));
        }
        for (name, value) in &self.headers {
            if name.is_empty()
                || name.contains(':')
                || name.contains('\r')
                || name.contains('\n')
                || value.contains('\r')
                || value.contains('\n')
            {
                return Err(format!("非法请求头：`{name}`"));
            }
        }
        if let Some(body) = &self.body {
            if body.len() > MAX_HTTP_BODY_BYTES {
                return Err(format!(
                    "请求体长度 {} 超过上限 {MAX_HTTP_BODY_BYTES}",
                    body.len()
                ));
            }
        }
        parse_url(&self.url)
    }
}

/// 解析后的 URL 片段（只保留白名单比对需要的信息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParts {
    /// `http` / `https`。
    pub scheme: String,
    /// 小写主机名。
    pub host: String,
    /// 显式端口（缺省为 `None`）。
    pub port: Option<u16>,
}

/// 从 URL 中解析 scheme / host / port。
///
/// 显式拒绝 userinfo（`https://allowed.com@evil.com` 这类白名单绕过写法）、
/// 空白、反斜杠与 IPv6 字面量——插件需要主机名，而不是任意 authority 解析器。
pub fn parse_url(url: &str) -> Result<UrlParts, String> {
    if url.is_empty() || url.len() > MAX_HTTP_URL_LEN {
        return Err(format!("URL 长度非法（上限 {MAX_HTTP_URL_LEN}）"));
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || c.is_control())
    {
        return Err("URL 不能包含空白 / 反斜杠 / 控制字符".to_string());
    }
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "URL 必须带 `http://` 或 `https://` 前缀".to_string())?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("不支持的协议：`{scheme}`"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..authority_end).unwrap_or_default();
    if authority.is_empty() {
        return Err("URL 缺少主机名".to_string());
    }
    if authority.contains('@') {
        return Err("URL 不能包含 userinfo（`@`）".to_string());
    }
    if authority.starts_with('[') {
        return Err("暂不支持 IPv6 字面量，请使用域名".to_string());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let port = port
                .parse::<u16>()
                .map_err(|_| format!("端口非法：`{port}`"))?;
            (host, Some(port))
        }
        None => (authority, None),
    };
    if host.is_empty() {
        return Err("URL 缺少主机名".to_string());
    }
    let host = host.to_ascii_lowercase();
    let valid_host = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    if !valid_host {
        return Err(format!("主机名非法：`{host}`"));
    }
    Ok(UrlParts { scheme, host, port })
}

/// 判断 `host:port` 是否命中白名单。
///
/// 规则：
/// - `example.com` 只匹配同名主机；
/// - `*.example.com` 匹配其子域（也匹配 apex，便于用户书写）；
/// - 白名单条目可带端口，带端口时必须精确匹配；不带端口时不限制端口。
pub fn domain_allowed(whitelist: &[String], host: &str, port: Option<u16>) -> bool {
    let host = host.to_ascii_lowercase();
    whitelist.iter().any(|rule| {
        let rule = rule.trim().to_ascii_lowercase();
        if rule.is_empty() {
            return false;
        }
        let (rule_host, rule_port) = match rule.rsplit_once(':') {
            Some((rule_host, rule_port)) => match rule_port.parse::<u16>() {
                Ok(port) => (rule_host.to_string(), Some(port)),
                // 不是端口（例如 IPv6 或坏数据）：整条规则当作主机名。
                Err(_) => (rule, None),
            },
            None => (rule, None),
        };
        if let Some(rule_port) = rule_port {
            if port != Some(rule_port) {
                return false;
            }
        }
        match rule_host.strip_prefix("*.") {
            Some(suffix) => host == suffix || host.ends_with(&format!(".{suffix}")),
            None => host == rule_host,
        }
    })
}

/// 一次完成的 HTTP 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应体（UTF-8，超限截断）。
    pub body: String,
    /// 是否因为超过 [`MAX_HTTP_BODY_BYTES`] 被截断。
    pub truncated: bool,
}

/// 作业状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpJob {
    /// 已入队 / 正在执行。
    Pending,
    /// 完成。
    Done(HttpResponse),
    /// 失败（网络错误 / 超时 / 非 2xx 之外的传输错误）。
    Failed(String),
}

/// HTTP 传输层抽象。
///
/// 默认实现走系统 `curl`（macOS / Windows 10+ 自带），因此宿主不需要引入
/// TLS 依赖，也不会把任何网络栈塞进插件沙箱。测试可注入假实现。
pub trait HttpTransport: Send + Sync {
    /// 执行一次请求；`timeout` 与 `max_body` 由 [`HttpRuntime`] 统一约束。
    fn execute(
        &self,
        request: &HttpRequest,
        timeout: Duration,
        max_body: usize,
    ) -> Result<HttpResponse, String>;
}

/// 基于系统 `curl` 的传输实现。
#[derive(Debug, Clone, Default)]
pub struct CurlTransport;

impl HttpTransport for CurlTransport {
    fn execute(
        &self,
        request: &HttpRequest,
        timeout: Duration,
        max_body: usize,
    ) -> Result<HttpResponse, String> {
        request.validate()?;
        let seconds = timeout.as_secs().max(1);
        let mut command = Command::new("curl");
        command
            .arg("--silent")
            .arg("--show-error")
            // 不跟随重定向：白名单只校验了首个 URL，自动跳转会把请求带到
            // 任意域名（典型 SSRF 绕过）。3xx 原样返回，插件想跳转就再用
            // 新 URL 发一次请求，届时会重新过一遍域名白名单。
            .arg("--max-redirs")
            .arg("0")
            .arg("--max-filesize")
            .arg(max_body.to_string())
            .arg("--max-time")
            .arg(seconds.to_string())
            .arg("--request")
            .arg(request.method.to_ascii_uppercase())
            .arg("--write-out")
            .arg("\n%{http_code}")
            .arg("--url")
            .arg(&request.url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &request.headers {
            command.arg("--header").arg(format!("{name}: {value}"));
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动 curl：{error}"))?;
        if let Some(body) = &request.body {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(body.as_bytes())
                    .map_err(|error| format!("写入请求体失败：{error}"))?;
            }
        }
        let output = child
            .wait_with_output()
            .map_err(|error| format!("等待 curl 失败：{error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                format!("curl 退出码 {:?}", output.status.code())
            } else {
                stderr
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let (body, status_text) = match stdout.rsplit_once('\n') {
            Some((body, status)) => (body.to_string(), status.trim().to_string()),
            None => (stdout, String::new()),
        };
        let status = status_text
            .parse::<u16>()
            .map_err(|_| format!("无法解析 HTTP 状态码：`{status_text}`"))?;
        let (body, truncated) = if body.len() > max_body {
            (truncate_utf8(body, max_body), true)
        } else {
            (body, false)
        };
        Ok(HttpResponse {
            status,
            body,
            truncated,
        })
    }
}

fn truncate_utf8(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    text
}

type JobMessage = (u64, String, HttpRequest);

/// 作业表里的一条记录：作业归属 + 状态。
///
/// 归属（`owner`）是插件 id：作业 id 在运行时内是连续的，如果不校验归属，
/// 插件 A 就能 `poll` 到插件 B 的响应体（跨插件数据泄露）。
struct JobEntry {
    owner: String,
    job: HttpJob,
}

struct JobTable {
    jobs: BTreeMap<u64, JobEntry>,
    next_id: u64,
    pending: usize,
}

/// 异步 HTTP 运行时（入队 + 轮询）。
pub struct HttpRuntime {
    transport: Arc<dyn HttpTransport>,
    timeout: Duration,
    max_body: usize,
    table: Arc<Mutex<JobTable>>,
    sender: OnceLock<mpsc::Sender<JobMessage>>,
}

impl std::fmt::Debug for HttpRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpRuntime")
            .field("timeout", &self.timeout)
            .field("max_body", &self.max_body)
            .finish_non_exhaustive()
    }
}

impl HttpRuntime {
    /// 用给定传输层构造。
    pub fn new(transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            transport,
            timeout: DEFAULT_HTTP_TIMEOUT,
            max_body: MAX_HTTP_BODY_BYTES,
            table: Arc::new(Mutex::new(JobTable {
                jobs: BTreeMap::new(),
                next_id: 1,
                pending: 0,
            })),
            sender: OnceLock::new(),
        }
    }

    /// 默认运行时（系统 `curl`）。
    pub fn with_curl() -> Self {
        Self::new(Arc::new(CurlTransport))
    }

    /// 调整超时（测试用）。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 是否已启动后台工作线程（诊断 / 测试：确认空闲时没有额外线程）。
    pub fn worker_started(&self) -> bool {
        self.sender.get().is_some()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, JobTable>, HostApiError> {
        self.table.lock().map_err(|_| HostApiError::LockPoisoned)
    }

    fn sender(&self) -> Result<&mpsc::Sender<JobMessage>, HostApiError> {
        if let Some(sender) = self.sender.get() {
            return Ok(sender);
        }
        let (sender, receiver) = mpsc::channel::<JobMessage>();
        let table = Arc::clone(&self.table);
        let transport = Arc::clone(&self.transport);
        let timeout = self.timeout;
        let max_body = self.max_body;
        std::thread::Builder::new()
            .name("melody-plugin-http".to_string())
            .spawn(move || {
                // 空闲时阻塞在 recv 上：不 spin、不轮询，空闲 CPU 为 0%。
                while let Ok((job_id, owner, request)) = receiver.recv() {
                    let result = transport.execute(&request, timeout, max_body);
                    let Ok(mut table) = table.lock() else {
                        continue;
                    };
                    table.pending = table.pending.saturating_sub(1);
                    let job = match result {
                        Ok(response) => HttpJob::Done(response),
                        Err(error) => HttpJob::Failed(error),
                    };
                    table.jobs.insert(job_id, JobEntry { owner, job });
                    prune(&mut table);
                }
            })
            .map_err(|error| HostApiError::Http(format!("启动 HTTP 工作线程失败：{error}")))?;
        // 竞争失败说明另一个线程已经启动了工作线程，丢弃自己的 sender 即可。
        let _ = self.sender.set(sender);
        self.sender
            .get()
            .ok_or_else(|| HostApiError::Http("HTTP 工作线程不可用".to_string()))
    }

    /// 入队一个请求（`owner` 是插件 id），立即返回作业 id。
    pub fn submit(&self, owner: &str, request: &HttpRequest) -> Result<u64, HostApiError> {
        request.validate().map_err(HostApiError::Http)?;
        let sender = self.sender()?.clone();
        let job_id = {
            let mut table = self.lock()?;
            if table.pending >= MAX_PENDING_JOBS {
                return Err(HostApiError::Http(format!(
                    "同时进行中的 HTTP 请求不能超过 {MAX_PENDING_JOBS} 个"
                )));
            }
            let job_id = table.next_id;
            table.next_id = table.next_id.wrapping_add(1);
            table.jobs.insert(
                job_id,
                JobEntry {
                    owner: owner.to_string(),
                    job: HttpJob::Pending,
                },
            );
            table.pending += 1;
            prune(&mut table);
            job_id
        };
        sender
            .send((job_id, owner.to_string(), request.clone()))
            .map_err(|_| HostApiError::Http("HTTP 工作线程已退出".to_string()))?;
        Ok(job_id)
    }

    /// 查询作业状态；未知 id 或不属于 `owner` 时返回 `None`。
    pub fn poll(&self, owner: &str, job_id: u64) -> Result<Option<HttpJob>, HostApiError> {
        let table = self.lock()?;
        match table.jobs.get(&job_id) {
            Some(entry) if entry.owner == owner => Ok(Some(entry.job.clone())),
            _ => Ok(None),
        }
    }

    /// 已完成但尚未被取走的作业数量（诊断用）。
    pub fn finished_count(&self) -> Result<usize, HostApiError> {
        Ok(self
            .lock()?
            .jobs
            .values()
            .filter(|entry| !matches!(entry.job, HttpJob::Pending))
            .count())
    }
}

fn prune(table: &mut JobTable) {
    while table.jobs.len() > MAX_RETAINED_JOBS {
        let finished = table
            .jobs
            .iter()
            .find(|(_, entry)| !matches!(entry.job, HttpJob::Pending))
            .map(|(id, _)| *id);
        let Some(finished) = finished else {
            break;
        };
        table.jobs.remove(&finished);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn parse_url_extracts_host_and_port() {
        let parts =
            parse_url("https://Api.Example.com/v1/x?q=1").unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(parts.scheme, "https");
        assert_eq!(parts.host, "api.example.com");
        assert_eq!(parts.port, None);

        let parts =
            parse_url("http://example.com:8080/x").unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(parts.port, Some(8080));

        for bad in [
            "",
            "example.com/x",
            "ftp://example.com/x",
            "https://evil.com@example.com/x",
            "https://exa mple.com/x",
            "https://example.com\\x",
            "https://[::1]/x",
            "https://:80/x",
        ] {
            assert!(parse_url(bad).is_err(), "`{bad}` 必须被拒绝");
        }
    }

    #[test]
    fn domain_whitelist_matches_exact_and_wildcard_rules() {
        let rules = vec![
            "example.com".to_string(),
            "*.trusted.dev".to_string(),
            "api.internal:8443".to_string(),
        ];
        assert!(domain_allowed(&rules, "example.com", None));
        assert!(!domain_allowed(&rules, "evil.com", None));
        assert!(!domain_allowed(&rules, "sub.example.com", None));
        assert!(domain_allowed(&rules, "a.trusted.dev", None));
        assert!(domain_allowed(&rules, "trusted.dev", None));
        assert!(!domain_allowed(&rules, "nottrusted.dev", None));
        assert!(domain_allowed(&rules, "api.internal", Some(8443)));
        assert!(!domain_allowed(&rules, "api.internal", Some(443)));
        assert!(!domain_allowed(&[], "example.com", None));
    }

    #[test]
    fn request_validation_rejects_unsafe_headers() {
        let mut request = HttpRequest::get("https://example.com");
        assert!(request.validate().is_ok());
        request.method = "TRACE".to_string();
        assert!(request.validate().is_err());
        let mut request = HttpRequest::get("https://example.com");
        request
            .headers
            .insert("x-bad".to_string(), "a\r\nx-evil: 1".to_string());
        assert!(request.validate().is_err());
    }

    /// 假传输层：记录收到的请求并立即返回。
    struct FakeTransport;

    impl HttpTransport for FakeTransport {
        fn execute(
            &self,
            request: &HttpRequest,
            _timeout: Duration,
            _max_body: usize,
        ) -> Result<HttpResponse, String> {
            if request.url.contains("fail") {
                return Err("boom".to_string());
            }
            Ok(HttpResponse {
                status: 200,
                body: format!("ok:{}", request.url),
                truncated: false,
            })
        }
    }

    fn wait_for<F>(runtime: &HttpRuntime, job_id: u64, done: F) -> Option<HttpJob>
    where
        F: Fn(&HttpJob) -> bool,
    {
        for _ in 0..200 {
            let job = runtime.poll("melody.demo", job_id).ok().flatten();
            if job.as_ref().is_some_and(&done) {
                return job;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn jobs_run_on_a_background_thread_and_report_results() -> TestResult {
        let runtime = HttpRuntime::new(Arc::new(FakeTransport));
        assert!(!runtime.worker_started(), "空闲时不得启动工作线程");

        let job_id = runtime.submit("melody.demo", &HttpRequest::get("https://example.com/x"))?;
        assert!(runtime.worker_started());
        let job = wait_for(&runtime, job_id, |job| matches!(job, HttpJob::Done(_)))
            .ok_or("作业必须在后台完成")?;
        match job {
            HttpJob::Done(response) => {
                assert_eq!(response.status, 200);
                assert_eq!(response.body, "ok:https://example.com/x");
            }
            other => panic!("意外状态：{other:?}"),
        }

        // 其他插件看不到这个作业（作业 id 连续，必须校验归属）。
        assert!(runtime.poll("melody.other", job_id)?.is_none());

        let failing = runtime.submit(
            "melody.demo",
            &HttpRequest::get("https://fail.example.com/x"),
        )?;
        let job = wait_for(&runtime, failing, |job| matches!(job, HttpJob::Failed(_)))
            .ok_or("失败必须被记录")?;
        assert!(matches!(job, HttpJob::Failed(_)));
        assert!(runtime.poll("melody.demo", 9999)?.is_none());
        assert!(runtime
            .submit("melody.demo", &HttpRequest::get("file:///etc/passwd"))
            .is_err());
        Ok(())
    }
}
