use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use ureq::OrAnyStatus;

pub const UPDATE_REPOSITORY: &str = "dacintliaoyuan/UM2API";
pub const MANIFEST_ASSET_NAME: &str = "UM2API-update.json";
pub const SIGNATURE_ASSET_NAME: &str = "UM2API-update.json.sig";
pub const MAX_RELEASE_LIST_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: u64 = 65_536;
pub const MAX_NOTES_BYTES: usize = 16_384;

const RELEASES_URL: &str =
    "https://api.github.com/repos/dacintliaoyuan/UM2API/releases?per_page=100";
const USER_AGENT: &str = "UM2API";
const JSON_ACCEPT: &str = "application/vnd.github+json";
const OCTET_STREAM_ACCEPT: &str = "application/octet-stream";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[path = "source/connection.rs"]
mod connection;

#[derive(Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
    received: Arc<AtomicU64>,
    sockets: Arc<connection::Sockets>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.sockets.interrupt();
    }

    /// 本次操作收到的包体字节数，完成验签和摘要检查之前不能视为安装就绪。
    pub fn asset_bytes_received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub id: u64,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateManifest {
    pub schema: u64,
    pub repository: String,
    pub target: String,
    pub version: String,
    pub notes: String,
    pub installer: UpdatePackage,
    pub portable: UpdatePackage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePackage {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmallAssetKind {
    Manifest,
    Signature,
}

pub struct FetchedManifest {
    pub raw: Vec<u8>,
    pub manifest: UpdateManifest,
}

pub enum SmallAsset {
    Manifest(FetchedManifest),
    Signature([u8; 64]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseLimit {
    ReleaseList,
    Asset,
    Manifest,
    Signature,
    Notes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Cancelled,
    RateLimited,
    Timeout,
    NotFound,
    Network,
    ResponseFormat,
    LimitExceeded(ResponseLimit),
    UnexpectedStatus(u16),
    InvalidRedirect,
    EmptyReleases,
    AssetSizeMismatch,
    IncompleteResponse,
    AssetNotFound,
    AmbiguousAsset,
    InvalidAssetId,
    InvalidAssetSize,
    InvalidSignature,
    InvalidManifest(&'static str),
    ReleaseMismatch(&'static str),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Cancelled => "更新请求已取消",
            Self::RateLimited => "GitHub 更新服务暂时限流",
            Self::Timeout => "连接 GitHub 更新服务超时",
            Self::NotFound => "GitHub 更新资源不存在",
            Self::Network => "无法连接 GitHub 更新服务",
            Self::ResponseFormat => "GitHub 更新响应格式无效",
            Self::LimitExceeded(ResponseLimit::ReleaseList) => "GitHub 发布列表超过大小限制",
            Self::LimitExceeded(ResponseLimit::Asset) => "更新附件超过大小限制",
            Self::LimitExceeded(ResponseLimit::Manifest) => "更新清单超过大小限制",
            Self::LimitExceeded(ResponseLimit::Signature) => "更新签名超过大小限制",
            Self::LimitExceeded(ResponseLimit::Notes) => "更新说明超过大小限制",
            Self::UnexpectedStatus(status) => {
                return write!(formatter, "GitHub 更新服务返回了意外的状态码 {status}");
            }
            Self::InvalidRedirect => "更新附件跳转地址无效",
            Self::EmptyReleases => "GitHub 发布列表为空",
            Self::AssetSizeMismatch => "更新附件大小与发布元数据不符",
            Self::IncompleteResponse => "更新附件响应不完整",
            Self::AssetNotFound => "当前版本没有指定的更新附件",
            Self::AmbiguousAsset => "当前版本存在多个同名更新附件",
            Self::InvalidAssetId => "更新附件标识无效",
            Self::InvalidAssetSize => "更新附件大小无效",
            Self::InvalidSignature => "更新附件签名格式无效",
            Self::InvalidManifest(reason) | Self::ReleaseMismatch(reason) => reason,
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for UpdateError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportFailure {
    Timeout,
    Network,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectHost {
    ReleaseAssets,
    Objects,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestTarget {
    Releases,
    Asset { asset_id: u64 },
    AssetRedirect { asset_id: u64, host: RedirectHost },
}

#[derive(Clone)]
pub struct HttpRequest {
    target: RequestTarget,
    url: String,
    accept: &'static str,
}

impl HttpRequest {
    pub fn target(&self) -> &RequestTarget {
        &self.target
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn accept(&self) -> &'static str {
        self.accept
    }

    pub fn user_agent(&self) -> &'static str {
        USER_AGENT
    }
}

pub struct HttpResponse {
    status: u16,
    locations: Vec<String>,
    content_length: Option<u64>,
    reader: Box<dyn Read + Send + Sync>,
}

impl HttpResponse {
    pub fn new(status: u16, reader: impl Read + Send + Sync + 'static) -> Self {
        Self {
            status,
            locations: Vec::new(),
            content_length: None,
            reader: Box::new(reader),
        }
    }

    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.locations.push(location.into());
        self
    }

    pub fn with_locations(mut self, locations: Vec<String>) -> Self {
        self.locations = locations;
        self
    }

    pub fn with_content_length(mut self, content_length: u64) -> Self {
        self.content_length = Some(content_length);
        self
    }
}

pub trait Transport: Send + Sync {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, TransportFailure>;
}

pub struct UreqTransport {
    agent: ureq::Agent,
    connector: Option<Arc<connection::Connector>>,
}

impl UreqTransport {
    pub fn cancellable(cancel: &CancellationToken, tls: Arc<ureq::rustls::ClientConfig>) -> Self {
        let connector = Arc::new(connection::Connector {
            cancel: cancel.clone(),
            tls,
            expired: AtomicBool::new(false),
        });
        Self {
            agent: Self::builder().tls_connector(connector.clone()).build(),
            connector: Some(connector),
        }
    }

    pub fn new() -> Self {
        Self {
            agent: Self::builder().build(),
            connector: None,
        }
    }

    fn builder() -> ureq::AgentBuilder {
        ureq::AgentBuilder::new()
            .redirects(0)
            .redirect_auth_headers(ureq::RedirectAuthHeaders::Never)
            .try_proxy_from_env(false)
            .https_only(true)
            .max_idle_connections(0)
            .max_idle_connections_per_host(0)
            .user_agent(USER_AGENT)
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(IO_TIMEOUT)
            .timeout_write(IO_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for UreqTransport {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, TransportFailure> {
        let agent = self.agent.clone();
        let request = request.clone();
        let get = move || get_response(&agent, &request);
        if let Some(connector) = &self.connector {
            connection::before_headers(connector, get)
        } else {
            get()
        }
    }
}

fn get_response(
    agent: &ureq::Agent,
    request: &HttpRequest,
) -> Result<HttpResponse, TransportFailure> {
    let outgoing = agent
        .get(&request.url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", request.accept);
    let response = outgoing
        .call()
        .or_any_status()
        .map_err(classify_ureq_transport)?;
    let status = response.status();
    let locations = response
        .all("location")
        .into_iter()
        .map(str::to_owned)
        .collect();
    let content_length = response
        .header("content-length")
        .and_then(|value| value.trim().parse::<u64>().ok());
    let reader = response.into_reader();
    Ok(HttpResponse {
        status,
        locations,
        content_length,
        reader,
    })
}

fn classify_ureq_transport(error: ureq::Transport) -> TransportFailure {
    let mut current = Some(&error as &(dyn std::error::Error + 'static));
    while let Some(error) = current {
        if let Some(io_error) = error.downcast_ref::<io::Error>() {
            if matches!(
                io_error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) {
                return TransportFailure::Timeout;
            }
        }
        current = error.source();
    }
    if error
        .message()
        .is_some_and(|message| message.to_ascii_lowercase().contains("timed out"))
    {
        TransportFailure::Timeout
    } else {
        TransportFailure::Network
    }
}

struct BoundedReader {
    inner: Box<dyn Read + Send + Sync>,
    cancel: CancellationToken,
    maximum: u64,
    expected: Option<u64>,
    limit: ResponseLimit,
    read: u64,
    finished: bool,
}

impl BoundedReader {
    fn new(
        inner: Box<dyn Read + Send + Sync>,
        cancel: CancellationToken,
        maximum: u64,
        expected: Option<u64>,
        limit: ResponseLimit,
    ) -> Self {
        Self {
            inner,
            cancel,
            maximum,
            expected,
            limit,
            read: 0,
            finished: false,
        }
    }

    fn check_cancel_and_progress(&self) -> Result<(), UpdateError> {
        if self.cancel.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        if self.read > self.maximum {
            return Err(UpdateError::LimitExceeded(self.limit));
        }
        if self.expected.is_some_and(|expected| self.read > expected) {
            return Err(UpdateError::AssetSizeMismatch);
        }
        Ok(())
    }

    fn read_next(&mut self, buffer: &mut [u8]) -> Result<usize, UpdateError> {
        // 遇到不消耗字节的系统中断时，重新检查取消。连续中断也保留终止条件。
        for attempt in 0..=8 {
            self.check_cancel_and_progress()?;
            let result = self.inner.read(buffer);
            self.check_cancel_and_progress()?;
            match result {
                Err(e) if e.kind() == io::ErrorKind::Interrupted && attempt < 8 => continue,
                other => return other.map_err(classify_read_error),
            }
        }
        Err(UpdateError::Network)
    }

    fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, UpdateError> {
        self.check_cancel_and_progress()?;
        if self.finished {
            return Ok(0);
        }
        if buffer.is_empty() {
            return Ok(0);
        }

        let available = match self.expected {
            Some(expected) => expected.saturating_sub(self.read).saturating_add(1),
            None => self.maximum.saturating_sub(self.read).saturating_add(1),
        };
        let allowed = usize::try_from(available).unwrap_or(usize::MAX);
        let allowed = allowed.min(buffer.len());
        let count = self.read_next(&mut buffer[..allowed])?;
        if count > allowed {
            return Err(UpdateError::ResponseFormat);
        }
        let next = self
            .read
            .checked_add(count as u64)
            .ok_or(UpdateError::LimitExceeded(self.limit))?;
        if next > self.maximum {
            return Err(UpdateError::LimitExceeded(self.limit));
        }
        if self.expected.is_some_and(|expected| next > expected) {
            return Err(UpdateError::AssetSizeMismatch);
        }
        self.read = next;
        if self.limit == ResponseLimit::Asset {
            self.cancel.received.store(next, Ordering::Relaxed);
        }

        if count == 0 {
            if self.expected.is_some_and(|expected| self.read != expected) {
                return Err(UpdateError::IncompleteResponse);
            }
            self.finished = true;
            return Ok(0);
        }

        if self.expected == Some(self.read) {
            let mut extra = [0u8; 1];
            let extra_count = self.read_next(&mut extra)?;
            if extra_count > 1 {
                return Err(UpdateError::ResponseFormat);
            }
            if extra_count != 0 {
                return Err(UpdateError::AssetSizeMismatch);
            }
            self.finished = true;
        }
        Ok(count)
    }
}

fn classify_read_error(error: io::Error) -> UpdateError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => UpdateError::Timeout,
        io::ErrorKind::UnexpectedEof => UpdateError::IncompleteResponse,
        io::ErrorKind::InvalidData => UpdateError::ResponseFormat,
        _ => UpdateError::Network,
    }
}

fn read_bounded(
    response: HttpResponse,
    cancel: &CancellationToken,
    maximum: u64,
    expected: Option<u64>,
    limit: ResponseLimit,
) -> Result<Vec<u8>, UpdateError> {
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    if response
        .content_length
        .is_some_and(|length| length > maximum)
    {
        return Err(UpdateError::LimitExceeded(limit));
    }
    if expected.is_some_and(|expected| expected > maximum) {
        return Err(UpdateError::LimitExceeded(limit));
    }

    let mut reader = BoundedReader::new(response.reader, cancel.clone(), maximum, expected, limit);
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader.read_chunk(&mut chunk)?;
        if count == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..count]);
    }
    Ok(body)
}

pub struct AssetReader {
    inner: BoundedReader,
    terminal: Option<UpdateError>,
}

impl AssetReader {
    pub fn expected_size(&self) -> u64 {
        self.inner.expected.unwrap_or(0)
    }

    pub fn bytes_read(&self) -> u64 {
        self.inner.read
    }

    pub fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, UpdateError> {
        if let Some(error) = self.terminal {
            return Err(error);
        }
        let result = self.inner.read_chunk(buffer);
        if let Err(error) = result {
            self.terminal = Some(error);
        }
        result
    }
}

impl Read for AssetReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buffer)
            .map_err(|error| io::Error::new(io::ErrorKind::Other, error))
    }
}

pub fn fetch_releases(
    transport: &dyn Transport,
    cancel: &CancellationToken,
) -> Result<Vec<Release>, UpdateError> {
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    let request = HttpRequest {
        target: RequestTarget::Releases,
        url: RELEASES_URL.to_string(),
        accept: JSON_ACCEPT,
    };
    let response = transport
        .get(&request)
        .map_err(|error| map_transport_failure(error, cancel))?;
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    if response.status != 200 {
        return Err(status_error(response.status));
    }
    let body = read_bounded(
        response,
        cancel,
        MAX_RELEASE_LIST_BYTES,
        None,
        ResponseLimit::ReleaseList,
    )?;
    parse_releases(&body)
}

pub fn fetch_asset_reader(
    transport: &dyn Transport,
    release: &Release,
    asset_name: &str,
    cancel: &CancellationToken,
) -> Result<AssetReader, UpdateError> {
    fetch_asset_reader_with_limit(
        transport,
        release,
        asset_name,
        MAX_ASSET_BYTES,
        ResponseLimit::Asset,
        cancel,
    )
}

fn fetch_asset_reader_with_limit(
    transport: &dyn Transport,
    release: &Release,
    asset_name: &str,
    maximum: u64,
    limit: ResponseLimit,
    cancel: &CancellationToken,
) -> Result<AssetReader, UpdateError> {
    let asset = select_asset(release, asset_name)?;
    if asset.size > maximum {
        return Err(UpdateError::LimitExceeded(limit));
    }
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    let initial_request = HttpRequest {
        target: RequestTarget::Asset { asset_id: asset.id },
        url: format!(
            "https://api.github.com/repos/{UPDATE_REPOSITORY}/releases/assets/{}",
            asset.id
        ),
        accept: OCTET_STREAM_ACCEPT,
    };
    let response = transport
        .get(&initial_request)
        .map_err(|error| map_transport_failure(error, cancel))?;
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    let redirect = match response.status {
        200 => None,
        302 => {
            if response.locations.len() != 1 {
                return Err(UpdateError::InvalidRedirect);
            }
            let host = validate_redirect(&response.locations[0])?;
            let location = response.locations[0].clone();
            Some((host, location))
        }
        status => return Err(status_error(status)),
    };
    let response = match redirect {
        None => response,
        Some((host, location)) => {
            drop(response);
            if cancel.is_cancelled() {
                return Err(UpdateError::Cancelled);
            }
            let redirect_request = HttpRequest {
                target: RequestTarget::AssetRedirect {
                    asset_id: asset.id,
                    host,
                },
                url: location,
                accept: OCTET_STREAM_ACCEPT,
            };
            let redirected = transport
                .get(&redirect_request)
                .map_err(|error| map_transport_failure(error, cancel))?;
            if cancel.is_cancelled() {
                return Err(UpdateError::Cancelled);
            }
            if redirected.status != 200 {
                return Err(status_error(redirected.status));
            }
            redirected
        }
    };

    if response
        .content_length
        .is_some_and(|length| length > maximum)
    {
        return Err(UpdateError::LimitExceeded(limit));
    }
    let inner = BoundedReader::new(
        response.reader,
        cancel.clone(),
        maximum,
        Some(asset.size),
        limit,
    );
    Ok(AssetReader {
        inner,
        terminal: None,
    })
}

pub fn fetch_small_asset(
    transport: &dyn Transport,
    release: &Release,
    kind: SmallAssetKind,
    cancel: &CancellationToken,
) -> Result<SmallAsset, UpdateError> {
    match kind {
        SmallAssetKind::Manifest => {
            let asset = select_asset(release, MANIFEST_ASSET_NAME)?;
            if asset.size > MAX_MANIFEST_BYTES {
                return Err(UpdateError::LimitExceeded(ResponseLimit::Manifest));
            }
            let reader = fetch_asset_reader_with_limit(
                transport,
                release,
                MANIFEST_ASSET_NAME,
                MAX_MANIFEST_BYTES,
                ResponseLimit::Manifest,
                cancel,
            )?;
            let raw = read_asset_reader(reader)?;
            let manifest = parse_manifest(&raw)?;
            validate_manifest_release(&manifest, release)?;
            Ok(SmallAsset::Manifest(FetchedManifest { raw, manifest }))
        }
        SmallAssetKind::Signature => {
            let asset = select_asset(release, SIGNATURE_ASSET_NAME)?;
            if asset.size != 64 {
                return Err(UpdateError::InvalidSignature);
            }
            let reader = fetch_asset_reader_with_limit(
                transport,
                release,
                SIGNATURE_ASSET_NAME,
                64,
                ResponseLimit::Signature,
                cancel,
            )?;
            let raw = read_asset_reader(reader)?;
            let signature: [u8; 64] = raw.try_into().map_err(|_| UpdateError::InvalidSignature)?;
            Ok(SmallAsset::Signature(signature))
        }
    }
}

fn read_asset_reader(mut reader: AssetReader) -> Result<Vec<u8>, UpdateError> {
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader.read_chunk(&mut chunk)?;
        if count == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&chunk[..count]);
    }
}

fn select_asset<'a>(
    release: &'a Release,
    asset_name: &str,
) -> Result<&'a ReleaseAsset, UpdateError> {
    if release.draft {
        return Err(UpdateError::ReleaseMismatch("草稿发布不能用于更新"));
    }
    let mut matches = release
        .assets
        .iter()
        .filter(|asset| asset.name == asset_name);
    let asset = matches.next().ok_or(UpdateError::AssetNotFound)?;
    if matches.next().is_some() {
        return Err(UpdateError::AmbiguousAsset);
    }
    if asset.id == 0 {
        return Err(UpdateError::InvalidAssetId);
    }
    if !(1..=MAX_ASSET_BYTES).contains(&asset.size) {
        return Err(UpdateError::InvalidAssetSize);
    }
    Ok(asset)
}

fn validate_redirect(location: &str) -> Result<RedirectHost, UpdateError> {
    if !location.is_ascii()
        || location
            .bytes()
            .any(|byte| byte <= b' ' || byte == 0x7f || byte == b'\\' || byte == b'#')
    {
        return Err(UpdateError::InvalidRedirect);
    }
    if location.starts_with("https://release-assets.githubusercontent.com/") {
        return Ok(RedirectHost::ReleaseAssets);
    }
    if location.starts_with("https://objects.githubusercontent.com/") {
        return Ok(RedirectHost::Objects);
    }
    Err(UpdateError::InvalidRedirect)
}

fn parse_manifest(raw: &[u8]) -> Result<UpdateManifest, UpdateError> {
    if raw.len() > MAX_MANIFEST_BYTES as usize {
        return Err(UpdateError::LimitExceeded(ResponseLimit::Manifest));
    }
    if raw.starts_with(&[0xef, 0xbb, 0xbf]) {
        return Err(UpdateError::InvalidManifest("清单不得包含 UTF-8 BOM"));
    }
    let text = std::str::from_utf8(raw)
        .map_err(|_| UpdateError::InvalidManifest("清单不是有效的 UTF-8"))?;
    let value = serde_json::from_str::<StrictJson>(text)
        .map_err(|_| UpdateError::InvalidManifest("清单不是有效的 JSON"))?
        .0;
    let object = value
        .as_object()
        .ok_or(UpdateError::InvalidManifest("清单顶层必须是对象"))?;
    require_exact_keys(
        object,
        &[
            "schema",
            "repository",
            "target",
            "version",
            "notes",
            "installer",
            "portable",
        ],
    )?;

    let schema = object
        .get("schema")
        .and_then(Value::as_u64)
        .filter(|schema| *schema == 1)
        .ok_or(UpdateError::InvalidManifest("清单 schema 无效"))?;
    let repository = exact_string(object, "repository", UPDATE_REPOSITORY)?;
    let target = exact_string(object, "target", "windows-x86_64")?;
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .filter(|version| validate_version(version).is_some())
        .ok_or(UpdateError::InvalidManifest("清单版本无效"))?
        .to_string();
    let notes = object
        .get("notes")
        .and_then(Value::as_str)
        .ok_or(UpdateError::InvalidManifest("清单更新说明无效"))?
        .to_string();
    if notes.trim().is_empty() {
        return Err(UpdateError::InvalidManifest("清单更新说明不能为空"));
    }
    if notes.len() > MAX_NOTES_BYTES {
        return Err(UpdateError::LimitExceeded(ResponseLimit::Notes));
    }
    if notes.chars().any(|character| {
        let code = character as u32;
        (code <= 0x1f && character != '\n' && character != '\t') || code == 0x7f
    }) {
        return Err(UpdateError::InvalidManifest(
            "清单更新说明包含禁止的控制字符",
        ));
    }
    let installer = parse_package(
        object
            .get("installer")
            .and_then(Value::as_object)
            .ok_or(UpdateError::InvalidManifest("安装包描述无效"))?,
        "UM2API-Setup-x64.exe",
    )?;
    let portable = parse_package(
        object
            .get("portable")
            .and_then(Value::as_object)
            .ok_or(UpdateError::InvalidManifest("便携包描述无效"))?,
        "UM2API-Windows-x64.zip",
    )?;

    Ok(UpdateManifest {
        schema,
        repository,
        target,
        version,
        notes,
        installer,
        portable,
    })
}

fn parse_package(
    object: &Map<String, Value>,
    required_name: &'static str,
) -> Result<UpdatePackage, UpdateError> {
    require_exact_keys(object, &["name", "size", "sha256"])?;
    let name = exact_string(object, "name", required_name)?;
    let size = object
        .get("size")
        .and_then(Value::as_u64)
        .filter(|size| (1..=MAX_ASSET_BYTES).contains(size))
        .ok_or(UpdateError::InvalidManifest("更新包大小无效"))?;
    let sha256 = object
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|sha256| {
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or(UpdateError::InvalidManifest("更新包摘要无效"))?
        .to_string();
    Ok(UpdatePackage { name, size, sha256 })
}

fn require_exact_keys(object: &Map<String, Value>, required: &[&str]) -> Result<(), UpdateError> {
    if object.len() != required.len() || required.iter().any(|key| !object.contains_key(*key)) {
        return Err(UpdateError::InvalidManifest("清单字段不完整、未知或重复"));
    }
    Ok(())
}

fn exact_string(
    object: &Map<String, Value>,
    key: &str,
    expected: &str,
) -> Result<String, UpdateError> {
    let value = object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| *value == expected)
        .ok_or(UpdateError::InvalidManifest("清单固定字段无效"))?;
    Ok(value.to_string())
}

fn validate_version(version: &str) -> Option<bool> {
    let (core, prerelease) = match version.split_once('-') {
        Some((core, suffix)) => {
            let (kind, number) = suffix.split_once('.')?;
            if !matches!(kind, "preview" | "rc") || !valid_number(number) {
                return None;
            }
            (core, true)
        }
        None => (version, false),
    };
    let mut parts = core.split('.');
    for _ in 0..3 {
        if !valid_number(parts.next()?) {
            return None;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(prerelease)
}

fn valid_number(value: &str) -> bool {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if value.len() > 1 && value.starts_with('0') {
        return false;
    }
    value
        .parse::<u32>()
        .is_ok_and(|number| number <= i32::MAX as u32)
}

fn validate_manifest_release(
    manifest: &UpdateManifest,
    release: &Release,
) -> Result<(), UpdateError> {
    let prerelease =
        validate_version(&manifest.version).ok_or(UpdateError::InvalidManifest("清单版本无效"))?;
    if release.tag_name != format!("v{}", manifest.version) {
        return Err(UpdateError::ReleaseMismatch("清单版本与发布标签不一致"));
    }
    if release.prerelease != prerelease {
        return Err(UpdateError::ReleaseMismatch("清单版本与发布频道不一致"));
    }
    Ok(())
}

fn map_transport_failure(failure: TransportFailure, cancel: &CancellationToken) -> UpdateError {
    if cancel.is_cancelled() {
        return UpdateError::Cancelled;
    }
    match failure {
        TransportFailure::Timeout => UpdateError::Timeout,
        TransportFailure::Network => UpdateError::Network,
    }
}

fn status_error(status: u16) -> UpdateError {
    match status {
        403 | 429 => UpdateError::RateLimited,
        404 => UpdateError::NotFound,
        300..=399 => UpdateError::InvalidRedirect,
        _ => UpdateError::UnexpectedStatus(status),
    }
}

fn parse_releases(body: &[u8]) -> Result<Vec<Release>, UpdateError> {
    let text = std::str::from_utf8(body).map_err(|_| UpdateError::ResponseFormat)?;
    let value = serde_json::from_str::<StrictJson>(text)
        .map_err(|_| UpdateError::ResponseFormat)?
        .0;
    let entries = value.as_array().ok_or(UpdateError::ResponseFormat)?;
    if entries.is_empty() {
        return Err(UpdateError::EmptyReleases);
    }

    let mut releases = Vec::with_capacity(entries.len());
    for entry in entries {
        let object = entry.as_object().ok_or(UpdateError::ResponseFormat)?;
        let tag_name = object
            .get("tag_name")
            .and_then(Value::as_str)
            .filter(|tag| !tag.is_empty())
            .ok_or(UpdateError::ResponseFormat)?
            .to_string();
        let draft = object
            .get("draft")
            .and_then(Value::as_bool)
            .ok_or(UpdateError::ResponseFormat)?;
        let prerelease = object
            .get("prerelease")
            .and_then(Value::as_bool)
            .ok_or(UpdateError::ResponseFormat)?;
        let asset_values = object
            .get("assets")
            .and_then(Value::as_array)
            .ok_or(UpdateError::ResponseFormat)?;
        let mut assets = Vec::with_capacity(asset_values.len());
        for asset in asset_values {
            let asset = asset.as_object().ok_or(UpdateError::ResponseFormat)?;
            let name = asset
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or(UpdateError::ResponseFormat)?
                .to_string();
            let id = asset
                .get("id")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
                .ok_or(UpdateError::ResponseFormat)?;
            let size = asset
                .get("size")
                .and_then(Value::as_u64)
                .ok_or(UpdateError::ResponseFormat)?;
            assets.push(ReleaseAsset { name, id, size });
        }
        releases.push(Release {
            tag_name,
            draft,
            prerelease,
            assets,
        });
    }
    Ok(releases)
}

struct StrictJson(Value);

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictJsonVisitor)
    }
}

