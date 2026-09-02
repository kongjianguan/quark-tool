//! Rust HTTP backend for Quark Flow.
//!
//! The desktop shell owns this server so a packaged app does not need a Python
//! runtime. The JSON route shapes intentionally match the existing WebView.

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use bytes::Bytes;
use futures_util::StreamExt;
use image::{DynamicImage, ImageFormat, Luma};
use qrcode::QrCode;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fmt::{Display, Formatter};
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::sleep;
use tower_http::cors::{Any, CorsLayer};
use uuid::Uuid;

pub const BACKEND_HOST: &str = "127.0.0.1";
pub const BACKEND_PORT: u16 = 8321;

const UA_WEB: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/139.0.0.0 Safari/537.36";
const UA_QUARK: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
const UOP_QR_TOKEN: &str = "https://uop.quark.cn/cas/ajax/getTokenForQrcodeLogin";
const UOP_QR_POLL: &str = "https://uop.quark.cn/cas/ajax/getServiceTicketByQrcodeToken";
const ACCOUNT_INFO: &str = "https://pan.quark.cn/account/info";
const DRIVE_API: &str = "https://drive.quark.cn/1/clouddrive";
const FILE_DOWNLOAD_API: &str = "https://drive.quark.cn/1/clouddrive/file/download?pr=ucpro&fr=pc";

#[derive(Debug, Clone)]
pub(crate) struct QuarkError {
    detail: String,
    code: Option<i64>,
    status: Option<u16>,
}

impl QuarkError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            code: None,
            status: None,
        }
    }

    fn with_code(detail: impl Into<String>, code: Option<i64>) -> Self {
        Self {
            detail: detail.into(),
            code,
            status: None,
        }
    }

    fn http(detail: impl Into<String>, status: u16) -> Self {
        Self {
            detail: detail.into(),
            code: None,
            status: Some(status),
        }
    }

    fn is_auth(&self) -> bool {
        let text = self.detail.to_ascii_lowercase();
        self.status == Some(401)
            || self.status == Some(403)
            || [
                "auth",
                "login",
                "cookie",
                "401",
                "403",
                "登录",
                "鉴权",
                "认证",
                "授权",
                "未登录",
            ]
            .iter()
            .any(|term| text.contains(term))
    }

    fn is_size_limit(&self) -> bool {
        self.code == Some(23018) || self.detail.to_ascii_lowercase().contains("size limit")
    }

    fn is_share_token(&self) -> bool {
        let text = self.detail.to_ascii_lowercase();
        text.contains("stoken") || text.contains("share token") || text.contains("分享令牌")
    }
}

impl Display for QuarkError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl From<reqwest::Error> for QuarkError {
    fn from(error: reqwest::Error) -> Self {
        Self::new(format!("网络请求失败: {error}"))
    }
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    detail: String,
    auth_required: bool,
}

impl ApiError {
    fn bad_request(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            detail: detail.into(),
            auth_required: false,
        }
    }

    fn not_found(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            detail: detail.into(),
            auth_required: false,
        }
    }

    fn from_quark(error: QuarkError) -> Self {
        let auth_required = error.is_auth();
        let status = if auth_required {
            StatusCode::UNAUTHORIZED
        } else if error.status.is_some_and(|value| value >= 500) {
            StatusCode::BAD_GATEWAY
        } else {
            StatusCode::BAD_REQUEST
        };
        Self {
            status,
            detail: error.detail,
            auth_required,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut headers = HeaderMap::new();
        if self.auth_required {
            headers.insert("x-quark-auth-required", HeaderValue::from_static("1"));
        }
        (self.status, headers, Json(json!({ "detail": self.detail }))).into_response()
    }
}

#[derive(Clone, Serialize)]
pub struct ShareItem {
    pub fid: String,
    pub name: String,
    pub is_dir: bool,
    pub size: i64,
    pub file_type: Value,
    pub share_fid_token: String,
    pub include_items: Value,
    pub pdir_fid: String,
    pub updated_at: Value,
}

#[derive(Clone)]
pub struct ShareContext {
    pub pwd_id: String,
    pub passcode: String,
    pub stoken: String,
    pub files: HashMap<String, ShareItem>,
}

#[derive(Clone)]
pub struct QuarkClient {
    http: Client,
    data_dir: Arc<PathBuf>,
    cookie: Arc<RwLock<String>>,
    auth_lock: Arc<tokio::sync::Mutex<()>>,
}

impl QuarkClient {
    pub fn new(data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|error| format!("创建数据目录失败: {error}"))?;
        let cookie_file = data_dir.join("cookies.json");
        let cookie = fs::read_to_string(&cookie_file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("cookie")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let http = Client::builder()
            .user_agent(UA_WEB)
            .pool_max_idle_per_host(96)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|error| format!("创建 HTTP 客户端失败: {error}"))?;
        Ok(Self {
            http,
            data_dir: Arc::new(data_dir),
            cookie: Arc::new(RwLock::new(cookie)),
            auth_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    fn cookie_file(&self) -> PathBuf {
        self.data_dir.join("cookies.json")
    }

    fn cookie_string(&self) -> String {
        self.cookie
            .read()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    fn save_cookie(&self) -> Result<(), QuarkError> {
        let payload = json!({
            "cookie": self.cookie_string(),
            "updated_at": unix_seconds(),
        });
        fs::write(
            self.cookie_file(),
            serde_json::to_vec(&payload).map_err(|error| QuarkError::new(error.to_string()))?,
        )
        .map_err(|error| QuarkError::new(format!("保存 Cookie 失败: {error}")))
    }

    fn headers(&self, quark_ua: bool, referer: bool, cookie: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_static(if quark_ua { UA_QUARK } else { UA_WEB }),
        );
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("application/json, text/plain, */*"),
        );
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("zh-CN,zh;q=0.9"),
        );
        if referer {
            headers.insert(
                header::ORIGIN,
                HeaderValue::from_static("https://pan.quark.cn"),
            );
            headers.insert(
                header::REFERER,
                HeaderValue::from_static("https://pan.quark.cn/"),
            );
        }
        let value = cookie
            .map(str::to_owned)
            .unwrap_or_else(|| self.cookie_string());
        if !value.is_empty() {
            if let Ok(header_value) = HeaderValue::from_str(&value) {
                headers.insert(header::COOKIE, header_value);
            }
        }
        headers
    }

    fn set_cookie_value(&self, name: &str, value: &str) -> bool {
        let Ok(mut cookie) = self.cookie.write() else {
            return false;
        };
        let prefix = format!("{name}=");
        let mut parts: Vec<String> = cookie
            .split("; ")
            .filter(|part| !part.starts_with(&prefix))
            .map(str::to_owned)
            .collect();
        parts.push(format!("{name}={value}"));
        let changed = *cookie != parts.join("; ");
        *cookie = parts.join("; ");
        changed
    }

    fn merge_response_cookies(&self, headers: &HeaderMap, all: bool) {
        let mut changed = false;
        for value in headers.get_all(header::SET_COOKIE).iter() {
            let Ok(raw) = value.to_str() else {
                continue;
            };
            let Some(pair) = raw.split(';').next() else {
                continue;
            };
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            if all || matches!(name, "__puus" | "__pus") {
                changed |= self.set_cookie_value(name, value);
            }
        }
        if changed {
            let _ = self.save_cookie();
        }
    }

    async fn response_json(
        &self,
        response: reqwest::Response,
        all_cookies: bool,
    ) -> Result<Value, QuarkError> {
        let status = response.status();
        let headers = response.headers().clone();
        let text = response.text().await?;
        self.merge_response_cookies(&headers, all_cookies);
        let payload = serde_json::from_str::<Value>(&text)
            .map_err(|error| QuarkError::new(format!("响应不是 JSON: {error}")))?;
        if !status.is_success() {
            let detail = payload
                .get("message")
                .or_else(|| payload.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("请求失败")
                .to_owned();
            return Err(QuarkError {
                detail: format!("{detail}: HTTP {}", status.as_u16()),
                code: payload.get("code").and_then(value_i64),
                status: Some(status.as_u16()),
            });
        }
        Ok(payload)
    }

    fn api_data(payload: Value, context: &str) -> Result<Value, QuarkError> {
        let code = payload.get("code").and_then(value_i64);
        if code != Some(0) {
            let message = payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            return Err(QuarkError::with_code(format!("{context}: {message}"), code));
        }
        Ok(payload.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn ensure_puus(&self, force: bool) -> Result<(), QuarkError> {
        if !force
            && self
                .cookie_string()
                .split("; ")
                .any(|part| part.starts_with("__puus="))
        {
            return Ok(());
        }
        let _guard = self.auth_lock.lock().await;
        if !force
            && self
                .cookie_string()
                .split("; ")
                .any(|part| part.starts_with("__puus="))
        {
            return Ok(());
        }
        let stripped = self
            .cookie_string()
            .split("; ")
            .filter(|part| !part.starts_with("__puus="))
            .collect::<Vec<_>>()
            .join("; ");
        let response = self
            .http
            .get(format!("{DRIVE_API}/config"))
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .headers(self.headers(false, true, Some(&stripped)))
            .send()
            .await?;
        let _ = self.response_json(response, false).await?;
        if !self
            .cookie_string()
            .split("; ")
            .any(|part| part.starts_with("__puus="))
        {
            return Err(QuarkError::new("服务端未下发 __puus 会话 Cookie"));
        }
        Ok(())
    }

    pub async fn account_info(&self) -> Result<Value, QuarkError> {
        let response = self
            .http
            .get(ACCOUNT_INFO)
            .headers(self.headers(false, true, None))
            .send()
            .await?;
        let payload = self.response_json(response, false).await?;
        let valid = payload
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || payload.get("code").and_then(Value::as_str) == Some("OK");
        if !valid {
            return Err(QuarkError::new(
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("未登录或 Cookie 已失效"),
            ));
        }
        Ok(payload)
    }

    pub async fn is_logged_in(&self) -> bool {
        !self.cookie_string().is_empty() && self.account_info().await.is_ok()
    }

    pub fn logout(&self) -> Result<(), QuarkError> {
        if let Ok(mut cookie) = self.cookie.write() {
            cookie.clear();
        }
        let _ = fs::remove_file(self.cookie_file());
        Ok(())
    }

    pub async fn start_qr_login(&self) -> Result<(String, String, String), QuarkError> {
        let request_id = Uuid::new_v4().to_string();
        let response = self
            .http
            .get(UOP_QR_TOKEN)
            .query(&[
                ("client_id", "532"),
                ("v", "1.2"),
                ("request_id", request_id.as_str()),
            ])
            .headers(self.headers(false, false, None))
            .send()
            .await?;
        let payload = self.response_json(response, false).await?;
        if payload.get("status").and_then(value_i64) != Some(2_000_000) {
            return Err(QuarkError::new(
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("获取登录二维码失败"),
            ));
        }
        let token = payload
            .pointer("/data/members/token")
            .and_then(Value::as_str)
            .ok_or_else(|| QuarkError::new("二维码响应中缺少 token"))?
            .to_owned();
        let qr_url = format!(
            "https://su.quark.cn/4_eMHBJ?token={token}&client_id=532&ssb=weblogin&uc_param_str=&uc_biz_str=S:custom|OPT:SAREA@0|OPT:IMMERSIVE@1|OPT:BACK_BTN_STYLE@0"
        );
        Ok((token, qr_url, request_id))
    }

    pub async fn qr_login_status(
        &self,
        qr_token: &str,
        request_id: &str,
    ) -> Result<String, QuarkError> {
        let response = self
            .http
            .get(UOP_QR_POLL)
            .query(&[
                ("client_id", "532"),
                ("v", "1.2"),
                ("token", qr_token),
                ("request_id", request_id),
            ])
            .headers(self.headers(false, false, None))
            .send()
            .await?;
        let payload = self.response_json(response, true).await?;
        let status = payload.get("status").and_then(value_i64);
        if status == Some(2_000_000) {
            if let Some(ticket) = payload
                .pointer("/data/members/service_ticket")
                .and_then(Value::as_str)
            {
                self.finish_login(ticket).await?;
                return Ok("ok".to_owned());
            }
        }
        if matches!(status, Some(50_004_002 | 50_004_003 | 50_004_004)) {
            return Ok("failed".to_owned());
        }
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if message.contains("expired") || message.contains("invalid") {
            return Ok("failed".to_owned());
        }
        Ok("waiting".to_owned())
    }

    async fn finish_login(&self, ticket: &str) -> Result<(), QuarkError> {
        let response = self
            .http
            .get(ACCOUNT_INFO)
            .query(&[("st", ticket), ("lw", "scan")])
            .headers(self.headers(false, true, None))
            .send()
            .await?;
        let _ = self.response_json(response, true).await?;
        if self.cookie_string().is_empty() {
            return Err(QuarkError::new("登录后未取到 Cookie"));
        }
        self.save_cookie()
    }

    pub fn parse_share_url(text: &str) -> Result<(String, String), QuarkError> {
        let pattern = Regex::new(r"pan\.quark\.cn/s/([A-Za-z0-9]+)")
            .map_err(|error| QuarkError::new(error.to_string()))?;
        let captures = pattern.captures(text).ok_or_else(|| {
            QuarkError::new("无法识别夸克分享链接（需要 pan.quark.cn/s/xxx 格式）")
        })?;
        let pwd_id = captures.get(1).unwrap().as_str().to_owned();
        let mut passcode = String::new();
        for pattern in [
            r"密码[：:]?\s*([A-Za-z0-9]+)",
            r"提取码[：:]?\s*([A-Za-z0-9]+)",
        ] {
            let pattern =
                Regex::new(pattern).map_err(|error| QuarkError::new(error.to_string()))?;
            if let Some(capture) = pattern.captures(text).and_then(|value| value.get(1)) {
                passcode = capture.as_str().to_owned();
                break;
            }
        }
        Ok((pwd_id, passcode))
    }

    pub async fn get_stoken(&self, pwd_id: &str, passcode: &str) -> Result<String, QuarkError> {
        let response = self
            .http
            .post(format!("{DRIVE_API}/share/sharepage/token?pr=ucpro&fr=pc"))
            .headers(self.headers(false, true, None))
            .json(&json!({
                "pwd_id": pwd_id,
                "passcode": passcode,
                "support_visit_limit_private_share": true,
            }))
            .send()
            .await?;
        let data = Self::api_data(
            self.response_json(response, false).await?,
            "获取分享令牌失败",
        )?;
        data.get("stoken")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| QuarkError::new("分享令牌响应中缺少 stoken"))
    }

    pub async fn list_share(
        &self,
        pwd_id: &str,
        stoken: &str,
        pdir_fid: &str,
        page: i64,
    ) -> Result<(Vec<ShareItem>, Value), QuarkError> {
        let response = self
            .http
            .get(format!("{DRIVE_API}/share/sharepage/detail"))
            .headers(self.headers(false, true, None))
            .query(&[
                ("pwd_id", pwd_id.to_owned()),
                ("stoken", stoken.to_owned()),
                ("pdir_fid", pdir_fid.to_owned()),
                ("_page", page.to_string()),
                ("_size", "100".to_owned()),
                ("pr", "ucpro".to_owned()),
                ("fr", "pc".to_owned()),
                ("_fetch_total", "1".to_owned()),
                ("_fetch_banner", "1".to_owned()),
                ("_fetch_share", "1".to_owned()),
            ])
            .send()
            .await?;
        let data = Self::api_data(
            self.response_json(response, false).await?,
            "获取分享内容失败",
        )?;
        let items = data
            .get("list")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(normalize_item).collect())
            .unwrap_or_default();
        Ok((
            items,
            data.get("metadata").cloned().unwrap_or_else(|| json!({})),
        ))
    }

    pub async fn list_files(
        &self,
        folder_id: &str,
        page: i64,
        size: i64,
    ) -> Result<Vec<ShareItem>, QuarkError> {
        let response = self
            .http
            .get(format!("{DRIVE_API}/file/sort"))
            .headers(self.headers(false, true, None))
            .query(&[
                ("pdir_fid", folder_id.to_owned()),
                ("_page", page.to_string()),
                ("_size", size.to_string()),
                ("_sort", "file_name:asc".to_owned()),
                ("pr", "ucpro".to_owned()),
                ("fr", "pc".to_owned()),
                ("uc_param_str", String::new()),
            ])
            .send()
            .await?;
        let data = Self::api_data(
            self.response_json(response, false).await?,
            "获取网盘文件列表失败",
        )?;
        Ok(data
            .get("list")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(normalize_item).collect())
            .unwrap_or_default())
    }

    pub async fn capacity(&self) -> Result<Value, QuarkError> {
        let response = self
            .http
            .get(format!("{DRIVE_API}/capacity/detail"))
            .headers(self.headers(false, true, None))
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .send()
            .await?;
        Self::api_data(
            self.response_json(response, false).await?,
            "获取容量信息失败",
        )
    }