struct StrictJsonVisitor;

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = StrictJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate object fields")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::Number(Number::from(value))))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::Number(Number::from(value))))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Number::from_f64(value)
            .map(Value::Number)
            .map(StrictJson)
            .ok_or_else(|| de::Error::custom("non-finite number"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::String(value.to_string())))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::String(value)))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::Null))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(StrictJson(Value::Null))
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        StrictJson::deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(StrictJson(value)) = sequence.next_element()? {
            values.push(value);
        }
        Ok(StrictJson(Value::Array(values)))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom("duplicate object field"));
            }
            let StrictJson(value) = map.next_value()?;
            values.insert(key, value);
        }
        Ok(StrictJson(Value::Object(values)))
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn cancellation_unblocks_a_silent_tls_handshake() {
        // Cover cancellation both during the first write and while the peer
        // has the complete ClientHello but sends no response.
        for full_record in [false, true] {
            cancel_silent_handshake(full_record);
        }
    }

    fn cancel_silent_handshake(full_record: bool) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let tls = ureq::rustls::ClientConfig::builder_with_provider(
            ureq::rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(ureq::rustls::RootCertStore::empty())
        .with_no_client_auth();
        let transport = UreqTransport::cancellable(&token, Arc::new(tls));
        let (send, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let request = HttpRequest {
                target: RequestTarget::Releases,
                url: format!("https://{addr}/"),
                accept: JSON_ACCEPT,
            };
            let result = transport.get(&request);
            let _ = send.send(result.is_err());
        });
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut header = [0u8; 5];
        peer.read_exact(&mut header[..1]).unwrap();
        if full_record {
            peer.read_exact(&mut header[1..]).unwrap();
            assert_eq!(header[0], 22, "expected a TLS handshake record");
            let len = u16::from_be_bytes([header[3], header[4]]);
            peer.read_exact(&mut vec![0u8; usize::from(len)]).unwrap();
        }
        cancel.cancel();
        let result = receive.recv_timeout(Duration::from_secs(2));
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut remaining = Vec::new();
        match peer.read_to_end(&mut remaining) {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
            Err(err) => panic!("取消后远端仍在等待连接关闭：{err}"),
        }
        drop(peer);
        worker.join().unwrap();
        assert_eq!(result, Ok(true), "取消应中断正在等待 TLS 握手的套接字");
    }

    #[test]
    fn a_late_connection_cannot_begin_tls_after_cancellation() {
        use std::net::TcpStream;
        use ureq::{ReadWrite, TlsConnector};

        // Windows 可能用连接重置通知对端关闭。直接拦住读写，避免误把丢失的握手当成从未发送。
        #[derive(Debug)]
        struct UnusedSocket(TcpStream);

        impl ReadWrite for UnusedSocket {
            fn socket(&self) -> Option<&TcpStream> {
                Some(&self.0)
            }
        }

        impl Read for UnusedSocket {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("取消后不应读取 TLS 数据")
            }
        }

        impl io::Write for UnusedSocket {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("取消后不应写出 TLS 握手")
            }

            fn flush(&mut self) -> io::Result<()> {
                panic!("取消后不应提交 TLS 数据")
            }
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let token = CancellationToken::new();
        let tls = ureq::rustls::ClientConfig::builder_with_provider(
            ureq::rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(ureq::rustls::RootCertStore::empty())
        .with_no_client_auth();
        let transport = UreqTransport::cancellable(&token, Arc::new(tls));
        token.cancel();
        let connector = transport.connector.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(connector
            .connect("localhost", Box::new(UnusedSocket(stream)))
            .is_err());
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        match peer.read(&mut [0; 1]) {
            Ok(n) => assert_eq!(n, 0, "取消后对端不应收到握手数据"),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => panic!("取消后对端未确认连接关闭：{e}"),
        }
    }
}