    pub async fn create_folder(
        &self,
        folder_name: &str,
        parent_id: &str,
    ) -> Result<String, QuarkError> {
        let response = self
            .http
            .post(format!("{DRIVE_API}/file?pr=ucpro&fr=pc&uc_param_str="))
            .headers(self.headers(false, true, None))
            .json(&json!({
                "pdir_fid": parent_id,
                "file_name": folder_name,
                "dir_init_lock": false,
                "dir_path": "",
            }))
            .send()
            .await?;
        let data = Self::api_data(self.response_json(response, false).await?, "创建文件夹失败")?;
        data.get("fid")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| QuarkError::new("创建文件夹响应缺少 fid"))
    }

    pub async fn delete_files(&self, fids: &[String]) -> Result<(), QuarkError> {
        let response = self
            .http
            .post(format!(
                "{DRIVE_API}/file/delete?pr=ucpro&fr=pc&uc_param_str="
            ))
            .headers(self.headers(false, true, None))
            .json(&json!({ "action_type": 2, "filelist": fids, "exclude_fids": [] }))
            .send()
            .await?;
        let _ = Self::api_data(self.response_json(response, false).await?, "删除文件失败")?;
        Ok(())
    }

    async fn save_share_item(
        &self,
        share: &ShareContext,
        item: &ShareItem,
        target_folder: &str,
    ) -> Result<ShareItem, QuarkError> {
        let response = self
            .http
            .post(format!("{DRIVE_API}/share/sharepage/save?pr=ucpro&fr=pc"))
            .headers(self.headers(false, true, None))
            .json(&json!({
                "fid_list": [item.fid],
                "fid_token_list": [item.share_fid_token],
                "to_pdir_fid": target_folder,
                "pwd_id": share.pwd_id,
                "stoken": share.stoken,
                "pdir_fid": item.pdir_fid,
                "pdir_save_all": false,
                "exclude_fids": [],
                "scene": "link",
            }))
            .send()
            .await?;
        let data = Self::api_data(self.response_json(response, false).await?, "转存失败")?;
        if let Some(task_id) = data
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            self.wait_task(task_id).await?;
        }
        let candidates = self.list_files(target_folder, 1, 500).await?;
        let mut matches = candidates
            .into_iter()
            .filter(|candidate| !candidate.is_dir && candidate.name == item.name)
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return Err(QuarkError::new(format!("转存后未找到文件: {}", item.name)));
        }
        matches.sort_by(|left, right| {
            let left_size = left.size == item.size;
            let right_size = right.size == item.size;
            right_size
                .cmp(&left_size)
                .then_with(|| value_i64(&right.updated_at).cmp(&value_i64(&left.updated_at)))
        });
        matches
            .into_iter()
            .next()
            .ok_or_else(|| QuarkError::new("转存后未找到文件"))
    }

    async fn wait_task(&self, task_id: &str) -> Result<(), QuarkError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let mut retry_index = 0_i64;
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Err(QuarkError::new("转存任务超时"));
            }
            let response = self
                .http
                .get(format!("{DRIVE_API}/task"))
                .headers(self.headers(false, true, None))
                .query(&[
                    ("task_id", task_id.to_owned()),
                    ("retry_index", retry_index.to_string()),
                    ("pr", "ucpro".to_owned()),
                    ("fr", "pc".to_owned()),
                ])
                .send()
                .await?;
            let data = Self::api_data(
                self.response_json(response, false).await?,
                "查询转存任务失败",
            )?;
            let status = data.get("status").and_then(value_i64);
            if status == Some(2) {
                return Ok(());
            }
            if status == Some(3) {
                return Err(QuarkError::new(
                    data.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("转存任务失败"),
                ));
            }
            retry_index += 1;
            sleep(Duration::from_secs(1)).await;
        }
    }

    pub async fn get_download_url(
        &self,
        fid: &str,
        share: Option<&ShareContext>,
        token: Option<&str>,
    ) -> Result<(String, String), QuarkError> {
        self.ensure_puus(false).await?;
        let snapshot = self.cookie_string();
        let mut body = json!({ "fids": [fid] });
        if let (Some(share), Some(file_token)) = (share, token) {
            if !file_token.is_empty() && !share.pwd_id.is_empty() && !share.stoken.is_empty() {
                body["pwd_id"] = json!(share.pwd_id);
                body["stoken"] = json!(share.stoken);
                body["fids_token"] = json!([file_token]);
            }
        }
        let response = self
            .http
            .post(FILE_DOWNLOAD_API)
            .headers(self.headers(true, true, Some(&snapshot)))
            .json(&body)
            .send()
            .await?;
        let payload = self.response_json(response, false).await?;
        let data = Self::api_data(payload, "获取下载链接失败")?;
        let url = data
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item.get("download_url"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| QuarkError::new("下载链接响应缺少 download_url"))?;
        Ok((url.to_owned(), snapshot))
    }
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn value_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn value_string(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn valid_fid(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

fn normalize_item(raw: &Value) -> ShareItem {
    let file_type = raw.get("file_type").cloned().unwrap_or(Value::Null);
    let is_dir = raw.get("dir").and_then(Value::as_bool).unwrap_or(false)
        || value_i64(&file_type) == Some(0);
    ShareItem {
        fid: value_string(raw.get("fid")),
        name: value_string(raw.get("file_name").or_else(|| raw.get("name")))
            .if_empty_then("未命名"),
        is_dir,
        size: value_i64(raw.get("size").unwrap_or(&Value::Null)).unwrap_or(0),
        file_type,
        share_fid_token: value_string(raw.get("share_fid_token").or_else(|| raw.get("fid_token"))),
        include_items: raw
            .get("include_items")
            .cloned()
            .unwrap_or_else(|| json!(0)),
        pdir_fid: value_string(raw.get("pdir_fid")).if_empty_then("0"),
        updated_at: raw.get("updated_at").cloned().unwrap_or(Value::Null),
    }
}

trait EmptyFallback {
    fn if_empty_then(self, fallback: &str) -> String;
}

impl EmptyFallback for String {
    fn if_empty_then(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_owned()
        } else {
            self
        }
    }
}

#[derive(Clone)]
pub struct BackendState {
    pub client: QuarkClient,
    pub share: Arc<RwLock<Option<ShareContext>>>,
    pub history: Arc<HistoryStore>,
    pub downloads: Arc<DownloadManager>,
    pub stream: StreamConfig,
    pub settings_file: Arc<PathBuf>,
    stream_temp_folder: Arc<tokio::sync::Mutex<Option<String>>>,
    stream_source_cache: Arc<Mutex<HashMap<String, CachedStreamSource>>>,
}

impl BackendState {
    pub fn new(data_dir: PathBuf) -> Result<Self, String> {
        let client = QuarkClient::new(data_dir.clone())?;
        Ok(Self {
            client,
            share: Arc::new(RwLock::new(None)),
            history: Arc::new(HistoryStore::new(data_dir.join("watch_history.json"))),
            downloads: Arc::new(DownloadManager::default()),
            stream: StreamConfig::from_env(),
            settings_file: Arc::new(data_dir.join("config.json")),
            stream_temp_folder: Arc::new(tokio::sync::Mutex::new(None)),
            stream_source_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn cached_stream_source(&self, fid: &str) -> Option<(String, String)> {
        let now = Instant::now();
        let mut cache = self.stream_source_cache.lock().ok()?;
        match cache.get(fid) {
            Some(entry) if entry.expires_at > now => {
                Some((entry.url.clone(), entry.cookie.clone()))
            }
            _ => {
                cache.remove(fid);
                None
            }
        }
    }

    fn remember_stream_source(&self, fid: &str, url: &str, cookie: &str) {
        if let Ok(mut cache) = self.stream_source_cache.lock() {
            cache.insert(
                fid.to_owned(),
                CachedStreamSource {
                    url: url.to_owned(),
                    cookie: cookie.to_owned(),
                    expires_at: Instant::now() + STREAM_SOURCE_CACHE_TTL,
                },
            );
        }
    }

    fn forget_stream_source(&self, fid: &str) {
        if let Ok(mut cache) = self.stream_source_cache.lock() {
            cache.remove(fid);
        }
    }
}

/// Signed download URLs stay valid well beyond this window; refreshing on
/// 401/403 remains the correctness fallback, so the TTL only needs to cover a
/// burst of player range requests.
const STREAM_SOURCE_CACHE_TTL: Duration = Duration::from_secs(600);

struct CachedStreamSource {
    url: String,
    cookie: String,
    expires_at: Instant,
}

#[derive(Clone, Copy)]
pub struct StreamConfig {
    pub chunk_size: usize,
    pub workers: usize,
    pub retries: usize,
    pub threshold: usize,
}

impl StreamConfig {
    fn from_env() -> Self {
        let chunk_size = env_usize(
            "QUARK_STREAM_CHUNK_BYTES",
            128 * 1024,
            64 * 1024,
            1024 * 1024,
        );
        Self {
            chunk_size,
            workers: env_usize("QUARK_STREAM_WORKERS", 64, 1, 64),
            retries: env_usize("QUARK_STREAM_RETRIES", 2, 0, 4),
            threshold: chunk_size * 2,
        }
    }
}

fn env_usize(name: &str, default: usize, minimum: usize, maximum: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default)
        .clamp(minimum, maximum)
}

#[derive(Clone, Serialize, Deserialize)]
struct HistoryPathItem {
    fid: String,
    name: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct WatchHistoryEntry {
    fid: String,
    name: String,
    size: i64,
    kind: String,
    pwd_id: String,
    folder_path: Vec<HistoryPathItem>,
    position: f64,
    duration: f64,
    updated_at: f64,
}

#[derive(Deserialize)]
struct WatchHistoryRequest {
    fid: String,
    name: String,
    #[serde(default)]
    size: i64,
    #[serde(default = "default_video")]
    kind: String,
    #[serde(default)]
    pwd_id: String,
    #[serde(default)]
    folder_path: Vec<HistoryPathItem>,
    #[serde(default)]
    position: f64,
    #[serde(default)]
    duration: f64,
}

fn default_video() -> String {
    "video".to_owned()
}

pub(crate) struct HistoryStore {
    file: PathBuf,
    lock: Mutex<()>,
}

impl HistoryStore {
    fn new(file: PathBuf) -> Self {
        Self {
            file,
            lock: Mutex::new(()),
        }
    }

    fn load(&self) -> Vec<WatchHistoryEntry> {
        let Ok(_guard) = self.lock.lock() else {
            return Vec::new();
        };
        let Ok(text) = fs::read_to_string(&self.file) else {
            return Vec::new();
        };
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            return Vec::new();
        };
        let raw = payload.get("items").cloned().unwrap_or(payload);
        let mut entries = raw
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(normalize_history)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        entries.sort_by(|left, right| right.updated_at.total_cmp(&left.updated_at));
        entries.truncate(100);
        entries
    }

    fn upsert(&self, request: WatchHistoryRequest) -> Result<WatchHistoryEntry, ApiError> {
        let entry = normalize_history_request(request)?;
        let Ok(_guard) = self.lock.lock() else {
            return Err(ApiError::bad_request("观看历史状态锁不可用"));
        };
        let mut entries = self.read_unlocked();
        let key = (entry.pwd_id.clone(), entry.fid.clone());
        entries.retain(|item| (item.pwd_id.clone(), item.fid.clone()) != key);
        entries.push(entry.clone());
        entries.sort_by(|left, right| right.updated_at.total_cmp(&left.updated_at));
        entries.truncate(100);
        self.write_unlocked(&entries)?;
        Ok(entry)
    }

    fn remove(&self, fid: &str, pwd_id: Option<&str>) -> Result<bool, ApiError> {
        let Ok(_guard) = self.lock.lock() else {
            return Err(ApiError::bad_request("观看历史状态锁不可用"));
        };
        let mut entries = self.read_unlocked();
        let before = entries.len();
        entries.retain(|item| item.fid != fid || pwd_id.is_some_and(|share| item.pwd_id != share));
        if entries.len() != before {
            self.write_unlocked(&entries)?;
        }
        Ok(entries.len() != before)
    }

    fn clear(&self) -> Result<(), ApiError> {
        let Ok(_guard) = self.lock.lock() else {
            return Err(ApiError::bad_request("观看历史状态锁不可用"));
        };
        match fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(ApiError::bad_request(format!("清空观看历史失败: {error}"))),
        }
    }

    fn read_unlocked(&self) -> Vec<WatchHistoryEntry> {
        let Ok(text) = fs::read_to_string(&self.file) else {
            return Vec::new();
        };
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            return Vec::new();
        };
        let raw = payload.get("items").cloned().unwrap_or(payload);
        raw.as_array()
            .map(|items| items.iter().filter_map(normalize_history).collect())
            .unwrap_or_default()
    }

    fn write_unlocked(&self, entries: &[WatchHistoryEntry]) -> Result<(), ApiError> {
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| ApiError::bad_request(format!("创建数据目录失败: {error}")))?;
        }
        let temporary = self.file.with_file_name(format!(
            ".{}.tmp",
            self.file
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("history")
        ));
        let text = serde_json::to_vec_pretty(&json!({ "items": entries }))
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
        fs::write(&temporary, text)
            .map_err(|error| ApiError::bad_request(format!("保存观看历史失败: {error}")))?;
        fs::rename(temporary, &self.file)
            .map_err(|error| ApiError::bad_request(format!("提交观看历史失败: {error}")))
    }
}

fn normalize_history_request(request: WatchHistoryRequest) -> Result<WatchHistoryEntry, ApiError> {
    if !valid_fid(&request.fid) {
        return Err(ApiError::bad_request("文件标识不合法"));
    }
    let duration = finite_nonnegative(request.duration);
    let position =
        finite_nonnegative(request.position).min(if duration > 0.0 { duration } else { f64::MAX });
    let kind = match request.kind.as_str() {
        "audio" | "image" => request.kind,
        _ => "video".to_owned(),
    };
    let folder_path = request
        .folder_path
        .into_iter()
        .filter(|item| valid_fid(&item.fid))
        .take(64)
        .map(|item| HistoryPathItem {
            fid: item.fid,
            name: item.name.chars().take(512).collect(),
        })
        .collect();
    Ok(WatchHistoryEntry {
        fid: request.fid,
        name: if request.name.trim().is_empty() {
            "未命名".to_owned()
        } else {
            request.name.chars().take(1024).collect()
        },
        size: request.size.max(0),
        kind,
        pwd_id: request.pwd_id.chars().take(128).collect(),
        folder_path,
        position,
        duration,
        updated_at: unix_seconds(),
    })
}

fn normalize_history(raw: &Value) -> Option<WatchHistoryEntry> {
    let request = WatchHistoryRequest {
        fid: value_string(raw.get("fid")),
        name: value_string(raw.get("name")),
        size: value_i64(raw.get("size").unwrap_or(&Value::Null)).unwrap_or(0),
        kind: value_string(raw.get("kind")),
        pwd_id: value_string(raw.get("pwd_id")),
        folder_path: raw
            .get("folder_path")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                Some(HistoryPathItem {
                    fid: value_string(item.get("fid")),
                    name: value_string(item.get("name")),
                })
            })
            .collect(),
        position: raw.get("position").and_then(Value::as_f64).unwrap_or(0.0),
        duration: raw.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
    };
    let mut entry = normalize_history_request(request).ok()?;
    entry.updated_at = raw.get("updated_at").and_then(Value::as_f64).unwrap_or(0.0);
    Some(entry)
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    safe_dirs: Vec<String>,
    keep_free_gb: f64,
    auto_clean: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            safe_dirs: vec!["safeSaved".to_owned()],
            keep_free_gb: 1.0,
            auto_clean: false,
        }
    }
}

fn load_settings(state: &BackendState) -> Settings {
    fs::read_to_string(&*state.settings_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_settings(state: &BackendState, settings: &Settings) -> Result<(), ApiError> {
    if let Some(parent) = state.settings_file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| ApiError::bad_request(format!("创建数据目录失败: {error}")))?;
    }
    let text = serde_json::to_vec_pretty(settings)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    fs::write(&*state.settings_file, text)
        .map_err(|error| ApiError::bad_request(format!("保存设置失败: {error}")))
}

#[derive(Clone, Serialize)]
struct DownloadFile {
    fid: String,
    name: String,
    size: i64,
    share_fid_token: String,
    pdir_fid: String,
    status: String,
    downloaded: i64,
    error: String,
}

#[derive(Clone, Deserialize)]
struct DownloadItemRequest {
    fid: String,
    name: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    share_fid_token: String,
    #[serde(default = "default_root")]
    pdir_fid: String,
}

fn default_root() -> String {
    "0".to_owned()
}

#[derive(Deserialize)]
struct DownloadStartRequest {
    files: Vec<DownloadItemRequest>,
    save_dir: Option<String>,
}

#[derive(Deserialize)]
struct CancelRequest {
    job_id: String,
}

#[derive(Clone, Serialize)]
struct DownloadJob {
    id: String,
    status: String,
    save_dir: String,
    total: i64,
    done: i64,
    files: Vec<DownloadFile>,
    started_at: String,
    finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_downloaded: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_total: Option<i64>,
}

struct DownloadState {
    job: DownloadJob,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Default)]
pub struct DownloadManager {
    jobs: Arc<Mutex<HashMap<String, DownloadState>>>,
}

impl DownloadManager {
    fn start(
        &self,
        client: QuarkClient,
        share: ShareContext,
        request: DownloadStartRequest,
        default_dir: PathBuf,
    ) -> Result<(String, usize), ApiError> {
        if request.files.is_empty() {
            return Err(ApiError::bad_request("没有可下载的文件（文件夹请先展开）"));
        }
        if request.files.iter().any(|item| !valid_fid(&item.fid)) {
            return Err(ApiError::bad_request("文件标识不合法"));
        }
        let id = Uuid::new_v4().simple().to_string()[..10].to_owned();
        let files = request
            .files
            .into_iter()
            .map(|item| DownloadFile {
                fid: item.fid,
                name: item.name,
                size: item.size.max(0),
                share_fid_token: item.share_fid_token,
                pdir_fid: item.pdir_fid,
                status: "pending".to_owned(),
                downloaded: 0,
                error: String::new(),
            })
            .collect::<Vec<_>>();
        let count = files.len();
        let save_dir = request
            .save_dir
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or(default_dir);
        let job = DownloadJob {
            id: id.clone(),
            status: "running".to_owned(),
            save_dir: save_dir.display().to_string(),
            total: files.iter().map(|file| file.size).sum(),
            done: 0,
            files,
            started_at: unix_seconds().to_string(),
            finished_at: None,
            current_name: None,
            current_downloaded: None,
            current_total: None,
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let state = DownloadState {
            job,
            cancel: cancel.clone(),
        };
        self.jobs
            .lock()
            .map_err(|_| ApiError::bad_request("下载任务状态锁不可用"))?
            .insert(id.clone(), state);
        let manager = self.clone();
        let task_id = id.clone();
        tokio::spawn(async move {
            manager.run(task_id, client, share).await;
        });
        Ok((id, count))
    }

    async fn run(&self, id: String, client: QuarkClient, share: ShareContext) {
        let (save_dir, files) = {
            let Ok(jobs) = self.jobs.lock() else {
                return;
            };
            let Some(state) = jobs.get(&id) else {
                return;
            };
            (PathBuf::from(&state.job.save_dir), state.job.files.clone())
        };
        if tokio::fs::create_dir_all(&save_dir).await.is_err() {
            self.fail_job(&id, "创建下载目录失败").await;
            return;
        }
        let mut temporary_folder = None;
        for (index, file) in files.into_iter().enumerate() {
            if self.cancelled(&id) {
                break;
            }
            self.update_file(&id, index, |entry, job| {
                entry.status = "downloading".to_owned();
                job.current_name = Some(entry.name.clone());
                job.current_downloaded = Some(0);
                job.current_total = Some(entry.size);
            });
            let destination = save_dir.join(safe_filename(&file.name));
            let result = self
                .download_one(
                    &id,
                    index,
                    &client,
                    &share,
                    &file,
                    destination,
                    &mut temporary_folder,
                )
                .await;
            match result {
                Ok(()) => self.update_file(&id, index, |entry, job| {
                    entry.status = "done".to_owned();
                    entry.downloaded = entry.size;
                    job.done += entry.size;
                }),
                Err(error) if error == "已取消" => break,
                Err(error) => self.update_file(&id, index, |entry, _| {
                    entry.status = "error".to_owned();
                    entry.error = error.clone();
                }),
            }
        }
        if let Some(folder_id) = temporary_folder {
            let _ = client.delete_files(&[folder_id]).await;
        }
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(state) = jobs.get_mut(&id) {
                state.job.status = if state.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    "cancelled"
                } else {
                    "finished"
                }
                .to_owned();
                state.job.finished_at = Some(unix_seconds().to_string());
                state.job.current_name = None;
            }
        }
    }

    async fn download_one(
        &self,
        id: &str,
        index: usize,
        client: &QuarkClient,
        share: &ShareContext,
        file: &DownloadFile,
        destination: PathBuf,
        temporary_folder: &mut Option<String>,
    ) -> Result<(), String> {
        let (url, cookie, temporary_fid) = self
            .download_source(client, share, file, temporary_folder)
            .await?;
        let mut response = client
            .http
            .get(&url)
            .headers(client.headers(true, true, Some(&cookie)))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            drop(response);
            client
                .ensure_puus(true)
                .await
                .map_err(|error| error.to_string())?;
            let (refreshed_url, refreshed_cookie) = client
                .get_download_url(
                    temporary_fid.as_deref().unwrap_or(&file.fid),
                    if temporary_fid.is_some() {
                        None
                    } else {
                        Some(share)
                    },
                    if temporary_fid.is_some() {
                        None
                    } else {
                        Some(&file.share_fid_token)
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            response = client
                .http
                .get(refreshed_url)
                .headers(client.headers(true, true, Some(&refreshed_cookie)))
                .send()
                .await
                .map_err(|error| error.to_string())?;
        }
        if !response.status().is_success() {
            if let Some(fid) = temporary_fid {
                let _ = client.delete_files(&[fid]).await;
            }
            return Err(format!("下载失败: HTTP {}", response.status().as_u16()));
        }
        let mut stream = response.bytes_stream();
        let mut output = tokio::fs::File::create(&destination)
            .await
            .map_err(|error| error.to_string())?;
        let mut downloaded = 0_i64;
        while let Some(chunk) = stream.next().await {
            if self.cancelled(id) {
                let _ = tokio::fs::remove_file(&destination).await;
                return Err("已取消".to_owned());
            }
            let chunk = chunk.map_err(|error| error.to_string())?;
            output
                .write_all(&chunk)
                .await
                .map_err(|error| error.to_string())?;
            downloaded += i64::try_from(chunk.len()).unwrap_or(0);
            self.update_file(id, index, |entry, job| {
                entry.downloaded = downloaded;
                job.current_downloaded = Some(downloaded);
            });
        }
        output.flush().await.map_err(|error| error.to_string())?;
        if let Some(fid) = temporary_fid {
            let _ = client.delete_files(&[fid]).await;
        }
        Ok(())
    }

    async fn download_source(
        &self,
        client: &QuarkClient,
        share: &ShareContext,
        file: &DownloadFile,
        temporary_folder: &mut Option<String>,
    ) -> Result<(String, String, Option<String>), String> {
        let mut last_error = None;
        for attempt in 0..3 {
            match client
                .get_download_url(&file.fid, Some(share), Some(&file.share_fid_token))
                .await
            {
                Ok((url, cookie)) => return Ok((url, cookie, None)),
                Err(error) if error.is_auth() && attempt < 2 => {
                    last_error = Some(error);
                    client
                        .ensure_puus(true)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                Err(error) => {
                    last_error = Some(error);
                    break;
                }
            }
        }
        if share.pwd_id.is_empty() || share.stoken.is_empty() {
            return Err(last_error
                .map(|error| error.to_string())
                .unwrap_or_else(|| "获取下载链接失败".to_owned()));
        }
        if temporary_folder.is_none() {
            *temporary_folder = Some(
                client
                    .create_folder(&format!("quark-dl-{}", Uuid::new_v4().simple()), "0")
                    .await
                    .map_err(|error| error.to_string())?,
            );
        }
        let saved = client
            .save_share_item(
                share,
                &ShareItem {
                    fid: file.fid.clone(),
                    name: file.name.clone(),
                    is_dir: false,
                    size: file.size,
                    file_type: Value::Null,
                    share_fid_token: file.share_fid_token.clone(),
                    include_items: json!(0),
                    pdir_fid: file.pdir_fid.clone(),
                    updated_at: Value::Null,
                },
                temporary_folder.as_deref().unwrap_or("0"),
            )
            .await
            .map_err(|error| error.to_string())?;
        let source = client
            .get_download_url(&saved.fid, None, None)
            .await
            .map_err(|error| error.to_string())?;
        Ok((source.0, source.1, Some(saved.fid)))
    }

    fn cancelled(&self, id: &str) -> bool {
        self.jobs
            .lock()
            .ok()
            .and_then(|jobs| {
                jobs.get(id)
                    .map(|state| state.cancel.load(std::sync::atomic::Ordering::Relaxed))
            })
            .unwrap_or(true)
    }

    fn update_file<F>(&self, id: &str, index: usize, update: F)
    where
        F: FnOnce(&mut DownloadFile, &mut DownloadJob),
    {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(state) = jobs.get_mut(id) {
                if index < state.job.files.len() {
                    let mut file = state.job.files.remove(index);
                    update(&mut file, &mut state.job);
                    state.job.files.insert(index, file);
                }
            }
        }
    }

    async fn fail_job(&self, id: &str, message: &str) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(state) = jobs.get_mut(id) {
                state.job.status = "error".to_owned();
                state.job.finished_at = Some(unix_seconds().to_string());
                if let Some(file) = state
                    .job
                    .files
                    .iter_mut()
                    .find(|file| file.status == "downloading")
                {
                    file.status = "error".to_owned();
                    file.error = message.to_owned();
                }
            }
        }
    }

    fn snapshot(&self) -> Vec<DownloadJob> {
        self.jobs
            .lock()
            .map(|jobs| jobs.values().map(|state| state.job.clone()).collect())
            .unwrap_or_default()
    }

    fn snapshot_one(&self, id: &str) -> Option<DownloadJob> {
        self.jobs
            .lock()
            .ok()?
            .get(id)
            .map(|state| state.job.clone())
    }

    fn cancel(&self, id: &str) -> bool {
        let Ok(jobs) = self.jobs.lock() else {
            return false;
        };
        let Some(state) = jobs.get(id) else {
            return false;
        };
        if state.job.status != "running" {
            return false;
        }
        state
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        true
    }
}

fn safe_filename(name: &str) -> String {
    let mut output = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
        {
            output.push('_');
        } else {
            output.push(character);
        }
    }
    let output = output.split_whitespace().collect::<Vec<_>>().join(" ");
    if output.is_empty() {
        "unnamed".to_owned()
    } else {
        output
    }
}

#[derive(Clone, Copy)]
struct ByteRange {
    start: u64,
    end: u64,
    total: u64,
}

impl ByteRange {
    fn length(self) -> u64 {
        self.end - self.start + 1
    }
}

fn parse_range(value: Option<&HeaderValue>, total: u64) -> Result<Option<ByteRange>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| ApiError::bad_request("无法解析 Range 请求"))?;
    if value.contains(',') || !value.starts_with("bytes=") || total == 0 {
        return Err(ApiError::bad_request("无法处理 Range 请求"));
    }
    let Some((raw_start, raw_end)) = value[6..].split_once('-') else {
        return Err(ApiError::bad_request("无法解析 Range 请求"));
    };
    if raw_start.is_empty() {
        let suffix = raw_end
            .parse::<u64>()
            .map_err(|_| ApiError::bad_request("Range 后缀长度无效"))?;
        if suffix == 0 {
            return Err(ApiError::bad_request("Range 后缀长度无效"));
        }
        let length = suffix.min(total);
        return Ok(Some(ByteRange {
            start: total - length,
            end: total - 1,
            total,
        }));
    }
    let start = raw_start
        .parse::<u64>()
        .map_err(|_| ApiError::bad_request("无法解析 Range 起点"))?;
    if start >= total {
        return Err(ApiError::bad_request("Range 起点超出文件大小"));
    }
    let end = if raw_end.is_empty() {
        total - 1
    } else {
        raw_end
            .parse::<u64>()
            .map_err(|_| ApiError::bad_request("无法解析 Range 终点"))?
            .min(total - 1)
    };
    if end < start {
        return Err(ApiError::bad_request("Range 终点小于起点"));
    }
    Ok(Some(ByteRange { start, end, total }))
}

fn content_type(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    for (suffix, kind) in [
        (".mkv", "video/x-matroska"),
        (".mp4", "video/mp4"),
        (".m4v", "video/mp4"),
        (".webm", "video/webm"),
        (".mov", "video/quicktime"),
        (".ts", "video/mp2t"),
        (".mp3", "audio/mpeg"),
        (".flac", "audio/flac"),
        (".m4a", "audio/mp4"),
        (".wav", "audio/wav"),
        (".ogg", "audio/ogg"),
        (".ass", "text/plain; charset=utf-8"),
        (".ssa", "text/plain; charset=utf-8"),
        (".srt", "text/plain; charset=utf-8"),
        (".vtt", "text/vtt; charset=utf-8"),
    ] {
        if lower.ends_with(suffix) {
            return kind;
        }
    }
    "application/octet-stream"
}

fn response_headers(
    item: &ShareItem,
    range: Option<ByteRange>,
    content_length: Option<u64>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(&item.name)),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if let Some(range) = range {
        if let Ok(value) = HeaderValue::from_str(&format!(
            "bytes {}-{}/{}",
            range.start, range.end, range.total
        )) {
            headers.insert(header::CONTENT_RANGE, value);
        }
    }
    if let Some(length) = content_length {
        if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
            headers.insert(header::CONTENT_LENGTH, value);
        }
    }
    headers
}

/// A parallel-range part failure. `Auth` means the signed URL or session was
/// rejected upstream and the caller must refresh the source before retrying;
/// `Failed` covers transient errors that were already retried.
#[derive(Debug)]
enum PartError {
    Auth(u16),
    Failed(String),
}

async fn fetch_range_part(
    client: Client,
    url: String,
    cookie: String,
    start: u64,
    end: u64,
    retries: usize,
) -> Result<Bytes, PartError> {
    let length = usize::try_from(end - start + 1).map_err(|_| PartError::Failed("分片过大".to_owned()))?;
    let mut last_error = String::new();
    for attempt in 0..=retries {
        let result: Result<Bytes, PartError> = async {
            let response = client
                .get(&url)
                .headers(stream_request_headers(&cookie))
                .header(header::RANGE, format!("bytes={start}-{end}"))
                .send()
                .await
                .map_err(|error| PartError::Failed(error.to_string()))?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Err(PartError::Auth(status.as_u16()));
            }
            if status != StatusCode::PARTIAL_CONTENT {
                return Err(PartError::Failed(format!(
                    "上游未返回 206（HTTP {}）",
                    status.as_u16()
                )));
            }
            let body = response
                .bytes()
                .await
                .map_err(|error| PartError::Failed(error.to_string()))?;
            if body.len() < length {
                return Err(PartError::Failed(format!(
                    "上游分片长度不完整（需要 {length}，收到 {}）",
                    body.len()
                )));
            }
            Ok(body.slice(..length))
        }
        .await;
        match result {
            Ok(body) => return Ok(body),
            Err(error @ PartError::Auth(_)) => return Err(error),
            Err(PartError::Failed(error)) => {
                last_error = error;
                if attempt < retries {
                    sleep(Duration::from_millis(250 * (u64::from(attempt as u32) + 1))).await;
                }
            }
        }
    }
    Err(PartError::Failed(format!(
        "上游分片 {start}-{end} 重试 {} 次仍失败: {last_error}",
        retries + 1
    )))
}

fn stream_request_headers(cookie: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::USER_AGENT, HeaderValue::from_static(UA_QUARK));
    headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
    headers.insert(
        header::REFERER,
        HeaderValue::from_static("https://pan.quark.cn/"),
    );
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://pan.quark.cn"),
    );
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    if let Ok(value) = HeaderValue::from_str(cookie) {
        headers.insert(header::COOKIE, value);
    }
    headers
}

/// Stream a range as ordered parallel upstream parts. `first` is part `0`,
/// already fetched by the caller so an authorization failure can refresh the
/// source before the local response commits.
fn parallel_stream(
    client: Client,
    url: String,
    cookie: String,
    requested: ByteRange,
    config: StreamConfig,
    cleanup: Option<TempFileCleanup>,
    first: Bytes,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    async_stream::stream! {
        let _cleanup = cleanup;
        let part_count = usize::try_from(requested.length().div_ceil(config.chunk_size as u64)).unwrap_or(usize::MAX);
        let worker_count = config.workers.min(part_count.saturating_sub(1));
        yield Ok(first);
        if worker_count > 0 {
            let (sender, mut receiver) = mpsc::channel::<(usize, Result<Bytes, PartError>)>(worker_count.saturating_mul(2).max(1));
            let next_index = Arc::new(std::sync::atomic::AtomicUsize::new(1));
            for _ in 0..worker_count {
                let sender = sender.clone();
                let next_index = next_index.clone();
                let client = client.clone();
                let url = url.clone();
                let cookie = cookie.clone();
                tokio::spawn(async move {
                    loop {
                        let index = next_index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if index >= part_count { break; }
                        let start = requested.start + index as u64 * config.chunk_size as u64;
                        let end = (start + config.chunk_size as u64 - 1).min(requested.end);
                        let result = fetch_range_part(client.clone(), url.clone(), cookie.clone(), start, end, config.retries).await;
                        if sender.send((index, result)).await.is_err() { break; }
                    }
                });
            }
            drop(sender);
            let mut pending = BTreeMap::<usize, Bytes>::new();
            let mut next = 1_usize;
            while next < part_count {
                let Some((index, result)) = receiver.recv().await else {
                    yield Err(std::io::Error::other("上游流在完成前断开"));
                    break;
                };
                let bytes = match result {
                    Ok(bytes) => bytes,
                    Err(PartError::Auth(status)) => {
                        yield Err(std::io::Error::other(format!("上游分片鉴权失败: HTTP {status}")));
                        break;
                    }
                    Err(PartError::Failed(error)) => {
                        yield Err(std::io::Error::other(error));
                        break;
                    }
                };
                pending.insert(index, bytes);
                while let Some(bytes) = pending.remove(&next) {
                    yield Ok(bytes);
                    next += 1;
                }
            }
        }
    }
}

const INDEX_HTML: &str = include_str!("../../app/static/index.html");
const STYLE_CSS: &str = include_str!("../../app/static/style.css");
const APP_JS: &str = include_str!("../../app/static/app.js");

async fn index() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        INDEX_HTML,
    )
        .into_response()
}

async fn style() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        STYLE_CSS,
    )
        .into_response()
}

async fn app_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn runtime() -> Json<Value> {
    Json(json!({ "backend": "rust", "version": env!("CARGO_PKG_VERSION") }))
}

async fn login_start(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    let (token, qr_url, request_id) = state
        .client
        .start_qr_login()
        .await
        .map_err(ApiError::from_quark)?;
    let qr_image = qr_data_url(&qr_url).map_err(ApiError::from_quark)?;
    Ok(Json(
        json!({ "qr_token": token, "request_id": request_id, "qr_image": qr_image }),
    ))
}

#[derive(Deserialize)]
struct LoginStatusQuery {
    qr_token: String,
    request_id: String,
}

async fn login_status(
    State(state): State<BackendState>,
    Query(query): Query<LoginStatusQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = state
        .client
        .qr_login_status(&query.qr_token, &query.request_id)
        .await
        .map_err(ApiError::from_quark)?;
    let mut payload = json!({ "status": status });
    if payload["status"] == "ok" {
        payload["user"] = state
            .client
            .account_info()
            .await
            .map_err(ApiError::from_quark)?;
    }
    Ok(Json(payload))
}

async fn account(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    if !state.client.is_logged_in().await {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            detail: "未登录".to_owned(),
            auth_required: true,
        });
    }
    Ok(Json(
        state
            .client
            .account_info()
            .await
            .map_err(ApiError::from_quark)?,
    ))
}

async fn logout(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    state.client.logout().map_err(ApiError::from_quark)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ShareOpenRequest {
    url: String,
    #[serde(default)]
    passcode: String,
}

async fn share_open(
    State(state): State<BackendState>,
    Json(request): Json<ShareOpenRequest>,
) -> Result<Json<Value>, ApiError> {
    let (pwd_id, mut passcode) =
        QuarkClient::parse_share_url(&request.url).map_err(ApiError::from_quark)?;
    if !request.passcode.trim().is_empty() {
        passcode = request.passcode.trim().to_owned();
    }
    let stoken = state
        .client
        .get_stoken(&pwd_id, &passcode)
        .await
        .map_err(ApiError::from_quark)?;
    let (items, metadata) = state
        .client
        .list_share(&pwd_id, &stoken, "0", 1)
        .await
        .map_err(ApiError::from_quark)?;
    let files = items
        .iter()
        .cloned()
        .map(|item| (item.fid.clone(), item))
        .collect();
    if let Ok(mut share) = state.share.write() {
        *share = Some(ShareContext {
            pwd_id: pwd_id.clone(),
            passcode,
            stoken: stoken.clone(),
            files,
        });
    }
    Ok(Json(
        json!({ "pwd_id": pwd_id, "stoken": stoken, "items": items, "metadata": metadata }),
    ))
}

#[derive(Deserialize)]
struct ShareFilesQuery {
    #[serde(default = "default_root")]
    pdir_fid: String,
    #[serde(default = "default_page")]
    page: i64,
}

fn default_page() -> i64 {
    1
}

async fn share_files(
    State(state): State<BackendState>,
    Query(query): Query<ShareFilesQuery>,
) -> Result<Json<Value>, ApiError> {
    let share = state
        .share
        .read()
        .map_err(|_| ApiError::bad_request("分享状态锁不可用"))?
        .clone()
        .ok_or_else(|| ApiError::bad_request("请先打开分享链接"))?;
    let (items, metadata) = state
        .client
        .list_share(&share.pwd_id, &share.stoken, &query.pdir_fid, query.page)
        .await
        .map_err(ApiError::from_quark)?;
    if let Ok(mut stored) = state.share.write() {
        if let Some(stored) = stored.as_mut() {
            for item in items.iter().cloned() {
                stored.files.insert(item.fid.clone(), item);
            }
        }
    }
    Ok(Json(json!({ "items": items, "metadata": metadata })))
}

fn current_file(state: &BackendState, fid: &str) -> Result<(ShareItem, ShareContext), ApiError> {
    let share = state
        .share
        .read()
        .map_err(|_| ApiError::bad_request("分享状态锁不可用"))?
        .clone()
        .ok_or_else(|| ApiError::bad_request("请先打开分享链接"))?;
    let item = share
        .files
        .get(fid)
        .cloned()
        .ok_or_else(|| ApiError::not_found("文件不在当前分享上下文中，请重新打开目录"))?;
    if item.is_dir {
        return Err(ApiError::not_found("目录不能作为流媒体文件打开"));
    }
    Ok((item, share))
}

struct TempFileCleanup {
    client: QuarkClient,
    fid: Option<String>,
}

impl TempFileCleanup {
    fn new(client: QuarkClient, fid: String) -> Self {
        Self {
            client,
            fid: Some(fid),
        }
    }

    fn same_file(&self, other: &TempFileCleanup) -> bool {
        match (&self.fid, &other.fid) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    }

    fn disarm(&mut self) {
        self.fid = None;
    }
}

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let Some(fid) = self.fid.take() else {
            return;
        };
        let client = self.client.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = client.delete_files(&[fid]).await;
            });
        }
    }
}

async fn stream_source(
    state: &BackendState,
    item: &ShareItem,
    share: &ShareContext,
    force_refresh: bool,
) -> Result<(String, String, Option<TempFileCleanup>), ApiError> {
    if force_refresh {
        state
            .client
            .ensure_puus(true)
            .await
            .map_err(ApiError::from_quark)?;
        state.forget_stream_source(&item.fid);
    } else if let Some((url, cookie)) = state.cached_stream_source(&item.fid) {
        return Ok((url, cookie, None));
    }
    let mut effective_share = share.clone();
    let mut last_error = None;
    for attempt in 0..3 {
        match state
            .client
            .get_download_url(
                &item.fid,
                Some(&effective_share),
                Some(&item.share_fid_token),
            )
            .await
        {
            Ok((url, cookie)) => {
                state.remember_stream_source(&item.fid, &url, &cookie);
                return Ok((url, cookie, None));
            }
            Err(error) => {
                if error.is_size_limit() {
                    last_error = Some(error);
                    break;
                }
                if error.is_share_token() {
                    last_error = Some(error);
                    if let Ok(stoken) = state
                        .client
                        .get_stoken(&effective_share.pwd_id, &effective_share.passcode)
                        .await
                    {
                        effective_share.stoken = stoken;
                        if let Ok(mut current) = state.share.write() {
                            if let Some(current) = current.as_mut() {
                                current.stoken = effective_share.stoken.clone();
                            }
                        }
                        continue;
                    }
                    break;
                }
                if error.is_auth() && attempt < 2 {
                    last_error = Some(error);
                    state
                        .client
                        .ensure_puus(true)
                        .await
                        .map_err(ApiError::from_quark)?;
                    continue;
                }
                return Err(ApiError::from_quark(error));
            }
        }
    }

    let last_error = last_error.unwrap_or_else(|| QuarkError::new("无法获取夸克流媒体直链"));
    if !last_error.is_size_limit() {
        return Err(ApiError::from_quark(last_error));
    }
    if effective_share.pwd_id.is_empty() || effective_share.stoken.is_empty() {
        return Err(ApiError::from_quark(last_error));
    }

    let folder_id = {
        let mut folder = state.stream_temp_folder.lock().await;
        if let Some(folder_id) = folder.as_ref() {
            folder_id.clone()
        } else {
            let folder_id = state
                .client
                .create_folder("quark-stream-cache", "0")
                .await
                .map_err(ApiError::from_quark)?;
            *folder = Some(folder_id.clone());
            folder_id
        }
    };
    let saved = state
        .client
        .save_share_item(&effective_share, item, &folder_id)
        .await
        .map_err(ApiError::from_quark)?;
    let (url, cookie) = state
        .client
        .get_download_url(&saved.fid, None, None)
        .await
        .map_err(ApiError::from_quark)?;
    Ok((
        url,
        cookie,
        Some(TempFileCleanup::new(state.client.clone(), saved.fid)),
    ))
}

async fn send_upstream(
    client: &QuarkClient,
    url: &str,
    cookie: &str,
    range: Option<ByteRange>,
) -> Result<reqwest::Response, ApiError> {
    let mut request = client.http.get(url).headers(stream_request_headers(cookie));
    if let Some(range) = range {
        request = request.header(
            header::RANGE,
            format!("bytes={}-{}", range.start, range.end),
        );
    }
    request.send().await.map_err(|error| {
        ApiError::from_quark(QuarkError::new(format!("连接上游流媒体失败: {error}")))
    })
}

fn streaming_body(response: reqwest::Response, cleanup: Option<TempFileCleanup>) -> Body {
    Body::from_stream(async_stream::stream! {
        let _cleanup = cleanup;
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            yield chunk.map_err(std::io::Error::other);
        }
    })
}

/// Forward the upstream body after discarding `skip` leading bytes and at most
/// `limit` payload bytes, so the local response only ever carries the exact
/// requested range even when the upstream ignores or overshoots the Range.
fn bounded_upstream_body(
    response: reqwest::Response,
    skip: u64,
    limit: u64,
    cleanup: Option<TempFileCleanup>,
) -> Body {
    Body::from_stream(async_stream::stream! {
        let _cleanup = cleanup;
        let mut chunks = response.bytes_stream();
        let mut remaining_skip = skip;
        let mut remaining_limit = limit;
        while remaining_limit > 0 {
            let next = chunks.next().await;
            let chunk = match next {
                Some(Ok(chunk)) => chunk,
                Some(Err(error)) => {
                    yield Err(std::io::Error::other(error.to_string()));
                    break;
                }
                None => break,
            };
            let mut chunk = chunk;
            if remaining_skip > 0 {
                let skip_now = remaining_skip.min(chunk.len() as u64) as usize;
                chunk = chunk.slice(skip_now..);
                remaining_skip -= skip_now as u64;
                if chunk.is_empty() {
                    continue;
                }
            }
            let take = remaining_limit.min(chunk.len() as u64) as usize;
            remaining_limit -= take as u64;
            yield Ok(chunk.slice(..take));
        }
    })
}

/// Leading byte offset declared by an upstream `206` Content-Range header.
fn content_range_start(value: Option<&HeaderValue>) -> Option<u64> {
    let value = value?.to_str().ok()?;
    let rest = value.strip_prefix("bytes ")?;
    rest.split('-').next()?.parse().ok()
}

/// Total size declared by an upstream `206` Content-Range header.
fn content_range_total(value: Option<&HeaderValue>) -> Option<u64> {
    let value = value?.to_str().ok()?;
    let rest = value.strip_prefix("bytes ")?.rsplit('/').next()?.trim();
    if rest == "*" {
        return None;
    }
    rest.parse().ok()
}

/// Bytes to discard from the front of an upstream range response so the local
/// body starts exactly at `range.start`. `partial` is false when the upstream
/// ignored the Range header and answered `200`.
fn range_skip(range: ByteRange, upstream_start: Option<u64>, partial: bool) -> Result<u64, ApiError> {
    match upstream_start {
        Some(start) if start > range.start => Err(ApiError::from_quark(QuarkError::new(
            "上游 Range 起点超前，无法安全转发",
        ))),
        Some(start) => Ok(range.start - start),
        None if partial => Err(ApiError::from_quark(QuarkError::new(
            "上游 206 响应缺少 Content-Range，无法确定字节偏移",
        ))),
        None => Ok(range.start),
    }
}

async fn single_range_response(
    state: &BackendState,
    item: &ShareItem,
    share: &ShareContext,
    range: ByteRange,
    mut url: String,
    mut cookie: String,
    mut cleanup: Option<TempFileCleanup>,
) -> Result<Response, ApiError> {
    let mut upstream = send_upstream(&state.client, &url, &cookie, Some(range)).await?;
    if matches!(
        upstream.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        drop(upstream);
        let refreshed = stream_source(state, item, share, true).await?;
        url = refreshed.0;
        cookie = refreshed.1;
        cleanup = refreshed.2;
        upstream = send_upstream(&state.client, &url, &cookie, Some(range)).await?;
    }
    let partial = upstream.status() == StatusCode::PARTIAL_CONTENT;
    if !partial && upstream.status() != StatusCode::OK {
        let status = upstream.status().as_u16();
        let body = upstream.bytes().await.unwrap_or_default();
        let detail = String::from_utf8_lossy(&body);
        let detail: String = detail.chars().take(240).collect();
        return Err(ApiError::from_quark(QuarkError::http(
            format!("上游流媒体请求失败: HTTP {status} {detail}"),
            status,
        )));
    }
    let skip = range_skip(range, content_range_start(upstream.headers().get(header::CONTENT_RANGE)), partial)?;
    let body = bounded_upstream_body(upstream, skip, range.length(), cleanup);
    let response = Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .body(body)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(with_headers(response, response_headers(item, Some(range), None)))
}

/// Outcome of trying to start a parallel range stream.
enum ParallelAttempt {
    Started(Response),
    /// Parallel fetching could not start safely; retry through the single
    /// upstream request path with the carried source.
    Fallback {
        url: String,
        cookie: String,
        cleanup: Option<TempFileCleanup>,
    },
    Failed(ApiError),
}

async fn try_parallel_response(
    state: &BackendState,
    item: &ShareItem,
    share: &ShareContext,
    range: ByteRange,
    url: String,
    cookie: String,
    cleanup: Option<TempFileCleanup>,
) -> ParallelAttempt {
    let first_end = (range.start + state.stream.chunk_size as u64 - 1).min(range.end);
    let mut url = url;
    let mut cookie = cookie;
    let mut cleanup = cleanup;
    let mut first = fetch_range_part(
        state.client.http.clone(),
        url.clone(),
        cookie.clone(),
        range.start,
        first_end,
        state.stream.retries,
    )
    .await;
    if matches!(first, Err(PartError::Auth(_))) {
        // Refresh the signed URL before committing the local response; if the
        // refreshed source is still rejected the session is not recoverable.
        let refreshed = match stream_source(state, item, share, true).await {
            Ok(refreshed) => refreshed,
            Err(error) => return ParallelAttempt::Failed(error),
        };
        let replaced = std::mem::replace(&mut cleanup, refreshed.2);
        let same_file = match (&replaced, &cleanup) {
            (Some(old), Some(new)) => old.same_file(new),
            _ => false,
        };
        let mut replaced = replaced;
        if same_file {
            if let Some(old) = replaced.as_mut() {
                old.disarm();
            }
        }
        drop(replaced);
        url = refreshed.0;
        cookie = refreshed.1;
        first = fetch_range_part(
            state.client.http.clone(),
            url.clone(),
            cookie.clone(),
            range.start,
            first_end,
            state.stream.retries,
        )
        .await;
        if let Err(PartError::Auth(status)) = first {
            return ParallelAttempt::Failed(ApiError {
                status: StatusCode::UNAUTHORIZED,
                detail: format!("上游鉴权失败: HTTP {status}"),
                auth_required: true,
            });
        }
    }
    let first = match first {
        Ok(bytes) => bytes,
        Err(PartError::Failed(_)) => return ParallelAttempt::Fallback { url, cookie, cleanup },
        Err(PartError::Auth(status)) => {
            return ParallelAttempt::Failed(ApiError {
                status: StatusCode::UNAUTHORIZED,
                detail: format!("上游鉴权失败: HTTP {status}"),
                auth_required: true,
            });
        }
    };
    let stream = parallel_stream(
        state.client.http.clone(),
        url,
        cookie,
        range,
        state.stream,
        cleanup,
        first,
    );
    let body = Body::from_stream(stream);
    let response = match Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .body(body)
    {
        Ok(response) => response,
        Err(error) => return ParallelAttempt::Failed(ApiError::bad_request(error.to_string())),
    };
    ParallelAttempt::Started(with_headers(
        response,
        response_headers(item, Some(range), None),
    ))
}

async fn full_source_response(
    state: &BackendState,
    item: &ShareItem,
    share: &ShareContext,
    mut url: String,
    mut cookie: String,
    mut cleanup: Option<TempFileCleanup>,
) -> Result<Response, ApiError> {
    let mut upstream = send_upstream(&state.client, &url, &cookie, None).await?;
    if matches!(
        upstream.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        drop(upstream);
        let refreshed = stream_source(state, item, share, true).await?;
        url = refreshed.0;
        cookie = refreshed.1;
        cleanup = refreshed.2;
        upstream = send_upstream(&state.client, &url, &cookie, None).await?;
    }
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !upstream.status().is_success() {
        return Err(ApiError::from_quark(QuarkError::http(
            format!("上游流媒体请求失败: HTTP {}", upstream.status().as_u16()),
            upstream.status().as_u16(),
        )));
    }
    let length = upstream
        .content_length()
        .or_else(|| u64::try_from(item.size.max(0)).ok());
    let body = streaming_body(upstream, cleanup);
    let response = Response::builder()
        .status(status)
        .body(body)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(with_headers(response, response_headers(item, None, length)))
}

async fn share_stream(
    State(state): State<BackendState>,
    AxumPath(fid): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (item, share) = current_file(&state, &fid)?;
    let total = u64::try_from(item.size.max(0)).unwrap_or(0);
    let range = parse_range(headers.get(header::RANGE), total).map_err(|error| ApiError {
        status: StatusCode::RANGE_NOT_SATISFIABLE,
        detail: error.detail,
        auth_required: false,
    })?;
    let (url, cookie, cleanup) = stream_source(&state, &item, &share, false).await?;
    if let Some(range) = range {
        if range.length() >= state.stream.threshold as u64 {
            return match try_parallel_response(&state, &item, &share, range, url, cookie, cleanup)
                .await
            {
                ParallelAttempt::Started(response) => Ok(response),
                ParallelAttempt::Failed(error) => Err(error),
                ParallelAttempt::Fallback { url, cookie, cleanup } => {
                    single_range_response(&state, &item, &share, range, url, cookie, cleanup).await
                }
            };
        }
        return single_range_response(&state, &item, &share, range, url, cookie, cleanup).await;
    }
    full_source_response(&state, &item, &share, url, cookie, cleanup).await
}

async fn share_stream_head(
    State(state): State<BackendState>,
    AxumPath(fid): AxumPath<String>,
) -> Result<Response, ApiError> {
    let (item, share) = current_file(&state, &fid)?;
    let total = u64::try_from(item.size.max(0)).unwrap_or(0);
    let (mut url, mut cookie, mut cleanup) = stream_source(&state, &item, &share, false).await?;
    // Probe with a one-byte range so the upstream reports the full size in
    // Content-Range instead of transferring the whole file.
    let probe_range = if total > 0 {
        Some(ByteRange {
            start: 0,
            end: 0,
            total,
        })
    } else {
        None
    };
    let mut upstream = send_upstream(&state.client, &url, &cookie, probe_range).await?;
    if matches!(
        upstream.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        drop(upstream);
        let refreshed = stream_source(&state, &item, &share, true).await?;
        url = refreshed.0;
        cookie = refreshed.1;
        cleanup = refreshed.2;
        upstream = send_upstream(&state.client, &url, &cookie, probe_range).await?;
    }
    if !upstream.status().is_success() {
        return Err(ApiError::from_quark(QuarkError::http(
            format!("上游流媒体请求失败: HTTP {}", upstream.status().as_u16()),
            upstream.status().as_u16(),
        )));
    }
    let listed = u64::try_from(item.size.max(0)).ok();
    let length = if upstream.status() == StatusCode::PARTIAL_CONTENT {
        content_range_total(upstream.headers().get(header::CONTENT_RANGE))
            .or_else(|| upstream.content_length())
            .or(listed)
    } else {
        upstream.content_length().or(listed)
    };
    drop(cleanup);
    let response = Response::builder()
        .status(StatusCode::OK)
        .body(Body::empty())
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(with_headers(response, response_headers(&item, None, length)))
}

fn with_headers(mut response: Response, headers: HeaderMap) -> Response {
    response.headers_mut().extend(headers);
    response
}

fn qr_data_url(url: &str) -> Result<String, QuarkError> {
    let code = QrCode::new(url.as_bytes())
        .map_err(|error| QuarkError::new(format!("生成二维码失败: {error}")))?;
    let image = code.render::<Luma<u8>>().min_dimensions(256, 256).build();
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageLuma8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(|error| QuarkError::new(format!("编码二维码失败: {error}")))?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
    ))
}

async fn config(State(state): State<BackendState>) -> Json<Value> {
    Json(
        json!({ "default_save_dir": state.settings_file.parent().unwrap_or_else(|| std::path::Path::new("data")).join("downloads").display().to_string() }),
    )
}

async fn history_list(State(state): State<BackendState>) -> Json<Vec<WatchHistoryEntry>> {
    Json(state.history.load())
}

async fn history_upsert(
    State(state): State<BackendState>,
    Json(request): Json<WatchHistoryRequest>,
) -> Result<Json<WatchHistoryEntry>, ApiError> {
    Ok(Json(state.history.upsert(request)?))
}

#[derive(Deserialize)]
struct HistoryRemoveQuery {
    pwd_id: Option<String>,
}

async fn history_remove(
    State(state): State<BackendState>,
    AxumPath(fid): AxumPath<String>,
    Query(query): Query<HistoryRemoveQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({ "ok": state.history.remove(&fid, query.pwd_id.as_deref())? }),
    ))
}

async fn history_clear(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    state.history.clear()?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct SettingsRequest {
    safe_dirs: Option<Vec<String>>,
    keep_free_gb: Option<f64>,
    auto_clean: Option<bool>,
}

async fn settings_get(State(state): State<BackendState>) -> Json<Settings> {
    Json(load_settings(&state))
}

async fn settings_post(
    State(state): State<BackendState>,
    Json(request): Json<SettingsRequest>,
) -> Result<Json<Settings>, ApiError> {
    let mut settings = load_settings(&state);
    if let Some(safe_dirs) = request.safe_dirs {
        settings.safe_dirs = safe_dirs
            .into_iter()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect();
    }
    if let Some(keep_free_gb) = request.keep_free_gb {
        settings.keep_free_gb = if keep_free_gb.is_finite() {
            keep_free_gb.max(0.0)
        } else {
            0.0
        };
    }
    if let Some(auto_clean) = request.auto_clean {
        settings.auto_clean = auto_clean;
    }
    save_settings(&state, &settings)?;
    Ok(Json(settings))
}

async fn download_start(
    State(state): State<BackendState>,
    Json(request): Json<DownloadStartRequest>,
) -> Result<Json<Value>, ApiError> {
    let share = state
        .share
        .read()
        .map_err(|_| ApiError::bad_request("分享状态锁不可用"))?
        .clone()
        .ok_or_else(|| ApiError::bad_request("请先打开分享链接"))?;
    let mut auto_cleaned = Vec::new();
    let settings = load_settings(&state);
    if settings.auto_clean {
        let required = request
            .files
            .iter()
            .map(|file| file.size.max(0))
            .sum::<i64>();
        let scan = drive_scan_value(&state, required).await?;
        let plan = scan.get("plan").cloned().unwrap_or_else(|| json!({}));
        let needed = plan.get("needed").and_then(Value::as_i64).unwrap_or(0);
        let deletions = plan
            .get("deletions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if needed > 0 && !deletions.is_empty() {
            let fids = deletions
                .iter()
                .filter_map(|item| item.get("fid").and_then(Value::as_str).map(str::to_owned))
                .collect::<Vec<_>>();
            state
                .client
                .delete_files(&fids)
                .await
                .map_err(ApiError::from_quark)?;
            auto_cleaned = deletions;
        }
    }
    let default_dir = state
        .settings_file
        .parent()
        .unwrap_or_else(|| std::path::Path::new("data"))
        .join("downloads");
    let (job_id, count) =
        state
            .downloads
            .start(state.client.clone(), share, request, default_dir)?;
    Ok(Json(
        json!({ "job_id": job_id, "count": count, "auto_cleaned": auto_cleaned }),
    ))
}

async fn downloads_list(State(state): State<BackendState>) -> Json<Vec<DownloadJob>> {
    Json(state.downloads.snapshot())
}

async fn download_job(
    State(state): State<BackendState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<DownloadJob>, ApiError> {
    state
        .downloads
        .snapshot_one(&id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("任务不存在"))
}

async fn download_cancel(
    State(state): State<BackendState>,
    Json(request): Json<CancelRequest>,
) -> Json<Value> {
    Json(json!({ "ok": state.downloads.cancel(&request.job_id) }))
}

fn is_safe_drive_name(name: &str, safe_dirs: &[String]) -> bool {
    name.starts_with("quark-dl-") || safe_dirs.iter().any(|safe| safe == name)
}

#[async_recursion::async_recursion]
async fn folder_size(
    client: &QuarkClient,
    fid: &str,
    seen: &mut Vec<String>,
    depth: usize,
) -> Result<i64, QuarkError> {
    if depth > 20 || seen.iter().any(|item| item == fid) {
        return Ok(0);
    }
    seen.push(fid.to_owned());
    let mut total = 0_i64;
    let mut page = 1_i64;
    loop {
        let items = client.list_files(fid, page, 100).await?;
        if items.is_empty() {
            break;
        }
        for item in &items {
            total += if item.is_dir {
                folder_size(client, &item.fid, seen, depth + 1).await?
            } else {
                item.size.max(0)
            };
        }
        if items.len() < 100 {
            break;
        }
        page += 1;
    }
    Ok(total)
}

async fn drive_capacity(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    if !state.client.is_logged_in().await {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            detail: "未登录".to_owned(),
            auth_required: true,
        });
    }
    Ok(Json(
        state
            .client
            .capacity()
            .await
            .map_err(ApiError::from_quark)?,
    ))
}

async fn drive_scan_value(state: &BackendState, extra_keep: i64) -> Result<Value, ApiError> {
    if !state.client.is_logged_in().await {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            detail: "未登录".to_owned(),
            auth_required: true,
        });
    }
    let settings = load_settings(&state);
    let capacity = state
        .client
        .capacity()
        .await
        .map_err(ApiError::from_quark)?;
    let summary = capacity
        .get("capacity_summary")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let total_capacity =
        value_i64(summary.get("sum_capacity").unwrap_or(&Value::Null)).unwrap_or(0);
    let root = state
        .client
        .list_files("0", 1, 100)
        .await
        .map_err(ApiError::from_quark)?;
    let mut total_used = 0_i64;
    let mut scanned = Vec::new();
    for item in root {
        let size = if item.is_dir {
            folder_size(&state.client, &item.fid, &mut Vec::new(), 0)
                .await
                .map_err(ApiError::from_quark)?
        } else {
            item.size.max(0)
        };
        total_used += size;
        scanned.push(json!({ "fid": item.fid, "name": item.name, "is_dir": item.is_dir, "size": size, "safe": is_safe_drive_name(&item.name, &settings.safe_dirs) }));
    }
    let free = (total_capacity - total_used).max(0);
    let keep_free = ((settings.keep_free_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0) as i64)
        .saturating_add(extra_keep.max(0));
    let needed = (keep_free - free).max(0);
    let mut deletions = scanned
        .iter()
        .filter(|item| {
            !item["safe"].as_bool().unwrap_or(false) && item["size"].as_i64().unwrap_or(0) > 0
        })
        .cloned()
        .collect::<Vec<_>>();
    deletions.sort_by(|left, right| {
        let left_dir = !left["is_dir"].as_bool().unwrap_or(false);
        let right_dir = !right["is_dir"].as_bool().unwrap_or(false);
        left_dir.cmp(&right_dir).then_with(|| {
            right["size"]
                .as_i64()
                .unwrap_or(0)
                .cmp(&left["size"].as_i64().unwrap_or(0))
        })
    });
    let mut freed = 0_i64;
    deletions.retain(|item| {
        if freed >= needed {
            return false;
        }
        freed += item["size"].as_i64().unwrap_or(0);
        true
    });
    Ok(json!({
        "capacity": capacity,
        "items": scanned,
        "total_used": total_used,
        "plan": { "total_capacity": total_capacity, "total_used": total_used, "free": free, "keep_free": keep_free, "needed": needed, "enough": needed <= 0, "deletions": deletions, "freed": freed },
        "settings": settings,
    }))
}

async fn drive_scan(State(state): State<BackendState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(drive_scan_value(&state, 0).await?))
}

#[derive(Deserialize)]
struct CleanupRequest {
    #[serde(default)]
    confirm: bool,
}

async fn drive_cleanup(
    State(state): State<BackendState>,
    Json(request): Json<CleanupRequest>,
) -> Result<Json<Value>, ApiError> {
    let scan = drive_scan_value(&state, 0).await?;
    let plan = scan.get("plan").cloned().unwrap_or_else(|| json!({}));
    let needed = plan.get("needed").and_then(Value::as_i64).unwrap_or(0);
    if needed <= 0 {
        return Ok(Json(
            json!({ "ok": true, "skipped": "空间充足，无需清理", "plan": plan, "result": Value::Null }),
        ));
    }
    if !request.confirm {
        return Err(ApiError::bad_request("请先确认清理计划（confirm=true）"));
    }
    let deletions = plan
        .get("deletions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if deletions.is_empty() {
        return Err(ApiError::bad_request("没有可清理的安全区之外文件"));
    }
    let fids = deletions
        .iter()
        .filter_map(|item| item.get("fid").and_then(Value::as_str).map(str::to_owned))
        .collect::<Vec<_>>();
    state
        .client
        .delete_files(&fids)
        .await
        .map_err(ApiError::from_quark)?;
    Ok(Json(
        json!({ "ok": true, "plan": plan, "result": { "deleted": deletions, "freed": plan.get("freed").cloned().unwrap_or_else(|| json!(0)) } }),
    ))
}

pub fn router(state: BackendState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/style.css", get(style))
        .route("/app.js", get(app_script))
        .route("/api/runtime", get(runtime))
        .route("/api/login/start", get(login_start))
        .route("/api/login/status", get(login_status))
        .route("/api/account", get(account))
        .route("/api/logout", post(logout))
        .route("/api/share/open", post(share_open))
        .route("/api/share/files", get(share_files))
        .route(
            "/api/share/stream/{fid}",
            get(share_stream).head(share_stream_head),
        )
        .route("/api/download/start", post(download_start))
        .route("/api/downloads", get(downloads_list))
        .route("/api/downloads/{id}", get(download_job))
        .route("/api/downloads/cancel", post(download_cancel))
        .route("/api/config", get(config))
        .route(
            "/api/history",
            get(history_list).post(history_upsert).delete(history_clear),
        )
        .route("/api/history/{fid}", delete(history_remove))
        .route("/api/settings", get(settings_get).post(settings_post))
        .route("/api/drive/capacity", get(drive_capacity))
        .route("/api/drive/scan", get(drive_scan))
        .route("/api/drive/cleanup", post(drive_cleanup))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .with_state(state)
}

pub struct ServerHandle {
    shutdown: Option<oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

pub fn spawn_server(data_dir: PathBuf) -> Result<ServerHandle, String> {
    let state = BackendState::new(data_dir)?;
    let (ready_sender, ready_receiver) = std::sync::mpsc::channel::<Result<(), String>>();
    let (shutdown_sender, shutdown_receiver) = oneshot::channel();
    let join = std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = ready_sender.send(Err(format!("创建 Rust backend runtime 失败: {error}")));
                return;
            }
        };
        runtime.block_on(async move {
            let listener = match TcpListener::bind((BACKEND_HOST, BACKEND_PORT)).await {
                Ok(listener) => listener,
                Err(error) => {
                    let _ = ready_sender.send(Err(format!("绑定 Rust backend 端口失败: {error}")));
                    return;
                }
            };
            let _ = ready_sender.send(Ok(()));
            let _ = axum::serve(listener, router(state))
                .with_graceful_shutdown(async {
                    let _ = shutdown_receiver.await;
                })
                .await;
        });
    });
    match ready_receiver.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(ServerHandle {
            shutdown: Some(shutdown_sender),
            join: Some(join),
        }),
        Ok(Err(error)) => {
            let _ = join.join();
            Err(error)
        }
        Err(_) => Err("Rust backend 启动超时".to_owned()),
    }
}

impl ServerHandle {
    pub fn stop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        content_range_start, content_range_total, content_type, normalize_item, parse_range,
        range_skip, safe_filename, spawn_server, ByteRange,
    };
    use axum::http::HeaderValue;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    #[test]
    fn server_starts_and_reports_rust_runtime() {
        let data_dir = std::env::temp_dir().join(format!("quark-flow-test-{}", std::process::id()));
        let mut server = spawn_server(data_dir.clone()).expect("Rust backend should start");
        let mut stream = TcpStream::connect((super::BACKEND_HOST, super::BACKEND_PORT))
            .expect("server should listen");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        stream
            .write_all(b"GET /api/runtime HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .expect("request should be sent");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .expect("response should be readable");
        assert!(response.contains("\"backend\":\"rust\""));
        server.stop();
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[test]
    fn range_parser_handles_open_and_suffix_ranges() {
        let open = HeaderValue::from_static("bytes=10-");
        let suffix = HeaderValue::from_static("bytes=-20");
        assert_eq!(
            parse_range(Some(&open), 100)
                .unwrap()
                .map(|range| (range.start, range.end)),
            Some((10, 99))
        );
        assert_eq!(
            parse_range(Some(&suffix), 100)
                .unwrap()
                .map(|range| (range.start, range.end)),
            Some((80, 99))
        );
        assert!(parse_range(Some(&HeaderValue::from_static("bytes=100-101")), 100).is_err());
        assert!(parse_range(Some(&HeaderValue::from_static("bytes=1-2,4-5")), 100).is_err());
    }

    #[test]
    fn item_normalization_matches_python_contract() {
        let item = normalize_item(&json!({ "fid": "file-1", "file_type": 0, "size": "12" }));
        assert_eq!(item.name, "未命名");
        assert!(item.is_dir);
        assert_eq!(item.size, 12);
        assert_eq!(item.pdir_fid, "0");
    }

    #[test]
    fn content_type_covers_media_and_subtitle_files() {
        assert_eq!(content_type("movie.mkv"), "video/x-matroska");
        assert_eq!(content_type("MOVIE.MP4"), "video/mp4");
        assert_eq!(content_type("song.flac"), "audio/flac");
        assert_eq!(content_type("subtitle.chs.srt"), "text/plain; charset=utf-8");
        assert_eq!(content_type("archive.zip"), "application/octet-stream");
    }

    #[test]
    fn safe_filename_replaces_path_and_control_characters() {
        assert_eq!(safe_filename("../a/b:c?.mkv"), ".._a_b_c_.mkv");
        assert_eq!(safe_filename("  spaced   name  "), "spaced name");
        assert_eq!(safe_filename("///"), "___");
        assert_eq!(safe_filename("   "), "unnamed");
    }

    #[test]
    fn content_range_helpers_parse_offsets_and_totals() {
        let header = HeaderValue::from_static("bytes 262144-393215/1048576");
        assert_eq!(content_range_start(Some(&header)), Some(262144));
        assert_eq!(content_range_total(Some(&header)), Some(1048576));
        let wildcard = HeaderValue::from_static("bytes 0-0/*");
        assert_eq!(content_range_start(Some(&wildcard)), Some(0));
        assert_eq!(content_range_total(Some(&wildcard)), None);
        assert_eq!(content_range_start(Some(&HeaderValue::from_static("chunky")),), None);
        assert_eq!(content_range_start(None), None);
    }

    #[test]
    fn range_skip_rejects_ahead_offsets_and_missing_content_range() {
        let range = ByteRange {
            start: 1000,
            end: 1999,
            total: 4000,
        };
        assert_eq!(range_skip(range, Some(1000), true).unwrap(), 0);
        assert_eq!(range_skip(range, Some(400), true).unwrap(), 600);
        // An upstream 200 ignored the Range header: skip the whole prefix.
        assert_eq!(range_skip(range, None, false).unwrap(), 1000);
        assert!(range_skip(range, Some(1200), true).is_err());
        // A 206 without Content-Range is ambiguous and must be refused.
        assert!(range_skip(range, None, true).is_err());
    }
}
